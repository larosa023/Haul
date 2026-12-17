//! Reading an archive that may be split over several files (x.7z.001, x.7z.002 …) as one, from
//! several threads at once: each reader keeps its own position and buffer.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;

pub struct Volumes {
    files: Vec<File>,
    starts: Vec<u64>,
    sizes: Vec<u64>,
    len: u64,
}

impl Volumes {
    pub fn open(paths: &[PathBuf]) -> io::Result<Arc<Self>> {
        let (mut files, mut starts, mut sizes) = (Vec::new(), Vec::new(), Vec::new());
        let mut len = 0u64;
        for p in paths {
            let f = File::open(p)?;
            let n = f.metadata()?.len();
            if n == 0 {
                continue;
            }
            files.push(f);
            starts.push(len);
            sizes.push(n);
            len += n;
        }
        Ok(Arc::new(Self { files, starts, sizes, len }))
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn read_at(&self, pos: u64, buf: &mut [u8]) -> io::Result<usize> {
        if pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let i = match self.starts.binary_search(&pos) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let off = pos - self.starts[i];
        let n = buf.len().min((self.sizes[i] - off).min(usize::MAX as u64) as usize);
        read_at(&self.files[i], off, &mut buf[..n])
    }
}

#[cfg(unix)]
fn read_at(f: &File, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(f, buf, off)
}

#[cfg(windows)]
fn read_at(f: &File, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(f, buf, off)
}

const BUF: usize = 256 * 1024;

/// A buffered reader over [`Volumes`]. Cloning gives an independent reader (for another thread).
#[derive(Clone)]
pub struct PosReader {
    vols: Arc<Volumes>,
    pos: u64,
    buf: Vec<u8>,
    buf_pos: u64,
    buf_len: usize,
}

impl PosReader {
    pub fn new(vols: Arc<Volumes>) -> Self {
        Self { vols, pos: 0, buf: Vec::new(), buf_pos: 0, buf_len: 0 }
    }
}

impl Read for PosReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let in_buf = self.pos >= self.buf_pos && self.pos < self.buf_pos + self.buf_len as u64;
        if !in_buf {
            if out.len() >= BUF {
                let n = self.vols.read_at(self.pos, out)?;
                self.pos += n as u64;
                return Ok(n);
            }
            self.buf.resize(BUF, 0);
            let n = self.vols.read_at(self.pos, &mut self.buf)?;
            self.buf_pos = self.pos;
            self.buf_len = n;
            if n == 0 {
                return Ok(0);
            }
        }
        let start = (self.pos - self.buf_pos) as usize;
        let n = out.len().min(self.buf_len - start);
        out[..n].copy_from_slice(&self.buf[start..start + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for PosReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.vols.len() as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if p < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}
