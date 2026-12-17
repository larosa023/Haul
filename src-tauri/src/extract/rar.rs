//! RAR (versions 1.5 to 7, solid, multi-part, passwords, encrypted names) through RARLAB's own
//! UnRAR source (built in by `unrar_sys`). UnRAR decodes and checks each file's checksum; Haul
//! writes the data itself, so names, Stop and progress work the same as for every other format.
//!
//! UnRAR's header declares its structs with 1-byte packing, which `unrar_sys`'s own Rust structs
//! don't, so the two structs used here are declared again with the right layout.

use super::{clean, filetime, Error, Job};
use std::ffi::c_int;
use std::fs::File;
use std::io::Write;
use std::os::raw::{c_char, c_uint};
use std::path::{Path, PathBuf};
use unrar_sys as ffi;
use unrar_sys::{LPARAM, WCHAR};

#[repr(C, packed)]
struct OpenData {
    arc_name: *const c_char,
    arc_name_w: *const WCHAR,
    open_mode: c_uint,
    open_result: c_uint,
    cmt_buf: *mut c_char,
    cmt_buf_size: c_uint,
    cmt_size: c_uint,
    cmt_state: c_uint,
    flags: c_uint,
    callback: Option<ffi::Callback>,
    user_data: LPARAM,
    op_flags: c_uint,
    cmt_buf_w: *mut WCHAR,
    reserved: [c_uint; 25],
}

#[repr(C, packed)]
struct Header {
    arc_name: [c_char; 1024],
    arc_name_w: [WCHAR; 1024],
    file_name: [c_char; 1024],
    file_name_w: [WCHAR; 1024],
    flags: c_uint,
    pack_size: c_uint,
    pack_size_high: c_uint,
    unp_size: c_uint,
    unp_size_high: c_uint,
    host_os: c_uint,
    file_crc: c_uint,
    file_time: c_uint,
    unp_ver: c_uint,
    method: c_uint,
    file_attr: c_uint,
    cmt_buf: *mut c_char,
    cmt_buf_size: c_uint,
    cmt_size: c_uint,
    cmt_state: c_uint,
    dict_size: c_uint,
    hash_type: c_uint,
    hash: [c_char; 32],
    redir_type: c_uint,
    redir_name: *mut WCHAR,
    redir_name_size: c_uint,
    dir_target: c_uint,
    mtime_low: c_uint,
    mtime_high: c_uint,
    ctime_low: c_uint,
    ctime_high: c_uint,
    atime_low: c_uint,
    atime_high: c_uint,
    arc_name_ex: *mut WCHAR,
    arc_name_ex_size: c_uint,
    file_name_ex: *mut WCHAR,
    file_name_ex_size: c_uint,
    reserved: [c_uint; 982],
}

const UCM_LARGEDICT: c_uint = 5;
const ERAR_LARGE_DICT: c_int = 25;
const NAME_LEN: usize = 32 * 1024;

fn wide(p: &Path) -> Vec<WCHAR> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }
    #[cfg(not(windows))]
    {
        p.to_string_lossy().chars().map(|c| c as WCHAR).chain(Some(0)).collect()
    }
}

fn from_wide(w: &[WCHAR]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    #[cfg(windows)]
    {
        String::from_utf16_lossy(&w[..end])
    }
    #[cfg(not(windows))]
    {
        w[..end].iter().map(|&c| char::from_u32(c as u32).unwrap_or('\u{fffd}')).collect()
    }
}

/// State shared with UnRAR's callback while one archive is open.
struct Ctx<'a> {
    job: &'a Job<'a>,
    password: Option<String>,
    asked_password: bool,
    missing: Option<String>,
    out: Option<File>,
    written: u64,
    error: Option<Error>,
}

impl Ctx<'_> {
    fn on(&mut self, msg: c_uint, p1: LPARAM, p2: LPARAM) -> c_int {
        match msg {
            ffi::UCM_PROCESSDATA => {
                if self.job.stopped() {
                    self.error.get_or_insert(Error::Stopped);
                    return -1;
                }
                let data = unsafe { std::slice::from_raw_parts(p1 as *const u8, p2 as usize) };
                if let Some(f) = &mut self.out {
                    if let Err(e) = f.write_all(data) {
                        self.error = Some(self.job.write_error(e));
                        return -1;
                    }
                }
                self.written += data.len() as u64;
                self.job.progress(data.len() as u64);
                1
            }
            ffi::UCM_CHANGEVOLUMEW | ffi::UCM_CHANGEVOLUME => {
                if p2 == ffi::RAR_VOL_ASK {
                    if self.missing.is_none() {
                        let name = if msg == ffi::UCM_CHANGEVOLUMEW {
                            let w = unsafe { std::slice::from_raw_parts(p1 as *const WCHAR, 4096) };
                            from_wide(w)
                        } else {
                            unsafe { std::ffi::CStr::from_ptr(p1 as *const c_char) }.to_string_lossy().to_string()
                        };
                        self.missing = Some(Path::new(&name).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(name));
                    }
                    -1
                } else {
                    1
                }
            }
            ffi::UCM_NEEDPASSWORDW => {
                self.asked_password = true;
                let Some(pw) = &self.password else { return -1 };
                let cap = p2 as usize;
                let w: Vec<WCHAR> = wide(Path::new(pw));
                if w.len() > cap {
                    return -1;
                }
                unsafe { std::ptr::copy_nonoverlapping(w.as_ptr(), p1 as *mut WCHAR, w.len()) };
                1
            }
            ffi::UCM_NEEDPASSWORD => {
                self.asked_password = true;
                let Some(pw) = &self.password else { return -1 };
                let b = pw.as_bytes();
                if b.len() + 1 > p2 as usize {
                    return -1;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), p1 as *mut u8, b.len());
                    *(p1 as *mut u8).add(b.len()) = 0;
                }
                1
            }
            // Archives made by RAR 7 with a dictionary over 4 GB: allow them (it's what the user
            // asked to extract; memory permitting).
            UCM_LARGEDICT => 1,
            _ => 0,
        }
    }
}

extern "C" fn callback(msg: c_uint, user: LPARAM, p1: LPARAM, p2: LPARAM) -> c_int {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ctx = unsafe { &mut *(user as *mut Ctx) };
        ctx.on(msg, p1, p2)
    }));
    r.unwrap_or(-1)
}

struct Handle(*const ffi::Handle);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { ffi::RARCloseArchive(self.0) };
    }
}

fn open(first: &Path, mode: c_uint, ctx: *mut Ctx) -> Result<(Handle, c_uint), c_int> {
    let name = wide(first);
    let mut d: OpenData = unsafe { std::mem::zeroed() };
    d.arc_name_w = name.as_ptr();
    d.open_mode = mode;
    d.callback = Some(callback);
    d.user_data = ctx as LPARAM;
    let h = unsafe { ffi::RAROpenArchiveEx(&mut d as *mut OpenData as *const ffi::OpenArchiveDataEx) };
    let result = d.open_result as c_int;
    if h.is_null() || result != ffi::ERAR_SUCCESS {
        if !h.is_null() {
            drop(Handle(h));
        }
        return Err(if result == 0 { ffi::ERAR_EOPEN } else { result });
    }
    Ok((Handle(h), d.flags))
}

/// Turns an UnRAR result code into an error, given what the callback saw.
fn error(code: c_int, ctx: &mut Ctx, encrypted: bool) -> Error {
    if let Some(e) = ctx.error.take() {
        return e;
    }
    if ctx.job.stopped() {
        return Error::Stopped;
    }
    if let Some(m) = ctx.missing.take() {
        return Error::Waiting(format!("The next part ({m}) is missing"));
    }
    match code {
        ffi::ERAR_MISSING_PASSWORD => Error::Password { wrong: false },
        ffi::ERAR_BAD_PASSWORD => Error::Password { wrong: true },
        ffi::ERAR_BAD_DATA if encrypted && ctx.password.is_some() => Error::Password { wrong: true },
        ffi::ERAR_BAD_DATA => Error::Damaged("a file inside doesn't match its checksum".into()),
        ffi::ERAR_BAD_ARCHIVE => Error::Damaged("not a complete RAR file".into()),
        ffi::ERAR_UNKNOWN_FORMAT => Error::Failed("This RAR file uses a format Haul can't read".into()),
        ffi::ERAR_EOPEN => Error::Waiting("A part of this archive is missing".into()),
        ffi::ERAR_EREAD => Error::Failed("Couldn't read the archive".into()),
        ffi::ERAR_NO_MEMORY => Error::Failed("Not enough memory to extract this archive".into()),
        ERAR_LARGE_DICT => Error::Failed("This archive needs more memory than Windows allows".into()),
        ffi::ERAR_UNKNOWN if ctx.asked_password && ctx.password.is_none() => Error::Password { wrong: false },
        c => Error::Failed(format!("Couldn't extract (UnRAR error {c})")),
    }
}

struct Item {
    name: String,
    size: u64,
    dir: bool,
    link: bool,
    encrypted: bool,
    mtime: Option<std::time::SystemTime>,
}

fn read_header(h: &Handle, hd: &mut Header, name_buf: &mut [WCHAR]) -> Result<Option<Item>, c_int> {
    hd.file_name_ex = name_buf.as_mut_ptr();
    hd.file_name_ex_size = name_buf.len() as c_uint;
    let code = unsafe { ffi::RARReadHeaderEx(h.0, hd as *mut Header as *const ffi::HeaderDataEx) };
    if code == ffi::ERAR_END_ARCHIVE {
        return Ok(None);
    }
    if code != ffi::ERAR_SUCCESS {
        return Err(code);
    }
    let flags = hd.flags;
    let name = {
        let n = from_wide(name_buf);
        if n.is_empty() {
            let w = hd.file_name_w;
            from_wide(&w)
        } else {
            n
        }
    };
    let size = ((hd.unp_size_high as u64) << 32) | hd.unp_size as u64;
    let mtime = filetime(((hd.mtime_high as u64) << 32) | hd.mtime_low as u64);
    Ok(Some(Item { name, size, dir: flags & ffi::RHDF_DIRECTORY != 0, link: hd.redir_type != 0, encrypted: flags & ffi::RHDF_ENCRYPTED != 0, mtime }))
}

pub fn extract(parts: &[PathBuf], job: &Job) -> Result<(), Error> {
    let first = &parts[0];
    // UnRAR's callback reaches this through a raw pointer, so Rust code here does too.
    let mut boxed = Box::new(Ctx { job, password: job.password.clone(), asked_password: false, missing: None, out: None, written: 0, error: None });
    let p: *mut Ctx = &mut *boxed;
    macro_rules! ctx {
        () => {
            unsafe { &mut *p }
        };
    }
    let mut hd: Box<Header> = Box::new(unsafe { std::mem::zeroed() });
    let mut name_buf = vec![0 as WCHAR; NAME_LEN];

    // First pass: list what's inside (sizes for progress and the space check; also finds a
    // missing part or a needed password before anything is written).
    let mut total = 0u64;
    let mut any_encrypted = false;
    {
        let (h, flags) = open(first, ffi::RAR_OM_LIST, p).map_err(|c| error(c, ctx!(), true))?;
        any_encrypted |= flags & ffi::ROADF_ENCHEADERS != 0;
        loop {
            match read_header(&h, &mut hd, &mut name_buf) {
                Ok(None) => break,
                Ok(Some(it)) => {
                    any_encrypted |= it.encrypted;
                    if !it.dir && !it.link {
                        total += it.size;
                    }
                    let c = unsafe { ffi::RARProcessFileW(h.0, ffi::RAR_SKIP, std::ptr::null(), std::ptr::null()) };
                    if c != ffi::ERAR_SUCCESS {
                        return Err(error(c, ctx!(), any_encrypted));
                    }
                }
                Err(c) => return Err(error(c, ctx!(), any_encrypted)),
            }
        }
    }
    job.reserve(total)?;
    if any_encrypted && ctx!().password.is_none() {
        return Err(Error::Password { wrong: false });
    }

    // Second pass: decode every file (UnRAR checks its checksum) and write it.
    let (h, flags) = open(first, ffi::RAR_OM_EXTRACT, p).map_err(|c| error(c, ctx!(), any_encrypted))?;
    let solid = flags & ffi::ROADF_SOLID != 0;
    loop {
        if job.stopped() {
            return Err(Error::Stopped);
        }
        let it = match read_header(&h, &mut hd, &mut name_buf) {
            Ok(None) => break,
            Ok(Some(it)) => it,
            Err(c) => return Err(error(c, ctx!(), any_encrypted)),
        };
        let rel = clean(&it.name);
        let mut op = ffi::RAR_SKIP;
        let mut target: Option<PathBuf> = None;
        if it.link {
            job.skip();
        } else if it.dir {
            if let Some(rel) = &rel {
                job.dir(rel)?;
            }
        } else {
            match &rel {
                Some(rel) if !job.is_done(rel, it.size) => {
                    ctx!().out = Some(job.create(rel)?);
                    target = Some(rel.clone());
                    op = ffi::RAR_TEST;
                }
                other => {
                    if other.is_none() {
                        job.skip();
                    }
                    // Solid archives can't jump ahead: decode through it without writing.
                    if solid {
                        op = ffi::RAR_TEST;
                    } else {
                        job.progress(it.size);
                    }
                }
            }
        }
        ctx!().written = 0;
        let code = unsafe { ffi::RARProcessFileW(h.0, op, std::ptr::null(), std::ptr::null()) };
        let out = ctx!().out.take();
        if code != ffi::ERAR_SUCCESS {
            drop(out);
            return Err(error(code, ctx!(), it.encrypted || any_encrypted));
        }
        if let (Some(rel), Some(f)) = (target, out) {
            if ctx!().written != it.size {
                return Err(Error::Damaged(format!("{} ends early", it.name)));
            }
            job.finish(&rel, f, it.size, it.mtime)?;
        }
    }
    drop(h);
    drop(boxed);
    Ok(())
}
