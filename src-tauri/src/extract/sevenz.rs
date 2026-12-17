//! 7z (solid and not, AES passwords, byte-split .7z.001 sets). Each compressed block is decoded
//! by its own thread, and every file is checked against its stored CRC-32.

use super::reader::{PosReader, Volumes};
use super::zip::first_error;
use super::{clean, cores, Error, Job};
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

fn map_error(e: sevenz_rust2::Error, job: &Job) -> Error {
    use sevenz_rust2::Error as E;
    if let Some(s) = job.take_stash() {
        return s;
    }
    let has_pw = job.password.is_some();
    match e {
        E::PasswordRequired => Error::Password { wrong: false },
        E::MaybeBadPassword(_) => Error::Password { wrong: true },
        E::ChecksumVerificationFailed if has_pw => Error::Password { wrong: true },
        E::ChecksumVerificationFailed => Error::Damaged("a file inside doesn't match its checksum".into()),
        E::BadSignature(_) => Error::Damaged("not a complete 7z file".into()),
        E::UnsupportedCompressionMethod(m) => Error::Failed(format!("This 7z file uses a compression method Haul can't read ({m})")),
        E::Io(e, _) if super::is_full(&e) => job.write_error(e),
        E::Io(e, _) if has_pw => {
            let _ = e;
            Error::Password { wrong: true }
        }
        E::Io(e, _) => Error::Damaged(e.to_string()),
        e if has_pw => {
            let _ = e;
            Error::Password { wrong: true }
        }
        e => Error::Damaged(e.to_string()),
    }
}

fn mtime(f: &ArchiveEntry) -> Option<SystemTime> {
    f.has_last_modified_date.then(|| SystemTime::from(f.last_modified_date))
}

pub fn extract(parts: &[PathBuf], job: &Job) -> Result<(), Error> {
    let vols = Volumes::open(parts).map_err(|e| Error::Failed(format!("Couldn't open the archive: {e}")))?;
    let password = job.password.as_deref().map(Password::from).unwrap_or_else(Password::empty);
    let mut r = PosReader::new(vols.clone());
    let archive = Archive::read(&mut r, &password).map_err(|e| map_error(e, job))?;

    let total: u64 = archive.files.iter().filter(|f| f.has_stream && !f.is_directory && !f.is_anti_item).map(|f| f.size).sum();
    job.reserve(total)?;

    // Folders and empty files (they have no compressed data).
    for (i, f) in archive.files.iter().enumerate() {
        if archive.stream_map.file_block_index[i].is_some() || f.is_anti_item {
            continue;
        }
        let Some(rel) = clean(&f.name) else {
            continue;
        };
        if f.is_directory {
            job.dir(&rel)?;
        } else if !job.is_done(&rel, 0) {
            let file = job.create(&rel)?;
            job.finish(&rel, file, 0, mtime(f))?;
        }
    }

    // Blocks that still have work in them.
    let mut todo = Vec::new();
    for b in 0..archive.blocks.len() {
        let entries: Vec<&ArchiveEntry> = archive.files.iter().enumerate().filter(|(i, _)| archive.stream_map.file_block_index[*i] == Some(b)).map(|(_, f)| f).collect();
        let all_done = entries.iter().all(|f| f.is_directory || f.is_anti_item || clean(&f.name).is_none_or(|rel| job.is_done(&rel, f.size)));
        if all_done {
            job.progress(entries.iter().map(|f| f.size).sum());
        } else {
            todo.push(b);
        }
    }
    let threads = cores().min(todo.len()).max(1);
    let inner = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / threads).max(1) as u32;
    let next = AtomicUsize::new(0);
    let results: Vec<Result<(), Error>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                let (archive, password, todo, next, vols) = (&archive, &password, &todo, &next, vols.clone());
                s.spawn(move || -> Result<(), Error> {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&b) = todo.get(i) else { return Ok(()) };
                        if job.stopped() || job.halted() {
                            return Err(Error::Stopped);
                        }
                        let mut src = PosReader::new(vols.clone());
                        let r = BlockDecoder::new(inner, b, archive, password, &mut src).for_each_entries(&mut |f, rd| entry(job, f, rd));
                        if let Err(e) = r {
                            job.halt();
                            return Err(if job.stopped() { Error::Stopped } else { map_error(e, job) });
                        }
                    }
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(Error::Failed("Extracting crashed".into())))).collect()
    });
    first_error(results, job)
}

fn entry(job: &Job, f: &ArchiveEntry, rd: &mut dyn std::io::Read) -> Result<bool, sevenz_rust2::Error> {
    let fail = |e: Error| sevenz_rust2::Error::Io(job.stash(e), "haul".into());
    if f.is_anti_item {
        return Ok(true);
    }
    let rel = clean(&f.name);
    if f.is_directory {
        if let Some(rel) = rel {
            job.dir(&rel).map_err(fail)?;
        }
        return Ok(true);
    }
    match rel {
        Some(rel) if !job.is_done(&rel, f.size) => {
            job.write(&rel, rd, f.size, mtime(f)).map_err(|e| match e {
                Error::Damaged(_) if job.password.is_some() => fail(Error::Password { wrong: true }),
                e => fail(e),
            })?;
        }
        other => {
            if other.is_none() {
                job.skip();
            }
            job.drain(rd).map_err(fail)?;
        }
    }
    Ok(true)
}
