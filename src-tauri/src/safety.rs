//! Safety score: an A–F grade for a download, with the reasons behind it.
//!
//! Before downloading, only the link can be judged (encryption, the site, the file type, names
//! made to look like something else). After downloading, Haul looks at the file itself: does
//! the content match its name, is a program signed, what's inside an archive, and Windows
//! Defender scans it. With a VirusTotal key, the file's SHA-256 (never the file) is looked up.
//! Nothing else leaves the PC.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Finding {
    /// "good", "info", "warn" or "bad".
    pub level: String,
    pub text: String,
    /// Points taken off 100.
    pub points: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Report {
    pub score: u32,
    pub grade: String,
    /// "link" (before downloading) or "file" (scanned).
    pub stage: String,
    /// Windows Defender: "clean", "threat", "unavailable" or "" (not scanned).
    pub defender: String,
    pub findings: Vec<Finding>,
    pub checked_at: i64,
    /// After a scan: "clean" (no threats found), "suspicious", "malicious", "unknown" (programs
    /// nothing could vouch for), "partial" (some checks couldn't run), "failed"; "" = not scanned.
    pub verdict: String,
    pub scanners: Vec<crate::deepscan::Scanner>,
    /// Programs, scripts, archives and anything flagged (plain files aren't listed).
    pub files: Vec<crate::deepscan::FileResult>,
    pub files_total: u64,
    pub files_checked: u64,
    pub duration_ms: u64,
    /// Single-file downloads.
    pub sha256: String,
    /// Includes the files extracted from it.
    pub extracted: bool,
}

pub(crate) fn f(level: &str, points: u32, text: impl Into<String>) -> Finding {
    Finding { level: level.into(), text: text.into(), points }
}

impl Report {
    pub fn build(stage: &str, mut findings: Vec<Finding>, cap: Option<u32>) -> Report {
        // Worst first, then the good news.
        let rank = |l: &str| match l {
            "bad" => 0,
            "warn" => 1,
            "info" => 2,
            _ => 3,
        };
        findings.sort_by_key(|x| (rank(&x.level), std::cmp::Reverse(x.points)));
        let lost: u32 = findings.iter().map(|x| x.points).sum();
        let mut score = 100u32.saturating_sub(lost);
        if let Some(c) = cap {
            score = score.min(c);
        }
        // Any serious problem means at most a D, however good the rest looks.
        if findings.iter().any(|x| x.level == "bad") {
            score = score.min(45);
        }
        let grade = match score {
            90.. => "A",
            75..=89 => "B",
            60..=74 => "C",
            40..=59 => "D",
            _ => "F",
        };
        Report { score, grade: grade.into(), stage: stage.into(), findings, checked_at: chrono::Utc::now().timestamp(), ..Default::default() }
    }
}

// ---------------------------------------------------------------- file types

const PROGRAMS: &[&str] = &[
    "exe", "scr", "com", "pif", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "msi", "msix", "msixbundle", "appx",
    "appxbundle", "lnk", "url", "reg", "jar", "dll", "cpl", "msc", "scf", "inf", "gadget", "application", "appref-ms", "sys", "chm", "xll", "library-ms",
    "search-ms", "settingcontent-ms",
];
const MACRO_DOCS: &[&str] = &["docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam", "sldm"];
const DISK_IMAGES: &[&str] = &["iso", "img", "vhd", "vhdx", "udf"];
const ARCHIVES: &[&str] = &["zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "cab", "zst"];
pub(crate) const LOW_RISK_EXT: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "webm", "m4v", "wmv", "flv", "ts", "mp3", "m4a", "flac", "wav", "ogg", "opus", "aac", "jpg", "jpeg", "png", "gif",
    "webp", "bmp", "tif", "tiff", "heic", "avif", "txt", "srt", "vtt", "ass", "csv", "json", "md", "epub", "pdf", "docx", "xlsx", "pptx", "odt",
    "ods", "safetensors", "gguf", "onnx", "torrent", "nfo", "bin", "dmg", "deb", "rpm", "apk", "pt", "pth", "ckpt",
];
const LOOKS_LIKE: &[&str] = &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "jpg", "jpeg", "png", "gif", "mp4", "mkv", "avi", "mp3", "zip", "rar", "7z", "csv", "rtf"];

pub fn ext(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 18 && !e.contains(' ')).unwrap_or_default()
}

pub(crate) fn is_program(e: &str) -> bool {
    PROGRAMS.contains(&e)
}

/// Checks a file name on its own (also used for files inside archives).
pub(crate) fn name_findings(name: &str, out: &mut Vec<Finding>) {
    let e = ext(name);
    if name.contains('\u{202E}') || name.contains('\u{202D}') {
        out.push(f("bad", 55, "The name contains a hidden character that reverses text, a trick to disguise the real file type"));
    }
    // "invoice.pdf.exe", "photo.jpg      .scr"
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or("");
    let inner = ext(stem.trim_end());
    if is_program(&e) && LOOKS_LIKE.contains(&inner.as_str()) {
        out.push(f("bad", 50, format!("Disguised: named like a .{inner} file but it's a .{e} program")));
    } else if is_program(&e) && stem.ends_with("   ") {
        out.push(f("bad", 40, "Lots of spaces before the extension, often used to hide that it's a program"));
    }
    if is_program(&e) {
        out.push(f("warn", 22, format!("A .{e} file is a program or script: it can change your PC. Only run it if you trust where it came from")));
    } else if MACRO_DOCS.contains(&e.as_str()) {
        out.push(f("warn", 15, format!("A .{e} Office file can contain macros that run code")));
    } else if DISK_IMAGES.contains(&e.as_str()) {
        out.push(f("warn", 10, format!("A .{e} disk image can hide programs and skip some Windows warnings")));
    } else if ARCHIVES.contains(&e.as_str()) {
        out.push(f("info", 3, "An archive: what's inside is checked after it downloads"));
    } else if LOW_RISK_EXT.contains(&e.as_str()) {
        out.push(f("good", 0, format!("A .{e} file is a low-risk type (it can't run by itself)")));
    } else if e.is_empty() {
        out.push(f("info", 4, "No file extension, so its type isn't clear from the name"));
    }
}

// ---------------------------------------------------------------- the link

const SHORTENERS: &[&str] = &["bit.ly", "tinyurl.com", "t.co", "goo.gl", "is.gd", "cutt.ly", "rb.gy", "shorturl.at", "ow.ly", "buff.ly", "tiny.cc", "s.id", "v.gd"];
const RISKY_TLDS: &[&str] = &["zip", "mov", "xyz", "top", "click", "country", "gq", "tk", "ml", "cf", "ga", "work", "loan", "rest", "cam", "monster", "quest", "lol", "sbs", "cfd"];
const KNOWN: &[&str] = &[
    "github.com", "githubusercontent.com", "microsoft.com", "windowsupdate.com", "apple.com", "google.com", "googleapis.com", "mozilla.org", "mozilla.net",
    "python.org", "pypi.org", "nodejs.org", "huggingface.co", "hf.co", "sourceforge.net", "ubuntu.com", "debian.org", "fedoraproject.org", "archive.org",
    "videolan.org", "blender.org", "steampowered.com", "nvidia.com", "amd.com", "intel.com", "oracle.com", "jetbrains.com", "adobe.com", "gitlab.com",
    "kernel.org", "apache.org", "gnu.org", "7-zip.org", "rarlab.com", "real-debrid.com", "youtube.com", "googlevideo.com", "proton.me", "obsproject.com",
];

/// The registrable part of a host ("dl.cdn.example.co.uk" → roughly "example.co.uk").
fn site(host: &str) -> String {
    let parts: Vec<&str> = host.trim_end_matches('.').split('.').collect();
    if parts.len() <= 2 {
        return host.to_string();
    }
    let n = parts.len();
    let two_level = parts[n - 2].len() <= 3 && parts[n - 1].len() == 2; // co.uk, com.au
    parts[n - if two_level { 3 } else { 2 }..].join(".")
}

fn known(host: &str) -> bool {
    let s = site(host);
    KNOWN.iter().any(|k| s == *k || host.ends_with(&format!(".{k}")) || host == *k)
}

/// What can be told before downloading.
pub fn link_findings(url: &str, final_url: &str, name: &str, content_type: &str, size: u64) -> Vec<Finding> {
    let mut out = Vec::new();
    let Ok(u) = url::Url::parse(if final_url.is_empty() { url } else { final_url }) else {
        return out;
    };
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    match u.scheme() {
        "https" | "ftps" | "ftpes" => out.push(f("good", 0, "Encrypted connection, so the file can't be swapped on the way")),
        "http" => out.push(f("warn", 10, "Not encrypted (http): someone on the network could swap the file")),
        "ftp" => out.push(f("warn", 8, "Plain FTP isn't encrypted: someone on the network could swap the file")),
        _ => {}
    }
    if u.host().is_some_and(|h| matches!(h, url::Host::Ipv4(_) | url::Host::Ipv6(_))) {
        out.push(f("warn", 15, "The link is a bare IP address instead of a website name"));
    }
    if host.split('.').any(|p| p.starts_with("xn--")) {
        out.push(f("warn", 20, format!("The site name ({host}) uses look-alike characters that can imitate another site")));
    }
    if let Some(tld) = host.rsplit('.').next() {
        if RISKY_TLDS.contains(&tld) {
            out.push(f("warn", 8, format!("The .{tld} domain ending is cheap and often used for scams")));
        }
    }
    if let Ok(orig) = url::Url::parse(url) {
        let oh = orig.host_str().unwrap_or("").to_ascii_lowercase();
        if SHORTENERS.contains(&oh.as_str()) {
            out.push(f("warn", 8, format!("A short link ({oh}) hides where the file really comes from")));
        }
        if !final_url.is_empty() && !oh.is_empty() && site(&oh) != site(&host) && !SHORTENERS.contains(&oh.as_str()) {
            out.push(f("info", 2, format!("Redirected from {} to {}", site(&oh), site(&host))));
        }
    }
    if !host.is_empty() && known(&host) {
        out.push(f("good", 0, format!("Comes from a well-known site ({})", site(&host))));
    }
    name_findings(name, &mut out);
    // The server says it's a program, but the name says something else.
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let e = ext(name);
    let ct_program = matches!(ct.as_str(), "application/x-msdownload" | "application/x-dosexec" | "application/vnd.microsoft.portable-executable" | "application/x-msi" | "application/x-ms-installer");
    if ct_program && !is_program(&e) {
        out.retain(|x| !x.text.contains("low-risk type"));
        out.push(f("bad", 40, format!("The server says it's a Windows program, but it's named .{e}")));
    }
    if matches!(e.as_str(), "mp4" | "mkv" | "avi" | "mov") && size > 0 && size < 512 * 1024 {
        out.push(f("warn", 8, "Very small for a video, so it may not be what it says"));
    }
    out
}

pub fn link_report(url: &str, final_url: &str, name: &str, content_type: &str, size: u64) -> Report {
    Report::build("link", link_findings(url, final_url, name, content_type, size), None)
}

// ---------------------------------------------------------------- the file

/// What the first bytes say the file really is.
pub fn sniff(head: &[u8]) -> &'static str {
    let s = |p: &[u8]| head.starts_with(p);
    if s(b"MZ") {
        "exe"
    } else if s(b"PK\x03\x04") || s(b"PK\x05\x06") {
        "zip"
    } else if s(b"7z\xBC\xAF\x27\x1C") {
        "7z"
    } else if s(b"Rar!\x1A\x07") {
        "rar"
    } else if s(b"%PDF") {
        "pdf"
    } else if s(b"\x89PNG") {
        "png"
    } else if s(b"\xFF\xD8\xFF") {
        "jpg"
    } else if s(b"GIF8") {
        "gif"
    } else if head.len() > 11 && &head[4..8] == b"ftyp" {
        "mp4"
    } else if s(b"\x1A\x45\xDF\xA3") {
        "mkv"
    } else if s(b"ID3") || (head.len() > 1 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0) {
        "mp3"
    } else if s(b"fLaC") {
        "flac"
    } else if s(b"OggS") {
        "ogg"
    } else if s(b"RIFF") {
        "riff"
    } else if s(b"\xD0\xCF\x11\xE0") {
        "ole"
    } else if s(b"\x1F\x8B") {
        "gz"
    } else if s(b"\x7FELF") {
        "elf"
    } else if s(b"MSCF") {
        "cab"
    } else if head.len() > 0x8006 && &head[0x8001..0x8006] == b"CD001" {
        "iso"
    } else {
        let t = String::from_utf8_lossy(&head[..head.len().min(512)]).trim_start().to_ascii_lowercase();
        if t.starts_with("<!doctype html") || t.starts_with("<html") {
            "html"
        } else if t.starts_with("#!") || t.starts_with("@echo") {
            "script"
        } else {
            ""
        }
    }
}

/// Extensions that the sniffed kind fits.
pub(crate) fn fits(kind: &str, e: &str) -> bool {
    match kind {
        "exe" => matches!(e, "exe" | "dll" | "scr" | "sys" | "cpl" | "com" | "efi" | "ocx" | "mui" | "node" | "pyd" | "bin"),
        "zip" => matches!(e, "zip" | "docx" | "xlsx" | "pptx" | "docm" | "xlsm" | "pptm" | "jar" | "apk" | "epub" | "odt" | "ods" | "odp" | "msix" | "appx" | "nupkg" | "whl" | "xpi" | "crx" | "cbz" | "kmz" | "ipa" | "aab" | "vsix" | "3mf"),
        "ole" => matches!(e, "msi" | "doc" | "xls" | "ppt" | "msg" | "msp"),
        "riff" => matches!(e, "wav" | "avi" | "webp" | "ani"),
        "mp4" => matches!(e, "mp4" | "m4a" | "m4v" | "mov" | "3gp" | "heic" | "avif" | "m4b"),
        "mkv" => matches!(e, "mkv" | "webm" | "mka"),
        "jpg" => matches!(e, "jpg" | "jpeg" | "jfif"),
        "ogg" => matches!(e, "ogg" | "opus" | "oga" | "ogv"),
        "gz" => matches!(e, "gz" | "tgz"),
        "iso" => matches!(e, "iso" | "img"),
        "mp3" => matches!(e, "mp3"),
        k => k == e,
    }
}

fn kind_name(k: &str) -> &'static str {
    match k {
        "exe" => "a Windows program",
        "zip" => "a ZIP archive",
        "7z" => "a 7-Zip archive",
        "rar" => "a RAR archive",
        "pdf" => "a PDF",
        "png" | "jpg" | "gif" => "an image",
        "mp4" | "mkv" => "a video",
        "mp3" | "flac" | "ogg" => "audio",
        "ole" => "an installer or old Office file",
        "html" => "a web page",
        "script" => "a script",
        "elf" => "a Linux program",
        "iso" => "a disk image",
        _ => "something else",
    }
}

pub(crate) fn read_head(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut buf = vec![0u8; 0x8010];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)).unwrap_or(0);
    buf.truncate(n);
    buf
}

pub(crate) fn content_findings(path: &Path, name: &str, out: &mut Vec<Finding>) -> Option<u32> {
    let head = read_head(path);
    let e = ext(name);
    let kind = sniff(&head);
    if kind.is_empty() || e.is_empty() {
        return None;
    }
    if kind == "exe" && !fits("exe", &e) && !is_program(&e) {
        out.retain(|x| !x.text.contains("low-risk type"));
        out.push(f("bad", 60, format!("It's really a Windows program disguised as a .{e} file")));
        return Some(10);
    }
    if kind == "html" && !matches!(e.as_str(), "html" | "htm" | "xhtml" | "mhtml") {
        out.push(f("warn", 15, format!("The file is a web page, not a .{e}: the link may have expired or need a sign-in")));
        return None;
    }
    if fits(kind, &e) || (is_program(&e) && matches!(kind, "exe" | "ole" | "script" | "zip")) {
        out.push(f("good", 0, format!("Its contents match the .{e} name")));
    } else if !matches!(kind, "riff" | "gz") {
        out.push(f("warn", 15, format!("Its contents look like {} rather than a .{e} file", kind_name(kind))));
    }
    None
}

/// Windows Defender's command-line scanner (no admin needed for a custom scan).
#[cfg(windows)]
pub(crate) fn defender_exe() -> Option<std::path::PathBuf> {
    let platform = std::env::var_os("ProgramData").map(|p| std::path::PathBuf::from(p).join(r"Microsoft\Windows Defender\Platform"));
    if let Some(dir) = platform {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut v: Vec<_> = rd.flatten().map(|e| e.path().join("MpCmdRun.exe")).filter(|p| p.is_file()).collect();
            v.sort();
            if let Some(p) = v.pop() {
                return Some(p);
            }
        }
    }
    let pf = std::env::var_os("ProgramFiles").map(|p| std::path::PathBuf::from(p).join(r"Windows Defender\MpCmdRun.exe"))?;
    pf.is_file().then_some(pf)
}

/// Full check of a finished file or folder (see deepscan.rs). Blocking.
#[allow(dead_code)]
pub fn scan(path: &Path, name: &str, source: &str, final_url: &str) -> Report {
    scan_with(path, name, source, final_url, &crate::deepscan::Ctl::default())
}

pub fn scan_with(path: &Path, name: &str, source: &str, final_url: &str, ctl: &crate::deepscan::Ctl) -> Report {
    let link = if source.is_empty() { Vec::new() } else { link_findings(source, final_url, name, "", 0) };
    crate::deepscan::scan(path, name, link, &crate::deepscan::Options::from_settings(), ctl)
}

/// Marks a downloaded file as coming from the internet (like browsers do), so Windows
/// SmartScreen and Office Protected View check it when it's opened.
#[cfg(windows)]
pub fn mark_of_the_web(path: &Path, url: &str, referrer: &str) {
    if !path.is_file() {
        return;
    }
    let mut ads = path.as_os_str().to_owned();
    ads.push(":Zone.Identifier");
    let clean = |s: &str| s.replace(['\r', '\n'], "");
    let mut text = String::from("[ZoneTransfer]\r\nZoneId=3\r\n");
    if !referrer.is_empty() {
        text += &format!("ReferrerUrl={}\r\n", clean(referrer));
    }
    if url.starts_with("http") {
        text += &format!("HostUrl={}\r\n", clean(url));
    }
    let _ = std::fs::write(std::path::PathBuf::from(ads), text);
}

#[cfg(not(windows))]
pub fn mark_of_the_web(_path: &Path, _url: &str, _referrer: &str) {}

/// Marks the files extracted from a downloaded archive (programs, scripts and documents first;
/// up to 20,000 files), as Windows does when extracting a marked ZIP.
pub fn mark_tree(dir: &Path, url: &str, referrer: &str) {
    if dir.is_file() {
        mark_of_the_web(dir, url, referrer);
        return;
    }
    let mut stack = vec![dir.to_path_buf()];
    let mut n = 0;
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                mark_of_the_web(&p, url, referrer);
                n += 1;
                if n >= 20_000 {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades_links() {
        let r = link_report("https://github.com/x/y/releases/download/v1/tool.zip", "", "tool.zip", "", 0);
        assert_eq!(r.grade, "A", "{r:?}");
        let r = link_report("http://203.0.113.9/invoice.pdf.exe", "", "invoice.pdf.exe", "", 0);
        assert_eq!(r.grade, "F", "{r:?}");
        assert!(r.findings[0].level == "bad");
        let r = link_report("https://example.com/setup.exe", "", "setup.exe", "", 0);
        assert!(matches!(r.grade.as_str(), "B" | "C"), "{r:?}");
        let r = link_report("https://xn--pple-43d.com/a.mp4", "", "a.mp4", "", 10 << 20);
        assert!(r.findings.iter().any(|x| x.text.contains("look-alike")));
        let r = link_report("https://example.com/movie.mp4", "", "movie.mp4", "application/x-msdownload", 0);
        assert!(r.score < 60, "{r:?}");
        let r = link_report("https://bit.ly/abc", "https://files.example.top/a.zip", "a.zip", "", 0);
        assert!(r.findings.iter().any(|x| x.text.contains("short link")) && r.findings.iter().any(|x| x.text.contains(".top")));
        let mut v = Vec::new();
        name_findings("photo\u{202E}gpj.exe", &mut v);
        assert!(v.iter().any(|x| x.level == "bad"));
    }

    #[test]
    fn checks_files() {
        let dir = std::env::temp_dir().join(format!("haul-safety-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A program pretending to be a video.
        let fake = dir.join("clip.mp4");
        std::fs::write(&fake, b"MZ\x90\x00 this is a program").unwrap();
        let r = scan(&fake, "clip.mp4", "https://example.com/clip.mp4", "");
        assert_eq!(r.grade, "F", "{r:?}");
        assert!(r.findings.iter().any(|x| x.text.contains("disguised")));
        // A real PNG.
        let png = dir.join("a.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n....").unwrap();
        let r = scan(&png, "a.png", "https://example.com/a.png", "");
        assert_eq!(r.grade, "A", "{r:?}");
        // A zip hiding a disguised program.
        let zp = dir.join("docs.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&zp).unwrap());
            let o: zip::write::SimpleFileOptions = Default::default();
            z.start_file("readme.txt", o).unwrap();
            z.start_file("invoice.pdf.exe", o).unwrap();
            z.finish().unwrap();
        }
        let r = scan(&zp, "docs.zip", "https://example.com/docs.zip", "");
        assert!(r.score < 40, "{r:?}");
        assert!(r.findings.iter().any(|x| x.text.contains("invoice.pdf.exe")));
        // An expired link that saved a web page.
        let html = dir.join("data.zip");
        std::fs::write(&html, b"<!DOCTYPE html><html><body>Sign in</body></html>").unwrap();
        let r = scan(&html, "data.zip", "", "");
        assert!(r.findings.iter().any(|x| x.text.contains("web page")), "{r:?}");
    }
}

/// On Windows CI (HAUL_TEST_NET=1): Defender and the signature check on real files.
#[cfg(all(test, windows))]
mod real {
    use super::*;

    #[test]
    fn real_safety_windows() {
        if std::env::var("HAUL_TEST_NET").is_err() {
            return;
        }
        let notepad = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\notepad.exe");
        let sigs = crate::deepscan::signatures(&[notepad.clone()]);
        println!("notepad: {sigs:?}");
        assert!(sigs.values().any(|(s, who)| s == "Valid" && who.contains("Microsoft")), "signature check failed: {sigs:?}");
        let r = scan(&notepad, "notepad.exe", "https://example.com/notepad.exe", "");
        println!("{r:#?}");
    }
}
