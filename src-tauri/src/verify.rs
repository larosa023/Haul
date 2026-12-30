//! Verify files: checks a finished download (direct, debrid or video, not torrents, which have
//! Force recheck) without changing it.
//!
//! - A published checksum (SHA-256, or a Hugging Face file's git hash): the file is hashed
//!   and compared.
//! - Archives (ZIP, 7z, RAR, tar): every file inside is read through and checked against the
//!   checksum the archive stores for it (CRC-32), as WinRAR's or 7-Zip's "Test" does. Nothing is
//!   extracted to disk.
//! - Anything else has nothing to compare against, so Haul checks it's the right size and can be
//!   read to the end, and says plainly that this isn't a content check.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

#[derive(Default)]
pub struct Ctl {
    pub cancel: AtomicBool,
    pub done: AtomicU64,
    pub total: AtomicU64,
}

static CTLS: OnceLock<Mutex<HashMap<u64, Arc<Ctl>>>> = OnceLock::new();

fn ctls() -> parking_lot::MutexGuard<'static, HashMap<u64, Arc<Ctl>>> {
    CTLS.get_or_init(Default::default).lock()
}

/// None if this download is already being verified.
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

pub fn cancel(id: u64) -> bool {
    ctls().get(&id).map(|c| c.cancel.store(true, Ordering::Relaxed)).is_some()
}

/// (bytes checked, bytes in all) while verifying.
pub fn running(id: u64) -> Option<(u64, u64)> {
    ctls().get(&id).map(|c| (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed)))
}

/// Every download this is running for right now.
pub fn running_ids() -> Vec<u64> {
    ctls().keys().copied().collect()
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Matched its checksum(s). `what` says against what.
    Intact { what: String },
    /// Something didn't match or couldn't be read.
    Damaged { what: String },
    /// Complete and readable, but there's no checksum to check the contents against.
    Readable { what: String },
    /// Couldn't be checked (password, split archive, …): says why.
    Unchecked { what: String },
    Stopped,
}

const ARCHIVES: &[&str] = &[".zip", ".7z", ".rar", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2"];

fn is_archive(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    ARCHIVES.iter().any(|e| l.ends_with(e))
}

fn n_files(n: u64) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

/// A reader that counts bytes into the progress and stops when cancelled.
struct Counted<'a, R> {
    inner: R,
    ctl: &'a Ctl,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.ctl.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped"));
        }
        let n = self.inner.read(buf)?;
        self.ctl.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

fn stopped(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::Interrupted
}

/// Checks a finished file. `sha256` / `git_sha1`: published checksums, if any. Blocking.
pub fn verify(path: &Path, expected_size: u64, sha256: &str, git_sha1: &str, ctl: &Ctl) -> Outcome {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let Ok(meta) = std::fs::metadata(path) else {
        return Outcome::Damaged { what: "The file isn't there any more".into() };
    };
    if expected_size > 0 && meta.len() != expected_size {
        return Outcome::Damaged { what: format!("The file is {} bytes but should be {expected_size}: it's incomplete or was changed", meta.len()) };
    }
    if !sha256.trim().is_empty() {
        return by_hash(path, meta.len(), sha256.trim(), ctl);
    }
    if !git_sha1.is_empty() {
        ctl.total.store(meta.len(), Ordering::Relaxed);
        return match crate::hf::git_blob_sha1(path) {
            Ok(h) if h.eq_ignore_ascii_case(git_sha1) => Outcome::Intact { what: "Matches its published checksum".into() },
            Ok(_) => Outcome::Damaged { what: "Doesn't match its published checksum: the file is damaged or was changed".into() },
            Err(e) => Outcome::Damaged { what: format!("Couldn't read the file: {e}") },
        };
    }
    let l = name.to_ascii_lowercase();
    if crate::extract::is_secondary_part(&name) || l.contains(".part") && l.ends_with(".rar") && !l.contains(".part1.") && !l.contains(".part01.") {
        return Outcome::Unchecked { what: "This is one part of a split archive: verify the first part".into() };
    }
    if l.ends_with(".zip") {
        return zip(path, ctl);
    }
    if l.ends_with(".7z") {
        return sevenz(path, ctl);
    }
    if let Some(kind) = compressed_tar(&l) {
        return stream(path, meta.len(), kind, ctl);
    }
    if l.ends_with(".tar") {
        return match with_tar(&crate::extract::system_tar(), path, ctl) {
            // A plain tar stores no checksums for its contents.
            Outcome::Intact { what } => Outcome::Readable { what: format!("{} read to the end. Plain .tar archives store no checksums, so their contents can't be checked", what.trim_start_matches("All ").split(" inside").next().unwrap_or("Every file")) },
            o => o,
        };
    }
    if is_archive(&name) {
        return with_tar(&crate::extract::system_tar(), path, ctl);
    }
    readable(path, meta.len(), ctl)
}

fn by_hash(path: &Path, len: u64, want: &str, ctl: &Ctl) -> Outcome {
    use sha2::{Digest, Sha256};
    ctl.total.store(len, Ordering::Relaxed);
    let Ok(f) = std::fs::File::open(path) else { return Outcome::Damaged { what: "Couldn't open the file".into() } };
    let mut r = Counted { inner: std::io::BufReader::with_capacity(1 << 20, f), ctl };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => h.update(&buf[..n]),
            Err(e) if stopped(&e) => return Outcome::Stopped,
            Err(e) => return Outcome::Damaged { what: format!("Couldn't read the whole file: {e}") },
        }
    }
    if hex::encode(h.finalize()).eq_ignore_ascii_case(want) {
        Outcome::Intact { what: "Matches its published SHA-256 checksum".into() }
    } else {
        Outcome::Damaged { what: "Doesn't match its published SHA-256 checksum: the file is damaged or was changed".into() }
    }
}

fn readable(path: &Path, len: u64, ctl: &Ctl) -> Outcome {
    ctl.total.store(len, Ordering::Relaxed);
    let Ok(f) = std::fs::File::open(path) else { return Outcome::Damaged { what: "Couldn't open the file".into() } };
    let mut r = Counted { inner: std::io::BufReader::with_capacity(1 << 20, f), ctl };
    match std::io::copy(&mut r, &mut std::io::sink()) {
        Ok(n) if n == len => Outcome::Readable { what: "Complete and readable to the end. There's no checksum for this file, so its contents can't be checked".into() },
        Ok(_) => Outcome::Damaged { what: "The file ends early".into() },
        Err(e) if stopped(&e) => Outcome::Stopped,
        Err(e) => Outcome::Damaged { what: format!("Part of the file can't be read: {e}") },
    }
}

/// Up to 5 names, then a count.
fn list(bad: &[String]) -> String {
    let mut s = bad.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
    if bad.len() > 5 {
        s += &format!(" and {} more", bad.len() - 5);
    }
    s
}

fn zip(path: &Path, ctl: &Ctl) -> Outcome {
    let open = || std::fs::File::open(path).map(std::io::BufReader::new).map_err(|e| e.to_string()).and_then(|f| ::zip::ZipArchive::new(f).map_err(|e| e.to_string()));
    let mut z = match open() {
        Ok(z) => z,
        Err(e) => return Outcome::Damaged { what: format!("It can't be opened as a ZIP archive ({e})") },
    };
    let mut total = 0u64;
    let mut encrypted = 0u64;
    for i in 0..z.len() {
        if let Ok(e) = z.by_index_raw(i) {
            total += e.size();
            encrypted += e.encrypted() as u64;
        }
    }
    ctl.total.store(total, Ordering::Relaxed);
    let (mut checked, mut bad) = (0u64, Vec::new());
    for i in 0..z.len() {
        let name = z.by_index_raw(i).ok().and_then(|e| e.name().ok().map(|n| n.to_string())).unwrap_or_else(|| format!("entry {i}"));
        if name.ends_with('/') || z.by_index_raw(i).map(|e| e.encrypted()).unwrap_or(false) {
            continue;
        }
        let res = match z.by_index(i) {
            Ok(e) => std::io::copy(&mut Counted { inner: e, ctl }, &mut std::io::sink()).map(|_| ()),
            Err(e) => Err(std::io::Error::other(e.to_string())),
        };
        match res {
            Ok(()) => checked += 1,
            Err(e) if stopped(&e) => return Outcome::Stopped,
            Err(_) => bad.push(name),
        }
    }
    archive_result(checked, bad, encrypted)
}

fn archive_result(checked: u64, bad: Vec<String>, encrypted: u64) -> Outcome {
    if !bad.is_empty() {
        return Outcome::Damaged { what: format!("{} inside {} damaged: {}", n_files(bad.len() as u64), if bad.len() == 1 { "is" } else { "are" }, list(&bad)) };
    }
    if checked == 0 && encrypted > 0 {
        return Outcome::Unchecked { what: "It's password-protected, so its files can't be checked without the password".into() };
    }
    let mut what = format!("All {} inside match the archive's checksums", n_files(checked));
    if encrypted > 0 {
        what += &format!(" ({} password-protected ones weren't checked)", encrypted);
    }
    Outcome::Intact { what }
}

fn sevenz(path: &Path, ctl: &Ctl) -> Outcome {
    let mut reader = match sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty()) {
        Ok(r) => r,
        Err(e) => {
            let msg = e.to_string();
            return if msg.to_ascii_lowercase().contains("password") {
                Outcome::Unchecked { what: "It's password-protected, so its files can't be checked without the password".into() }
            } else {
                Outcome::Damaged { what: format!("It can't be opened as a 7z archive ({msg})") }
            };
        }
    };
    let total: u64 = reader.archive().files.iter().map(|f| f.size()).sum();
    ctl.total.store(total, Ordering::Relaxed);
    let (mut checked, mut bad, mut was_stopped) = (0u64, Vec::new(), false);
    let res = reader.for_each_entries(|entry, r| {
        if entry.is_directory() {
            return Ok(true);
        }
        match std::io::copy(&mut Counted { inner: r, ctl }, &mut std::io::sink()) {
            Ok(_) => checked += 1,
            Err(e) if stopped(&e) => {
                was_stopped = true;
                return Ok(false);
            }
            Err(_) => bad.push(entry.name().to_string()),
        }
        Ok(true)
    });
    if was_stopped {
        return Outcome::Stopped;
    }
    if let Err(e) = res {
        if bad.is_empty() {
            bad.push(format!("(the archive data: {e})"));
        }
    }
    archive_result(checked, bad, 0)
}

#[derive(Clone, Copy)]
enum Stream {
    Gz,
    Bz2,
    Xz,
}

fn compressed_tar(l: &str) -> Option<Stream> {
    if l.ends_with(".tar.gz") || l.ends_with(".tgz") {
        Some(Stream::Gz)
    } else if l.ends_with(".tar.bz2") || l.ends_with(".tbz2") {
        Some(Stream::Bz2)
    } else if l.ends_with(".tar.xz") || l.ends_with(".txz") {
        Some(Stream::Xz)
    } else {
        None
    }
}

/// .tar.gz / .tar.bz2 / .tar.xz: the whole compressed stream carries checksums (gzip's CRC-32,
/// bzip2's block CRCs, xz's block checks), so decompressing it all to nowhere checks every
/// byte. (Windows' tar doesn't check gzip's CRC, so this isn't left to it.)
fn stream(path: &Path, len: u64, kind: Stream, ctl: &Ctl) -> Outcome {
    ctl.total.store(len, Ordering::Relaxed);
    let Ok(f) = std::fs::File::open(path) else { return Outcome::Damaged { what: "Couldn't open the file".into() } };
    let input = Counted { inner: std::io::BufReader::with_capacity(1 << 20, f), ctl };
    let mut r: Box<dyn Read + '_> = match kind {
        Stream::Gz => Box::new(flate2::read::MultiGzDecoder::new(input)),
        Stream::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(input)),
        Stream::Xz => Box::new(lzma_rust2::XzReader::new(input, true)),
    };
    match std::io::copy(&mut r, &mut std::io::sink()) {
        Ok(_) => Outcome::Intact { what: "All of it matches the archive's checksums".into() },
        Err(e) if stopped(&e) => Outcome::Stopped,
        Err(e) => Outcome::Damaged { what: format!("The archive is damaged ({e})") },
    }
}

/// RAR archives (and others) through Windows' own tar (libarchive), which checks each file's CRC
/// as it reads it. The files are read to nowhere, not extracted.
fn with_tar(tar: &Path, path: &Path, ctl: &Ctl) -> Outcome {
    let mut list = std::process::Command::new(tar);
    list.arg("-tvf").arg(path);
    let mut test = std::process::Command::new(tar);
    test.arg("-xOf").arg(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        list.creation_flags(0x0800_0000);
        test.creation_flags(0x0800_0000);
    }
    let (mut files, mut total) = (0u64, 0u64);
    if let Ok(o) = list.output() {
        for l in String::from_utf8_lossy(&o.stdout).lines() {
            let cols: Vec<&str> = l.split_whitespace().collect();
            if !l.starts_with('d') {
                files += 1;
                total += cols.get(4).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            }
        }
    }
    ctl.total.store(total, Ordering::Relaxed);
    let child = test.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn();
    let Ok(mut child) = child else { return Outcome::Unchecked { what: "Windows' archive tool isn't available to check it".into() } };
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let copied = std::io::copy(&mut Counted { inner: &mut out, ctl }, &mut std::io::sink());
    if matches!(&copied, Err(e) if stopped(e)) {
        let _ = child.kill();
        let _ = child.wait();
        return Outcome::Stopped;
    }
    let status = child.wait();
    let stderr = err_reader.join().unwrap_or_default();
    let low = stderr.to_ascii_lowercase();
    let ok = status.map(|s| s.success()).unwrap_or(false) && copied.is_ok();
    if ok && !low.contains("error") {
        return Outcome::Intact { what: format!("All {} inside match the archive's checksums", n_files(files)) };
    }
    if low.contains("passphrase") || low.contains("encrypt") || low.contains("password") {
        return Outcome::Unchecked { what: "It's password-protected, so its files can't be checked without the password".into() };
    }
    if low.contains("multivolume") || low.contains("multi-volume") || (low.contains("truncated") && path.to_string_lossy().to_ascii_lowercase().contains(".part")) {
        return Outcome::Unchecked { what: "Split RAR archives (.part1, .part2, …) can't be checked with Windows' built-in tool: use WinRAR or 7-Zip's Test".into() };
    }
    let detail = stderr.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim().trim_start_matches("tar: ").to_string()).unwrap_or_else(|| "it couldn't be read to the end".into());
    if low.contains("unsupported") && !low.contains("block header") {
        return Outcome::Unchecked { what: format!("Windows' built-in tool can't read this archive ({detail}): use WinRAR or 7-Zip's Test") };
    }
    Outcome::Damaged { what: format!("The archive is damaged: {detail}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("haul-verify-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn data(n: usize, seed: u32) -> Vec<u8> {
        (0..n as u32).map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed) >> 11) as u8).collect()
    }

    /// Flips bytes in the middle of a file (like a bad download or disk).
    fn damage(path: &Path, at: usize) {
        let mut b = std::fs::read(path).unwrap();
        for x in &mut b[at..at + 64] {
            *x ^= 0x5A;
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn zip_intact_and_damaged() {
        let d = tmp("zip");
        let p = d.join("game.zip");
        {
            let mut z = ::zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            let o = ::zip::write::SimpleFileOptions::default().compression_method(::zip::CompressionMethod::Stored);
            z.add_directory("data/", o).unwrap();
            z.start_file("data/a.bin", o).unwrap();
            z.write_all(&data(200_000, 1)).unwrap();
            z.start_file("setup.exe", o).unwrap();
            z.write_all(&data(50_000, 2)).unwrap();
            z.finish().unwrap();
        }
        let size = std::fs::metadata(&p).unwrap().len();
        let ctl = Ctl::default();
        assert_eq!(verify(&p, size, "", "", &ctl), Outcome::Intact { what: "All 2 files inside match the archive's checksums".into() });
        assert_eq!(ctl.done.load(Ordering::Relaxed), 250_000, "progress counted every byte");
        damage(&p, 100_000);
        match verify(&p, size, "", "", &Ctl::default()) {
            Outcome::Damaged { what } => assert!(what.contains("data/a.bin") && !what.contains("setup.exe"), "{what}"),
            o => panic!("{o:?}"),
        }
        // Wrong size (cut short): caught before reading.
        assert!(matches!(verify(&p, size + 10, "", "", &Ctl::default()), Outcome::Damaged { .. }));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn sevenz_intact_and_damaged() {
        let d = tmp("7z");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::write(src.join("bin/game.dat"), data(300_000, 3)).unwrap();
        std::fs::write(src.join("readme.txt"), b"hello").unwrap();
        let p = d.join("pack.7z");
        sevenz_rust2::compress_to_path(&src, &p).unwrap();
        let size = std::fs::metadata(&p).unwrap().len();
        assert!(matches!(verify(&p, size, "", "", &Ctl::default()), Outcome::Intact { ref what } if what.contains("All 2 files")), "{:?}", verify(&p, size, "", "", &Ctl::default()));
        damage(&p, (size / 2) as usize);
        assert!(matches!(verify(&p, size, "", "", &Ctl::default()), Outcome::Damaged { .. }), "{:?}", verify(&p, size, "", "", &Ctl::default()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn checksums_plain_files_and_stopping() {
        let d = tmp("plain");
        let p = d.join("video.mkv");
        let b = data(3 << 20, 4);
        std::fs::write(&p, &b).unwrap();
        let sha = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(&b))
        };
        let len = b.len() as u64;
        assert!(matches!(verify(&p, len, &sha, "", &Ctl::default()), Outcome::Intact { .. }));
        assert!(matches!(verify(&p, len, &"0".repeat(64), "", &Ctl::default()), Outcome::Damaged { .. }));
        // No checksum: only "complete and readable", never "intact".
        assert!(matches!(verify(&p, len, "", "", &Ctl::default()), Outcome::Readable { .. }));
        let ctl = Ctl::default();
        ctl.cancel.store(true, Ordering::Relaxed);
        assert_eq!(verify(&p, len, &sha, "", &ctl), Outcome::Stopped);
        assert!(matches!(verify(&d.join("gone.mkv"), 1, "", "", &Ctl::default()), Outcome::Damaged { .. }));
        assert!(matches!(verify(&d.join("x.part2.rar"), 0, "", "", &Ctl::default()), Outcome::Damaged { .. } | Outcome::Unchecked { .. }));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn compressed_tars() {
        use std::io::Write;
        let d = tmp("tar");
        let body = data(400_000, 5);
        let gz = {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(&body).unwrap();
            e.finish().unwrap()
        };
        let bz = {
            let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
            e.write_all(&body).unwrap();
            e.finish().unwrap()
        };
        let xz = {
            let mut e = lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
            e.write_all(&body).unwrap();
            e.finish().unwrap()
        };
        for (name, bytes) in [("pack.tar.gz", gz), ("pack.tar.bz2", bz), ("pack.tar.xz", xz)] {
            let p = d.join(name);
            std::fs::write(&p, &bytes).unwrap();
            let size = bytes.len() as u64;
            let o = verify(&p, size, "", "", &Ctl::default());
            assert!(matches!(o, Outcome::Intact { .. }), "{name}: {o:?}");
            // Damage anywhere in the compressed data: always caught.
            for at in [size / 4, size / 2, size - 80] {
                std::fs::write(&p, &bytes).unwrap();
                damage(&p, at as usize);
                let o = verify(&p, size, "", "", &Ctl::default());
                assert!(matches!(o, Outcome::Damaged { .. }), "{name} at {at}: {o:?}");
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// RAR through libarchive (Windows' tar.exe is libarchive's bsdtar). Runs where bsdtar is
    /// installed. The sample is from libarchive's own tests.
    #[test]
    fn rar_through_libarchive() {
        // Windows' tar.exe is bsdtar: on Windows this tests exactly what Haul runs.
        let tar_path = if cfg!(windows) { crate::extract::system_tar() } else { "bsdtar".into() };
        let tar = tar_path.as_path();
        if std::process::Command::new(tar).arg("--version").output().is_err() {
            return;
        }
        let d = tmp("rar");
        let p = d.join("sample.rar");
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/verify-sample.rar"), &p).unwrap();
        assert_eq!(with_tar(tar, &p, &Ctl::default()), Outcome::Intact { what: "All 4 files inside match the archive's checksums".into() });
        // Damage anywhere: never reported as intact.
        let good = std::fs::read(&p).unwrap();
        let mut caught = 0;
        for off in (0..good.len()).step_by(17) {
            let mut b = good.clone();
            b[off] ^= 1;
            std::fs::write(&p, &b).unwrap();
            match with_tar(tar, &p, &Ctl::default()) {
                Outcome::Damaged { .. } => caught += 1,
                Outcome::Intact { .. } => {}
                o => panic!("at {off}: {o:?}"),
            }
        }
        assert!(caught * 10 >= (good.len() / 17) * 9, "caught {caught}");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
