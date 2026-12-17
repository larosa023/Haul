//! ZIP (including ZIP64, AES and ZipCrypto passwords, and byte-split .zip.001 sets). Big archives
//! are extracted by several threads, each taking a run of files in the order they're stored.

use super::reader::{PosReader, Volumes};
use super::{clean, cores, Error, Job};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use zip::result::ZipError;
use zip::ZipArchive;

struct Entry {
    index: usize,
    rel: PathBuf,
    size: u64,
    packed: u64,
    encrypted: bool,
    mtime: Option<SystemTime>,
}

fn open_error(e: ZipError) -> Error {
    match e {
        ZipError::Io(e) => Error::Failed(format!("Couldn't read the archive: {e}")),
        ZipError::InvalidArchive(m) => Error::Damaged(format!("not a complete ZIP file ({m})")),
        ZipError::UnsupportedArchive(m) => Error::Failed(format!("This ZIP file uses something Haul can't read: {m}")),
        e => Error::Damaged(e.to_string()),
    }
}

fn entry_error(e: ZipError, encrypted: bool) -> Error {
    match e {
        ZipError::InvalidPassword => Error::Password { wrong: true },
        ZipError::UnsupportedArchive(m) if m == ZipError::PASSWORD_REQUIRED => Error::Password { wrong: false },
        ZipError::UnsupportedArchive(m) => Error::Failed(format!("This ZIP file uses something Haul can't read: {m}")),
        ZipError::CompressionMethodNotSupported(m) => Error::Failed(format!("This ZIP file uses a compression method Haul can't read ({m})")),
        _ if encrypted => Error::Password { wrong: true },
        e => Error::Damaged(e.to_string()),
    }
}

fn local_time(d: zip::DateTime) -> Option<SystemTime> {
    use chrono::TimeZone;
    let t = chrono::NaiveDate::from_ymd_opt(d.year() as i32, d.month() as u32, d.day() as u32)?.and_hms_opt(d.hour() as u32, d.minute() as u32, d.second() as u32)?;
    chrono::Local.from_local_datetime(&t).earliest().map(SystemTime::from)
}

pub fn extract(parts: &[PathBuf], job: &Job) -> Result<(), Error> {
    let vols = Volumes::open(parts).map_err(|e| Error::Failed(format!("Couldn't open the archive: {e}")))?;
    let z = ZipArchive::new(PosReader::new(vols)).map_err(open_error)?;

    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for i in 0..z.len() {
        let f = z.by_index_data(i).map_err(open_error)?;
        let name = f.name().map_err(open_error)?.to_string();
        if f.is_symlink() {
            job.skip();
            continue;
        }
        let Some(rel) = clean(&name) else {
            if !name.trim_matches(['/', '\\', '.']).is_empty() {
                job.skip();
            }
            continue;
        };
        if f.is_dir() {
            dirs.push(rel);
            continue;
        }
        files.push((f.header_start(), Entry { index: i, rel, size: f.size(), packed: f.compressed_size(), encrypted: f.encrypted(), mtime: f.last_modified().and_then(local_time) }));
    }
    job.reserve(files.iter().map(|(_, e)| e.size).sum())?;
    if job.password.is_none() && files.iter().any(|(_, e)| e.encrypted && !job.is_done(&e.rel, e.size)) {
        return Err(Error::Password { wrong: false });
    }
    for d in &dirs {
        job.dir(d)?;
    }
    files.sort_by_key(|(start, _)| *start);
    let files: Vec<Entry> = files.into_iter().map(|(_, e)| e).collect();

    // Split into runs of about equal packed size, one per thread.
    let packed: u64 = files.iter().map(|e| e.packed).sum();
    let threads = if packed < 32 << 20 { 1 } else { cores().min(files.len()).max(1) };
    let mut runs: Vec<&[Entry]> = Vec::new();
    let per = packed / threads as u64 + 1;
    let (mut start, mut acc) = (0, 0u64);
    for (i, e) in files.iter().enumerate() {
        acc += e.packed;
        if acc >= per && runs.len() + 1 < threads {
            runs.push(&files[start..=i]);
            start = i + 1;
            acc = 0;
        }
    }
    if start < files.len() {
        runs.push(&files[start..]);
    }

    let results: Vec<Result<(), Error>> = std::thread::scope(|s| {
        let handles: Vec<_> = runs
            .iter()
            .map(|run| {
                let mut z = z.clone();
                s.spawn(move || {
                    let r = work(&mut z, run, job);
                    if r.is_err() {
                        // Let the other threads stop too.
                        job.halt();
                    }
                    r
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(Error::Failed("Extracting crashed".into())))).collect()
    });
    first_error(results, job)
}

/// The most telling error from several threads: a real failure beats "stopped".
pub(crate) fn first_error(results: Vec<Result<(), Error>>, job: &Job) -> Result<(), Error> {
    let errs: Vec<Error> = results.into_iter().filter_map(|r| r.err()).collect();
    if errs.is_empty() {
        return Ok(());
    }
    if let Some(e) = errs.iter().find(|e| **e != Error::Stopped) {
        return Err(e.clone());
    }
    Err(job.take_stash().filter(|e| *e != Error::Stopped).unwrap_or(Error::Stopped))
}

fn work(z: &mut ZipArchive<PosReader>, run: &[Entry], job: &Job) -> Result<(), Error> {
    for e in run {
        if job.stopped() || job.halted() {
            return Err(Error::Stopped);
        }
        if job.is_done(&e.rel, e.size) {
            job.progress(e.size);
            continue;
        }
        let pw = job.password.as_deref().unwrap_or("");
        let mut f = if e.encrypted { z.by_index_decrypt(e.index, pw.as_bytes()) } else { z.by_index(e.index) }.map_err(|x| entry_error(x, e.encrypted))?;
        match job.write(Path::new(&e.rel), &mut f, e.size, e.mtime) {
            Err(Error::Damaged(_)) if e.encrypted => return Err(Error::Password { wrong: true }),
            r => r?,
        }
    }
    Ok(())
}
