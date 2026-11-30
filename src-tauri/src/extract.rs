//! Extracting archives, with HatchZip's engine (hatchzip-core): ZIP, 7z, RAR, tar and
//! .tar.gz, split ones too, with passwords.
//!
//! Two ways to extract. Normally the archive is kept, as any extractor does. "In place" frees
//! the archive as the files come out, so a 200 GB archive that unpacks to 200 GB needs about
//! 200 GB free, not 400. Haul uses it only when the archive is no longer needed for seeding and
//! either the user asked for it or there isn't room otherwise. Progress is saved as it goes, so
//! an extraction that's stopped (or interrupted by a crash or power cut) continues where it was.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use hatchzip_core::engine::{Outcome, Progress, Run};
use hatchzip_core::session::{self, Output, State};

/// Free space never used up by an extraction.
const KEEP_FREE: u64 = 2 << 30;

pub fn is_archive(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    [".zip", ".7z", ".rar", ".tar", ".tar.gz", ".tgz", ".7z.001", ".zip.001"].iter().any(|e| l.ends_with(e))
}

/// For "x.part2.rar" (and later parts) only the first part is extracted.
fn rar_part(name: &str) -> Option<(String, u32)> {
    let l = name.to_ascii_lowercase();
    let stem = l.strip_suffix(".rar")?;
    let (base, part) = stem.rsplit_once(".part")?;
    let n: u32 = part.parse().ok()?;
    Some((base.to_string(), n))
}

/// Archives that shouldn't be extracted on their own (later RAR volumes, split 7z/zip parts).
pub fn is_secondary_part(name: &str) -> bool {
    if let Some((_, n)) = rar_part(name) {
        return n > 1;
    }
    let l = name.to_ascii_lowercase();
    // x.7z.002 / x.zip.002 / x.r00 style volumes
    l.ends_with(".r00") || l.rsplit_once('.').map(|(_, e)| e.len() == 3 && e.chars().all(|c| c.is_ascii_digit()) && e != "001").unwrap_or(false)
}

pub fn system_tar() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("tar"))
}

// ---------------------------------------------------------------- progress and stop

#[derive(Default)]
pub struct Ctl {
    pub stop: AtomicBool,
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// Extracting in place (the archive shrinks as it goes).
    pub in_place: AtomicBool,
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

/// Pauses a running extraction (it continues from there next time).
pub fn stop(id: u64) -> bool {
    ctls().get(&id).map(|c| c.stop.store(true, Ordering::Relaxed)).is_some()
}

/// (done, total, in place) while extracting.
pub fn running(id: u64) -> Option<(u64, u64, bool)> {
    ctls().get(&id).map(|c| (c.done.load(Ordering::Relaxed), c.total.load(Ordering::Relaxed), c.in_place.load(Ordering::Relaxed)))
}

/// An extraction was started and not finished (stopped, or interrupted).
#[allow(dead_code)]
pub fn half_done(archive: &Path) -> bool {
    session::locate(archive).map(|(_, paths)| paths.exists()).unwrap_or(false)
}

// ---------------------------------------------------------------- extracting

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Keep the archive (torrents that seed it, or when asked).
    Keep,
    /// Keep it if there's room for both, else extract in place.
    InPlaceIfNeeded,
    /// Free the archive as it goes.
    InPlace,
}

#[derive(Debug, PartialEq)]
pub enum Done {
    Extracted { out: PathBuf, in_place: bool, warning: Option<String> },
    /// Stopped; it continues from there next time.
    Paused,
    /// Encrypted: no password given, or the wrong one.
    Password { wrong: bool },
    /// Not enough free space, even in place.
    NoSpace { needed: u64, free: u64 },
}

/// Extracts `archive` next to itself (HatchZip's "Extract here": an archive with one folder or
/// file at its top goes right next to it, anything else into a folder named after it). A
/// half-done extraction of the same archive continues instead.
pub fn extract(archive: &Path, mode: Mode, password: Option<String>, ctl: &Arc<Ctl>) -> anyhow::Result<Done> {
    let (primary, paths) = session::locate(archive)?;
    let reads = Arc::new(hatchzip_core::archive::storage::Reads::default());
    let dir = primary.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut asked = false;
    let mut wrong = false;
    let opened = session::open_encrypted(&primary, &paths, Output::Default, None, true, password.clone(), &reads, |was_wrong| {
        // Haul asks in its own window; stop here and say so.
        asked = true;
        wrong = was_wrong || password.is_some();
        None
    });
    let state = match opened {
        Ok((s, _)) => s,
        Err(_) if asked => return Ok(Done::Password { wrong }),
        Err(e) => return Err(e),
    };
    let (job, journal) = match state {
        State::Orphan(mut journal) => {
            let warning = hatchzip_core::engine::finish_orphaned(&mut journal, &paths)?;
            return Ok(Done::Extracted { out: journal.output.clone(), in_place: !journal.keep, warning });
        }
        State::Resume(job, journal) => {
            let keep = session::keeps_archive(&journal, false)?;
            let plan = session::plan(&job, &journal.output, true, KEEP_FREE, keep)?;
            if !plan.fits {
                return Ok(Done::NoSpace { needed: plan.needed + plan.keep_free, free: plan.free });
            }
            session::clear_uncommitted(&job, &journal.output)?;
            (job, journal)
        }
        State::Fresh(job, default_out) => {
            let out = pick_output(&job, &dir, &default_out)?;
            let keep_plan = session::plan(&job, &out, false, KEEP_FREE, true)?;
            let in_place_ok = job.in_place_refusal().is_none();
            let keep = match mode {
                Mode::Keep => true,
                Mode::InPlace => !in_place_ok,
                Mode::InPlaceIfNeeded => keep_plan.fits || !in_place_ok,
            };
            let plan = if keep { keep_plan } else { session::plan(&job, &out, false, KEEP_FREE, false)? };
            if !plan.fits {
                return Ok(Done::NoSpace { needed: plan.needed + plan.keep_free, free: plan.free });
            }
            let journal = session::begin(&job, &paths, out, keep, None)?;
            (job, journal)
        }
    };
    let total = journal.total_size;
    ctl.total.store(total, Ordering::Relaxed);
    ctl.done.store(total.saturating_sub(job.remaining_size()), Ordering::Relaxed);
    ctl.in_place.store(!journal.keep, Ordering::Relaxed);
    let in_place = !journal.keep;
    let single = session::single_root(&job);
    let first = job.units.iter().flat_map(|u| &u.items).filter_map(|i| i.path.components().next()).next().map(|c| c.as_os_str().to_owned());
    let output = journal.output.clone();
    let counter = ctl.clone();
    let run = Run {
        job,
        journal,
        paths,
        stop: &ctl.stop,
        progress: Progress {
            on_bytes: Box::new(move |n| {
                counter.done.fetch_add(n, Ordering::Relaxed);
            }),
            on_commit: Box::new(|_| {}),
        },
        keep_free: KEEP_FREE,
    };
    let result = run.execute();
    match result? {
        Outcome::Paused => Ok(Done::Paused),
        Outcome::Finished(warning) => {
            // "Extract here" with one top entry: point at that folder or file.
            let out = if single && output == dir { first.map(|f| output.join(f)).unwrap_or(output) } else { output };
            Ok(Done::Extracted { out, in_place, warning })
        }
    }
}

/// Where a fresh extraction goes: next to the archive when it has one top entry that's free,
/// else a folder named after it (numbered if that's taken).
fn pick_output(job: &hatchzip_core::engine::Job, dir: &Path, default_out: &Path) -> anyhow::Result<PathBuf> {
    if session::single_root(job) && session::existing(job, dir).map(|f| f.is_empty()).unwrap_or(false) {
        if let Ok(out) = session::retarget(job, dir) {
            return Ok(out);
        }
    }
    let mut out = default_out.to_path_buf();
    let base = out.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut n = 1;
    while out.exists() && std::fs::read_dir(&out).map(|mut r| r.next().is_some()).unwrap_or(true) {
        out = dir.join(format!("{base} ({n})"));
        n += 1;
    }
    session::retarget(job, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parts() {
        assert!(is_secondary_part("a.part2.rar"));
        assert!(!is_secondary_part("a.part1.rar"));
        assert!(!is_secondary_part("a.rar"));
        assert!(is_secondary_part("a.7z.002"));
        assert!(!is_secondary_part("a.7z.001"));
        assert!(!is_secondary_part("a.mp4"));
        assert!(is_archive("Game.part1.rar") && is_archive("x.tar.gz") && is_archive("y.7z.001") && !is_archive("a.mkv"));
    }

    fn zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let o: zip::write::SimpleFileOptions = Default::default();
        for (n, b) in files {
            z.start_file(*n, o).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap();
    }

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("haul-x-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn keeps_or_frees_the_archive() {
        let dir = tmp("modes");
        let zpath = dir.join("pack.zip");
        zip(&zpath, &[("a.txt", b"hello"), ("b/c.txt", b"world")]);
        let ctl = Arc::new(Ctl::default());
        let r = extract(&zpath, Mode::Keep, None, &ctl).unwrap();
        assert_eq!(r, Done::Extracted { out: dir.join("pack"), in_place: false, warning: None });
        assert_eq!(std::fs::read_to_string(dir.join("pack/b/c.txt")).unwrap(), "world");
        assert!(zpath.exists(), "kept");
        assert_eq!(ctl.done.load(Ordering::Relaxed), ctl.total.load(Ordering::Relaxed));
        // Again: the folder is taken, so it goes into "pack (1)", and in place frees the archive.
        let r = extract(&zpath, Mode::InPlace, None, &Arc::new(Ctl::default())).unwrap();
        assert!(matches!(r, Done::Extracted { ref out, in_place: true, .. } if *out == dir.join("pack (1)")), "{r:?}");
        assert!(!zpath.exists(), "freed");
        assert_eq!(std::fs::read_to_string(dir.join("pack (1)/a.txt")).unwrap(), "hello");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn one_top_folder_goes_next_to_it() {
        let dir = tmp("single");
        let zpath = dir.join("Game v1.zip");
        zip(&zpath, &[("Game/run.txt", b"x"), ("Game/data/a.bin", b"y")]);
        let r = extract(&zpath, Mode::InPlaceIfNeeded, None, &Arc::new(Ctl::default())).unwrap();
        assert!(matches!(r, Done::Extracted { ref out, in_place: false, .. } if *out == dir.join("Game")), "{r:?}");
        assert!(dir.join("Game/data/a.bin").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn asks_for_passwords() {
        use zip::unstable::write::FileOptionsExt;
        let dir = tmp("pw");
        let zpath = dir.join("locked.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&zpath).unwrap());
            let o = zip::write::SimpleFileOptions::default().with_deprecated_encryption(b"secret");
            z.start_file("s.txt", o).unwrap();
            z.write_all(b"hidden").unwrap();
            z.finish().unwrap();
        }
        assert_eq!(extract(&zpath, Mode::Keep, None, &Arc::new(Ctl::default())).unwrap(), Done::Password { wrong: false });
        assert_eq!(extract(&zpath, Mode::Keep, Some("nope".into()), &Arc::new(Ctl::default())).unwrap(), Done::Password { wrong: true });
        let r = extract(&zpath, Mode::Keep, Some("secret".into()), &Arc::new(Ctl::default())).unwrap();
        assert!(matches!(r, Done::Extracted { .. }), "{r:?}");
        assert_eq!(std::fs::read_to_string(dir.join("s.txt")).unwrap(), "hidden");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stops_and_resumes() {
        let dir = tmp("resume");
        let zpath = dir.join("big.zip");
        let blob = vec![7u8; 3 << 20];
        let files: Vec<(String, Vec<u8>)> = (0..12).map(|i| (format!("f{i:02}.bin"), blob.clone())).collect();
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        zip(&zpath, &refs);
        let ctl = Arc::new(Ctl::default());
        ctl.stop.store(true, Ordering::Relaxed);
        let r = extract(&zpath, Mode::InPlace, None, &ctl).unwrap();
        assert_eq!(r, Done::Paused);
        assert!(half_done(&zpath));
        let r = extract(&zpath, Mode::InPlace, None, &Arc::new(Ctl::default())).unwrap();
        assert!(matches!(r, Done::Extracted { in_place: true, .. }), "{r:?}");
        assert_eq!(std::fs::read(dir.join("big/f11.bin")).unwrap().len(), 3 << 20);
        assert!(!half_done(&zpath));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
