//! tar, plain or compressed with gzip, bzip2 or xz. Progress follows the compressed bytes read.
//! The compressed stream's own checksum is checked by reading it to the very end.

use super::reader::{PosReader, Volumes};
use super::{clean, Error, Job, Stream};
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Counts compressed bytes into the progress and stops when asked.
struct Counted<'a, R> {
    inner: R,
    job: &'a Job<'a>,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.job.stopped() {
            return Err(self.job.stash(Error::Stopped));
        }
        let n = self.inner.read(buf)?;
        self.job.progress(n as u64);
        Ok(n)
    }
}

pub fn extract(parts: &[PathBuf], stream: Stream, job: &Job) -> Result<(), Error> {
    let vols = Volumes::open(parts).map_err(|e| Error::Failed(format!("Couldn't open the archive: {e}")))?;
    let len = vols.len();
    job.set_total(len);
    // Unpacked size isn't known ahead for compressed tar; at least the tar itself must fit.
    job.reserve(if stream == Stream::None { len } else { len.saturating_mul(2) })?;
    let input = BufReader::with_capacity(1 << 20, Counted { inner: PosReader::new(vols), job });
    let dec: Box<dyn Read + '_> = match stream {
        Stream::None => Box::new(input),
        Stream::Gz => Box::new(flate2::read::MultiGzDecoder::new(input)),
        Stream::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(input)),
        Stream::Xz => Box::new(lzma_rust2::XzReader::new(input, true)),
    };
    let damaged = |e: io::Error| job.take_stash().unwrap_or_else(|| if super::is_full(&e) { job.write_error(e) } else { Error::Damaged(e.to_string()) });
    let mut ar = tar::Archive::new(dec);
    for entry in ar.entries().map_err(damaged)? {
        if job.stopped() {
            return Err(Error::Stopped);
        }
        let mut e = entry.map_err(damaged)?;
        let name = String::from_utf8_lossy(&e.path_bytes()).to_string();
        let kind = e.header().entry_type();
        let size = e.size();
        let mtime = e.header().mtime().ok().map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        let rel = clean(&name);
        if kind.is_dir() {
            if let Some(rel) = rel {
                job.dir(&rel)?;
            }
            continue;
        }
        if kind.is_symlink() || kind.is_hard_link() {
            job.skip();
            continue;
        }
        if !(kind.is_file() || kind.is_contiguous()) {
            // Device files, FIFOs, GNU sparse files and other things that aren't plain files.
            if !kind.is_pax_global_extensions() && !kind.is_pax_local_extensions() && !kind.is_gnu_longname() && !kind.is_gnu_longlink() {
                job.skip();
            }
            continue;
        }
        match rel {
            Some(rel) if !job.is_done(&rel, size) => match job.write(&rel, &mut e, size, mtime) {
                Err(Error::Damaged(m)) => return Err(job.take_stash().unwrap_or(Error::Damaged(m))),
                r => r?,
            },
            other => {
                if other.is_none() {
                    job.skip();
                }
                job.drain(&mut e)?;
            }
        }
    }
    // Read to the end so the compressed stream's checksum is checked too.
    let mut rest = ar.into_inner();
    io::copy(&mut rest, &mut io::sink()).map_err(damaged)?;
    Ok(())
}
