//! Extracting finished archives: ZIP, 7z, RAR (every version, multi-part, passwords) and tar
//! (.tar, .tar.gz / .tgz, .tar.bz2 / .tbz2, .tar.xz / .txz), including byte-split `.001` parts.
//!
//! Built to be safe first (the 0.6.0 extractor was pulled because it shrank archives in place
//! and left half-finished files behind):
//! - The archive is only ever read. Files go into a hidden folder next to it and are moved into
//!   place only once everything came out and matched the checksums stored in the archive. The
//!   archive is deleted afterwards only if that setting is on.
//! - Stop keeps the finished files; Continue picks up after the last finished one.
//! - Room on the drive is checked before starting. Names that would land outside the folder are
//!   skipped, links are skipped, and names Windows can't hold (reserved names, `:` `?` `*` and
//!   friends, trailing dots, very long paths) are fixed up.
//! - ZIP and 7z use several cores; RAR uses RARLAB's own UnRAR code, the reference decoder.

mod rar;
mod reader;
mod sevenz;
mod tar;
#[cfg(test)]
mod tests;
mod zip;

use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;


// ---------------------------------------------------------------------------------------------
// Names

const TAR_ENDINGS: &[&str] = &[".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz"];

/// Files Haul can extract: .zip, .7z, .rar, tar files, and the first `.001` part of split ones.
pub fn is_archive(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    if l.ends_with(".zip") || l.ends_with(".7z") || l.ends_with(".rar") || TAR_ENDINGS.iter().any(|e| l.ends_with(e)) {
        return true;
    }
    // x.7z.001, x.zip.001, x.rar.001, x.tar.gz.001 …
    l.strip_suffix(".001").is_some_and(is_archive)
}

/// "x.part2.rar" → ("x", 2). Any number of digits ("part02", "part002").
fn rar_part(name: &str) -> Option<(String, u32)> {
    let l = name.to_ascii_lowercase();
    let stem = l.strip_suffix(".rar")?;
    let (base, part) = stem.rsplit_once(".part")?;
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((name[..base.len()].to_string(), part.parse().ok()?))
}

/// Old-style RAR volumes after the first: x.r00, x.r01 … x.r99, then x.s00 …
fn old_rar_volume(l: &str) -> Option<u32> {
    let (_, ext) = l.rsplit_once('.')?;
    let b = ext.as_bytes();
    if b.len() == 3 && (b'r'..=b'z').contains(&b[0]) && b[1].is_ascii_digit() && b[2].is_ascii_digit() {
        return Some((b[0] - b'r') as u32 * 100 + ext[1..].parse::<u32>().ok()?);
    }
    None
}

/// Archives that aren't extracted on their own because they're a later part of a set
/// (x.part2.rar, x.r00, x.7z.002, WinZip's x.z01).
pub fn is_secondary_part(name: &str) -> bool {
    if let Some((_, n)) = rar_part(name) {
        return n > 1;
    }
    let l = name.to_ascii_lowercase();
    if old_rar_volume(&l).is_some() {
        return true;
    }
    if let Some((_, ext)) = l.rsplit_once('.') {
        let b = ext.as_bytes();
        // x.z01 (WinZip split)
        if b.len() == 3 && b[0] == b'z' && b[1].is_ascii_digit() && b[2].is_ascii_digit() {
            return true;
        }
        // x.7z.002 / x.zip.002 / …
        if ext.len() == 3 && ext.bytes().all(|c| c.is_ascii_digit()) && ext != "001" {
            return true;
        }
    }
    false
}

/// The first part of the set `path` belongs to, if it's a later part (x.part3.rar → x.part1.rar
/// or x.part01.rar, x.r05 → x.rar, x.7z.003 → x.7z.001). Lets finishing the last part start the
/// extraction.
pub fn first_part(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let dir = path.parent()?;
    if !is_secondary_part(&name) {
        return None;
    }
    if let Some((base, _)) = rar_part(&name) {
        let digits = name.len() - base.len() - ".part".len() - ".rar".len();
        let cands = (1..=digits.max(1)).map(|w| dir.join(format!("{base}.part{:0w$}.rar", 1)));
        return cands.into_iter().find(|p| p.exists());
    }
    let l = name.to_ascii_lowercase();
    if old_rar_volume(&l).is_some() {
        let stem = &name[..name.len() - 4];
        return [".rar", ".RAR"].iter().map(|e| dir.join(format!("{stem}{e}"))).find(|p| p.exists());
    }
    if l.ends_with(|c: char| c.is_ascii_digit()) && name.len() > 4 {
        let stem = &name[..name.len() - 4];
        let p = dir.join(format!("{stem}.001"));
        return p.exists().then_some(p);
    }
    None
}

/// Windows' own tar.exe (used by Verify for RAR on machines that have it).
pub fn system_tar() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("tar"))
}

// ---------------------------------------------------------------------------------------------
// Progress and Stop

#[derive(Default)]
pub struct Ctl {
    pub stop: AtomicBool,
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// Tests: press Stop after this many files (0: never).
    #[cfg(test)]
    pub stop_after: AtomicU64,
    /// Tests: pretend the drive has this many bytes free (0: ask the drive).
    #[cfg(test)]
    pub free: AtomicU64,
}

static CTLS: OnceLock<parking_lot::Mutex<HashMap<u64, Arc<Ctl>>>> = OnceLock::new();

fn ctls() -> parking_lot::MutexGuard<'static, HashMap<u64, Arc<Ctl>>> {
    CTLS.get_or_init(Default::default).lock()
}

/// None if this download is already being extracted.
pub fn begin(id: u64) -> Option<Arc<Ctl>> {
    let mut m = ctls();
    if m.contains_key(&id) {
        return None;
    }
    let c = Arc::new(Ctl::default());
    m.insert(id, c.clone());
    Some(c)
}

pub fn end(id: u64) {
    ctls().remove(&id);
}

/// Asks a running extraction to stop (it keeps what's finished). False if none was running.
pub fn stop(id: u64) -> bool {
    ctls().get(&id).map(|c| c.stop.store(true, Ordering::Relaxed)).is_some()
}

/// (bytes done, bytes in all) while extracting.
pub fn running(id: u64) -> Option<(u64, u64)> {
    ctls().get(&id).map(|c| (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed)))
}

/// Every download this is running for right now.
pub fn running_ids() -> Vec<u64> {
    ctls().keys().copied().collect()
}

// ---------------------------------------------------------------------------------------------
// Results

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Stop was pressed. Finished files are kept for Continue.
    Stopped,
    /// The archive is encrypted. `wrong`: a password was given and didn't work.
    Password { wrong: bool },
    /// Not enough room. Finished files are kept for Continue.
    NoSpace { needed: u64, free: u64 },
    /// Other parts of the set are missing or still downloading.
    Waiting(String),
    /// A file inside didn't match its checksum or the archive ends early.
    Damaged(String),
    /// Anything else (unsupported method, can't write, …).
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Stopped => f.write_str("Stopped"),
            Error::Password { wrong: false } => f.write_str("Needs a password"),
            Error::Password { wrong: true } => f.write_str("Wrong password, or the archive is damaged"),
            Error::NoSpace { needed, free } => write!(
                f,
                "Not enough room to extract: needs {} more, {} free",
                crate::space::human(*needed + crate::space::MARGIN).trim_end(),
                crate::space::human(*free)
            ),
            Error::Waiting(m) | Error::Failed(m) => f.write_str(m),
            Error::Damaged(m) => write!(f, "The archive is damaged: {m}"),
        }
    }
}

impl Error {
    /// Whether the finished files are kept so Continue can pick up from them.
    pub fn resumable(&self) -> bool {
        matches!(self, Error::Stopped | Error::Password { .. } | Error::NoSpace { .. } | Error::Waiting(_))
    }
}

#[derive(Debug)]
pub struct Done {
    /// The extracted file or folder.
    pub out: PathBuf,
    pub files: u64,
    /// Entries left out: links, and names that would land outside the folder.
    pub skipped: u64,
}

pub struct Opts {
    pub delete_after: bool,
    pub password: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Finding the parts and the format

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Stream {
    None,
    Gz,
    Bz2,
    Xz,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Format {
    Zip,
    SevenZ,
    Rar,
    Tar(Stream),
}

fn in_progress(p: &Path) -> bool {
    let n = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    p.with_file_name(format!("{n}.haul")).exists()
}

/// The files that make up `archive`, in order, and the name the extracted folder takes.
pub(crate) fn parts(archive: &Path) -> Result<(Vec<PathBuf>, String), Error> {
    let name = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let dir = archive.parent().unwrap_or(Path::new("."));
    let siblings = || -> Vec<(String, PathBuf)> {
        std::fs::read_dir(dir)
            .map(|rd| rd.flatten().map(|e| (e.file_name().to_string_lossy().to_string(), e.path())).collect())
            .unwrap_or_default()
    };
    let waiting = || Error::Waiting("Waiting for the other parts to finish downloading".into());
    let l = name.to_ascii_lowercase();
    let (mut list, stem): (Vec<PathBuf>, String) = if let Some((base, _)) = rar_part(&name) {
        let mut v: Vec<(u32, PathBuf)> =
            siblings().into_iter().filter_map(|(n, p)| rar_part(&n).filter(|(b, _)| b.eq_ignore_ascii_case(&base)).map(|(_, i)| (i, p))).collect();
        v.sort_by_key(|(i, _)| *i);
        for (k, (i, _)) in v.iter().enumerate() {
            if *i as usize != k + 1 {
                return Err(Error::Waiting(format!("Part {} is missing", k + 1)));
            }
        }
        (v.into_iter().map(|(_, p)| p).collect(), base)
    } else if l.ends_with(".rar") {
        let stem = name[..name.len() - 4].to_string();
        let mut v: Vec<(u32, PathBuf)> = siblings()
            .into_iter()
            .filter(|(n, _)| n.len() == stem.len() + 4 && n[..stem.len()].eq_ignore_ascii_case(&stem))
            .filter_map(|(n, p)| old_rar_volume(&n.to_ascii_lowercase()).map(|i| (i, p)))
            .collect();
        v.sort_by_key(|(i, _)| *i);
        let mut all = vec![archive.to_path_buf()];
        all.extend(v.into_iter().map(|(_, p)| p));
        (all, stem)
    } else if let Some(stem) = l.strip_suffix(".001").map(|s| name[..s.len()].to_string()) {
        let mut v = vec![archive.to_path_buf()];
        for i in 2.. {
            let p = dir.join(format!("{stem}.{i:03}"));
            if !p.exists() {
                break;
            }
            v.push(p);
        }
        let s = strip_archive_ext(&stem);
        (v, s)
    } else {
        if l.ends_with(".zip") {
            let stem = &name[..name.len() - 4];
            if siblings().iter().any(|(n, _)| n.to_ascii_lowercase() == format!("{}.z01", stem.to_ascii_lowercase())) {
                return Err(Error::Failed(
                    "This is a WinZip split archive (.z01, .z02 …), which Haul can't read yet. Open it with 7-Zip or WinRAR.".into(),
                ));
            }
        }
        (vec![archive.to_path_buf()], strip_archive_ext(&name))
    };
    if list.iter().any(|p| in_progress(p)) {
        return Err(waiting());
    }
    list.dedup();
    Ok((list, if stem.is_empty() { "extracted".into() } else { stem }))
}

fn strip_archive_ext(name: &str) -> String {
    let l = name.to_ascii_lowercase();
    for e in [".tar.gz", ".tar.bz2", ".tar.xz", ".tgz", ".tbz2", ".tbz", ".txz", ".tar", ".zip", ".7z", ".rar"] {
        if l.ends_with(e) {
            return name[..name.len() - e.len()].to_string();
        }
    }
    name.rsplit_once('.').map(|(s, _)| s.to_string()).unwrap_or_else(|| name.to_string())
}

/// Reads the first bytes of the first part: the contents decide, the name is the fallback.
pub(crate) fn detect(first: &Path, name: &str) -> Result<Format, Error> {
    let mut head = [0u8; 512];
    let mut f = File::open(first).map_err(|e| Error::Failed(format!("Couldn't open the archive: {e}")))?;
    let mut n = 0;
    while n < head.len() {
        match f.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return Err(Error::Failed(format!("Couldn't read the archive: {e}"))),
        }
    }
    let h = &head[..n];
    if h.starts_with(b"Rar!\x1a\x07") {
        return Ok(Format::Rar);
    }
    if h.starts_with(b"7z\xbc\xaf\x27\x1c") {
        return Ok(Format::SevenZ);
    }
    if h.starts_with(b"PK\x03\x04") || h.starts_with(b"PK\x05\x06") || h.starts_with(b"PK\x07\x08") {
        return Ok(Format::Zip);
    }
    if h.starts_with(&[0x1f, 0x8b]) {
        return Ok(Format::Tar(Stream::Gz));
    }
    if h.starts_with(b"BZh") {
        return Ok(Format::Tar(Stream::Bz2));
    }
    if h.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0]) {
        return Ok(Format::Tar(Stream::Xz));
    }
    if n >= 262 && &h[257..262] == b"ustar" {
        return Ok(Format::Tar(Stream::None));
    }
    let l = name.to_ascii_lowercase();
    let l = l.strip_suffix(".001").unwrap_or(&l);
    // Self-extracting RARs and zips with something in front are found by their readers.
    if l.ends_with(".rar") || l.ends_with(".exe") && h.starts_with(b"MZ") {
        return Ok(Format::Rar);
    }
    if l.ends_with(".zip") {
        return Ok(Format::Zip);
    }
    if l.ends_with(".tar") {
        return Ok(Format::Tar(Stream::None));
    }
    Err(Error::Failed("This doesn't look like an archive Haul can open (it may be damaged or not fully downloaded)".into()))
}

// ---------------------------------------------------------------------------------------------
// Writing files safely

/// Turns a name from inside an archive into a safe relative path, or None if it would land
/// outside the folder ("..") or is empty.
pub(crate) fn clean(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        out.push(fix_component(part));
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Makes one path component valid on Windows: no `< > : " | ? *` or control characters, no
/// trailing dots or spaces, and not a reserved device name (CON, NUL, COM1 …).
fn fix_component(s: &str) -> String {
    let mut c: String = s.chars().map(|ch| if (ch as u32) < 0x20 || "<>:\"|?*".contains(ch) { '_' } else { ch }).collect();
    while c.ends_with('.') || c.ends_with(' ') {
        c.pop();
    }
    if c.is_empty() {
        return "_".into();
    }
    let base = c.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.as_bytes()[3].is_ascii_digit());
    if reserved {
        c.insert(0, '_');
    }
    c
}

fn key(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

pub(crate) fn is_full(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::StorageFull || e.kind() == io::ErrorKind::QuotaExceeded || matches!(e.raw_os_error(), Some(112) | Some(39) | Some(28))
}

const BUF: usize = 1 << 20;

/// One extraction: where files go, what's already done, progress and the first error.
pub(crate) struct Job<'a> {
    root: PathBuf,
    ctl: &'a Ctl,
    pub password: Option<String>,
    done: HashMap<String, u64>,
    journal: Mutex<File>,
    /// Whether written bytes count as progress (tar counts the compressed bytes it reads instead).
    count_writes: bool,
    files: AtomicU64,
    skipped: AtomicU64,
    stash: Mutex<Option<Error>>,
    halted: AtomicBool,
}

impl<'a> Job<'a> {
    pub fn stopped(&self) -> bool {
        self.ctl.stop.load(Ordering::Relaxed)
    }

    /// Another thread failed: the rest stop at once.
    pub fn halt(&self) {
        self.halted.store(true, Ordering::Relaxed);
    }

    pub fn halted(&self) -> bool {
        self.halted.load(Ordering::Relaxed)
    }

    pub fn progress(&self, n: u64) {
        self.ctl.done.fetch_add(n, Ordering::Relaxed);
    }

    pub fn set_total(&self, n: u64) {
        self.ctl.total.store(n, Ordering::Relaxed);
    }

    /// Checks there's room for `total` unpacked bytes (less what's already out), plus the
    /// margin Haul always leaves free. Also sets the progress total and counts finished files.
    pub fn reserve(&self, total: u64) -> Result<(), Error> {
        if self.count_writes {
            self.set_total(total);
        }
        let have: u64 = self.done.values().sum();
        let needed = total.saturating_sub(have);
        #[cfg(test)]
        let free = Some(self.ctl.free.load(Ordering::Relaxed)).filter(|f| *f > 0).or_else(|| crate::space::free(&self.root));
        #[cfg(not(test))]
        let free = crate::space::free(&self.root);
        if let Some(free) = free {
            if needed > 0 && needed + crate::space::MARGIN > free {
                return Err(Error::NoSpace { needed, free });
            }
        }
        Ok(())
    }

    fn no_space(&self) -> Error {
        let left = self.ctl.total.load(Ordering::Relaxed).saturating_sub(self.ctl.done.load(Ordering::Relaxed));
        Error::NoSpace { needed: left.max(1), free: crate::space::free(&self.root).unwrap_or(0) }
    }

    pub fn write_error(&self, e: io::Error) -> Error {
        if is_full(&e) { self.no_space() } else { Error::Failed(format!("Couldn't write the extracted files: {e}")) }
    }

    /// Keeps the first error raised inside a library callback, returned once the library gives up.
    pub fn stash(&self, e: Error) -> io::Error {
        let msg = e.to_string();
        let mut s = self.stash.lock();
        if s.is_none() || matches!(*s, Some(Error::Stopped)) && e != Error::Stopped {
            *s = Some(e);
        }
        io::Error::other(msg)
    }

    pub fn take_stash(&self) -> Option<Error> {
        self.stash.lock().take()
    }

    /// An entry that's left out (a link, or a name that would land outside the folder).
    pub fn skip(&self) {
        self.skipped.fetch_add(1, Ordering::Relaxed);
    }

    /// True if this file already came out in an earlier run (it's then not written again).
    pub fn is_done(&self, rel: &Path, size: u64) -> bool {
        self.done.get(&key(rel)) == Some(&size)
    }

    fn mark_done(&self, rel: &Path, size: u64) {
        let mut j = self.journal.lock();
        let _ = writeln!(j, "{size}\t{}", key(rel));
        let _ = j.flush();
    }

    pub fn path(&self, rel: &Path) -> PathBuf {
        self.root.join(rel)
    }

    pub fn dir(&self, rel: &Path) -> Result<(), Error> {
        std::fs::create_dir_all(self.path(rel)).map_err(|e| self.write_error(e))
    }

    /// Creates the file for `rel` (and its folders), ready to be written.
    pub fn create(&self, rel: &Path) -> Result<File, Error> {
        let p = self.path(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| self.write_error(e))?;
        }
        // A file left read-only by an earlier run can't be opened for writing.
        if let Ok(m) = std::fs::metadata(&p) {
            if m.permissions().readonly() {
                let mut perm = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                let _ = std::fs::set_permissions(&p, perm);
            }
        }
        File::create(&p).map_err(|e| self.write_error(e))
    }

    /// Records a file as finished: sets its date and adds it to the journal.
    pub fn finish(&self, rel: &Path, f: File, size: u64, mtime: Option<SystemTime>) -> Result<(), Error> {
        if let Some(t) = mtime {
            let _ = f.set_modified(t);
        }
        drop(f);
        self.mark_done(rel, size);
        let _n = self.files.fetch_add(1, Ordering::Relaxed) + 1;
        #[cfg(test)]
        {
            let after = self.ctl.stop_after.load(Ordering::Relaxed);
            if after > 0 && _n >= after {
                self.ctl.stop.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// Writes one file from `src`, which must give exactly `size` bytes. Read errors mean the
    /// archive is damaged (or, for encrypted entries, the password is wrong).
    pub fn write(&self, rel: &Path, src: &mut dyn Read, size: u64, mtime: Option<SystemTime>) -> Result<(), Error> {
        let mut f = self.create(rel)?;
        let mut buf = vec![0u8; BUF.min(size.max(1) as usize).max(64 * 1024)];
        let mut written = 0u64;
        loop {
            if self.stopped() || self.halted() {
                return Err(Error::Stopped);
            }
            let n = match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.take_stash().unwrap_or_else(|| Error::Damaged(format!("{} ({e})", key(rel))))),
            };
            f.write_all(&buf[..n]).map_err(|e| self.write_error(e))?;
            written += n as u64;
            if self.count_writes {
                self.progress(n as u64);
            }
        }
        if written != size {
            return Err(Error::Damaged(format!("{} ends early", key(rel))));
        }
        self.finish(rel, f, size, mtime)
    }

    /// Reads past an entry that's already done (solid archives must decode through it).
    pub fn drain(&self, src: &mut dyn Read) -> Result<(), Error> {
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if self.stopped() || self.halted() {
                return Err(Error::Stopped);
            }
            match src.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    if self.count_writes {
                        self.progress(n as u64);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(Error::Damaged(e.to_string())),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Running an extraction

fn stage_names(dir: &Path, stem: &str) -> (PathBuf, PathBuf) {
    let s = fix_component(stem);
    (dir.join(format!(".{s}.haul-extracting")), dir.join(format!(".{s}.haul-extracting.log")))
}

/// Ties the journal to these exact archive files, so a changed archive starts over.
fn identity(parts: &[PathBuf]) -> String {
    let mut s = String::from("haul-extract 1");
    for p in parts {
        let m = std::fs::metadata(p).ok();
        let len = m.as_ref().map(|m| m.len()).unwrap_or(0);
        let t = m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        s.push_str(&format!(" {len}:{t}"));
    }
    s
}

fn load_journal(path: &Path, ident: &str) -> Option<HashMap<String, u64>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()? != ident {
        return None;
    }
    let mut m = HashMap::new();
    for l in lines {
        if let Some((n, k)) = l.split_once('\t') {
            if let Ok(n) = n.parse() {
                m.insert(k.to_string(), n);
            }
        }
    }
    Some(m)
}

fn unique(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() && std::fs::symlink_metadata(&p).is_err() {
        return p;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !Path::new(&dir.join(name)).is_dir() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (1..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| std::fs::symlink_metadata(p).is_err()).unwrap()
}

/// The folder to write into, as an absolute path (on Windows with the `\\?\` prefix, which lifts
/// the 260-character limit on paths).
fn absolute(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Removes a folder, including files an archive marked read-only.
fn remove_all(p: &Path) {
    if std::fs::remove_dir_all(p).is_ok() || !p.exists() {
        return;
    }
    fn walk(p: &Path) {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                let path = e.path();
                if let Ok(m) = std::fs::symlink_metadata(&path) {
                    let mut perm = m.permissions();
                    if perm.readonly() {
                        #[allow(clippy::permissions_set_readonly_false)]
                        perm.set_readonly(false);
                        let _ = std::fs::set_permissions(&path, perm);
                    }
                    if m.is_dir() {
                        walk(&path);
                    }
                }
            }
        }
    }
    walk(p);
    let _ = std::fs::remove_dir_all(p);
}

/// Throws away the finished files of a stopped extraction.
pub fn discard(archive: &Path) {
    let Some(dir) = archive.parent() else { return };
    let stem = parts(archive).map(|(_, s)| s).unwrap_or_else(|_| strip_archive_ext(&archive.file_name().unwrap_or_default().to_string_lossy()));
    let (stage, log) = stage_names(dir, &stem);
    remove_all(&stage);
    let _ = std::fs::remove_file(log);
}

/// Extracts `archive` next to itself: one top-level entry is placed as it is, several go into a
/// folder named after the archive. The archive is never changed; it's deleted afterwards only if
/// `opts.delete_after` (with all its parts).
pub fn run(archive: &Path, opts: &Opts, ctl: &Ctl) -> Result<Done, Error> {
    let name = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let dir = archive.parent().ok_or_else(|| Error::Failed("bad path".into()))?.to_path_buf();
    let (vols, stem) = parts(archive)?;
    let format = detect(&vols[0], &name)?;
    let (stage, log) = stage_names(&dir, &stem);
    let ident = identity(&vols);

    let done = if stage.is_dir() { load_journal(&log, &ident) } else { None };
    let done = match done {
        Some(d) => d,
        None => {
            remove_all(&stage);
            std::fs::create_dir_all(&stage).map_err(|e| Error::Failed(format!("Couldn't create a folder next to the archive: {e}")))?;
            #[cfg(windows)]
            hide(&stage);
            std::fs::write(&log, format!("{ident}\n")).map_err(|e| Error::Failed(format!("Couldn't write next to the archive: {e}")))?;
            #[cfg(windows)]
            hide(&log);
            HashMap::new()
        }
    };
    let journal = std::fs::OpenOptions::new().append(true).open(&log).map_err(|e| Error::Failed(format!("Couldn't write next to the archive: {e}")))?;
    let job = Job {
        root: absolute(&stage),
        ctl,
        password: opts.password.clone().filter(|p| !p.is_empty()),
        done,
        journal: Mutex::new(journal),
        count_writes: !matches!(format, Format::Tar(_)),
        files: AtomicU64::new(0),
        skipped: AtomicU64::new(0),
        stash: Mutex::new(None),
        halted: AtomicBool::new(false),
    };
    ctl.done.store(0, Ordering::Relaxed);

    let result = match format {
        Format::Zip => zip::extract(&vols, &job),
        Format::SevenZ => sevenz::extract(&vols, &job),
        Format::Rar => rar::extract(&vols, &job),
        Format::Tar(s) => tar::extract(&vols, s, &job),
    };
    let result = match result {
        Err(_) if job.stopped() => Err(Error::Stopped),
        r => r,
    };
    if let Err(e) = result {
        drop(job);
        if !e.resumable() {
            remove_all(&stage);
            let _ = std::fs::remove_file(&log);
        }
        return Err(e);
    }
    let files = job.files.load(Ordering::Relaxed) + job.done.len() as u64;
    let skipped = job.skipped.load(Ordering::Relaxed);
    drop(job);

    // Everything came out and matched: move it into place.
    let entries: Vec<_> = std::fs::read_dir(&stage).map_err(|e| Error::Failed(e.to_string()))?.flatten().collect();
    let out = if entries.len() == 1 {
        let only = entries[0].path();
        let n = only.file_name().unwrap_or_default().to_string_lossy().to_string();
        let target = unique(&dir, &n);
        std::fs::rename(&only, &target).map_err(|e| Error::Failed(format!("Couldn't move the extracted files into place: {e}")))?;
        remove_all(&stage);
        target
    } else {
        let target = unique(&dir, &fix_component(&stem));
        std::fs::rename(&stage, &target).map_err(|e| Error::Failed(format!("Couldn't move the extracted files into place: {e}")))?;
        #[cfg(windows)]
        unhide(&target);
        target
    };
    let _ = std::fs::remove_file(&log);
    if opts.delete_after {
        for v in &vols {
            let _ = std::fs::remove_file(v);
        }
    }
    Ok(Done { out, files, skipped })
}

#[cfg(windows)]
fn hide(p: &Path) {
    set_hidden(p, true);
}

#[cfg(windows)]
fn unhide(p: &Path) {
    set_hidden(p, false);
}

#[cfg(windows)]
fn set_hidden(p: &Path, on: bool) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, INVALID_FILE_ATTRIBUTES};
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let a = GetFileAttributesW(w.as_ptr());
        if a == INVALID_FILE_ATTRIBUTES {
            return;
        }
        let n = if on { a | FILE_ATTRIBUTE_HIDDEN } else { a & !FILE_ATTRIBUTE_HIDDEN };
        if n != a {
            SetFileAttributesW(w.as_ptr(), n);
        }
    }
}

/// Converts a Windows FILETIME (100 ns since 1601) to a time.
pub(crate) fn filetime(t: u64) -> Option<SystemTime> {
    const EPOCH_DIFF: u64 = 11_644_473_600;
    if t == 0 {
        return None;
    }
    let secs = t / 10_000_000;
    let nanos = (t % 10_000_000) * 100;
    if secs >= EPOCH_DIFF {
        Some(SystemTime::UNIX_EPOCH + std::time::Duration::new(secs - EPOCH_DIFF, nanos as u32))
    } else {
        None
    }
}

/// Cores to use for one extraction: leaves room for downloads, never more than 4.
pub(crate) fn cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4)
}

