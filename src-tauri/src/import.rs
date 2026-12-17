//! Brings downloads over from qBittorrent and Internet Download Manager.
//!
//! Only reads the other app's files (qBittorrent's `BT_backup` folder, IDM's download list in
//! the registry or an export file); it never changes or deletes them.
//!
//! qBittorrent keeps each torrent as `<hash>.torrent` (just the `info` part: it strips the
//! trackers) plus `<hash>.fastresume` (libtorrent resume data with qBittorrent's own `qBt-*`
//! keys). Torrents come over pointing at the data already on disk; the engine checks the
//! pieces when it adds them, so nothing that's there is downloaded again.

use parking_lot::Mutex;
use serde::Serialize;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::bencode::{self, Node};
use crate::model::{self, Item, Kind, Status};
use crate::{engine, http, paths, settings, sorter, torrent};

/// What the import window shows.
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Scan {
    /// "qbittorrent" or "idm".
    pub app: String,
    /// The folder or file that was read.
    pub location: String,
    pub entries: Vec<Entry>,
    /// About the import as a whole.
    pub notes: Vec<String>,
    /// The other app is open (qBittorrent: both writing the same files would damage them).
    pub app_running: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub key: String,
    /// "torrent", "magnet" or "http".
    pub kind: String,
    pub name: String,
    /// Bytes picked to download (0 = not known yet).
    pub size: u64,
    /// Bytes the other app already had.
    pub done: u64,
    pub folder: String,
    pub category: String,
    /// The other app had it stopped / paused.
    pub paused: bool,
    pub finished: bool,
    pub files: usize,
    pub url: String,
    /// Something to know about this one.
    pub note: String,
    /// "ready", "exists" (already in Haul) or "unsupported".
    pub status: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub added: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
    /// Unfinished qBittorrent files renamed from "name.!qB" to "name".
    pub renamed: usize,
}

#[derive(Clone, Debug)]
enum Plan {
    Torrent(QbTorrent),
    Http(HttpPlan),
}

/// The last scan, so Import adds exactly what the window showed.
static LAST: Mutex<Option<(String, HashMap<String, Plan>)>> = Mutex::new(None);

// ================================================================== qBittorrent

/// One torrent read from qBittorrent's BT_backup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QbTorrent {
    pub hash: String,
    pub name: String,
    /// Rebuilt .torrent (with its trackers put back); None when qBittorrent never got the
    /// metadata (then `magnet` is set).
    pub torrent: Option<Vec<u8>>,
    pub magnet: String,
    /// Haul's save folder: where the torrent's files sit, laid out the way Haul expects.
    pub dir: PathBuf,
    /// File paths as Haul lists them, with sizes.
    pub files: Vec<(String, u64)>,
    /// Haul priorities: 0 skip, 1 low, 2 normal, 3 high.
    pub prio: Vec<u8>,
    pub stopped: bool,
    pub finished: bool,
    /// Bytes of the picked files qBittorrent had.
    pub have: u64,
    /// Bytes of the picked files.
    pub wanted: u64,
    pub sequential: bool,
    pub limit_down_kb: u32,
    pub limit_up_kb: u32,
    /// Haul's meaning: -1 = global limit, 0 = none.
    pub ratio_limit: f64,
    /// Minutes; -1 = global limit, 0 = none.
    pub seed_time_limit: i64,
    pub uploaded: u64,
    pub seeding_secs: u64,
    pub added: i64,
    pub finished_at: i64,
    pub category: String,
    /// Files that qBittorrent keeps somewhere Haul can't point to (renamed, or moved on their
    /// own); Haul downloads these again.
    pub moved: usize,
    /// Unfinished files qBittorrent named "x.!qB": (where it is, where Haul wants it).
    pub partial: Vec<(PathBuf, PathBuf)>,
    pub notes: Vec<String>,
}

/// Where qBittorrent keeps its torrents (normal install), if it's there.
fn default_qbittorrent_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        v.push(PathBuf::from(l).join("qBittorrent").join("BT_backup"));
    }
    if let Some(h) = std::env::var_os("HOME") {
        v.push(PathBuf::from(&h).join(".local/share/qBittorrent/BT_backup"));
        v.push(PathBuf::from(&h).join(".local/share/data/qBittorrent/BT_backup"));
    }
    v
}

fn has_fastresume(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("fastresume"))))
        .unwrap_or(false)
}

/// Finds the BT_backup folder: the one given (or a qBittorrent / portable folder holding it),
/// or the usual place.
pub fn find_qbittorrent(custom: Option<&Path>) -> Result<PathBuf, String> {
    let candidates: Vec<PathBuf> = match custom {
        Some(c) => ["", "BT_backup", "data/BT_backup", "qBittorrent/BT_backup", "qBittorrent/data/BT_backup", "profile/qBittorrent/data/BT_backup"]
            .iter()
            .map(|s| if s.is_empty() { c.to_path_buf() } else { c.join(s) })
            .collect(),
        None => default_qbittorrent_dirs(),
    };
    if let Some(found) = candidates.iter().find(|d| has_fastresume(d)) {
        return Ok(found.clone());
    }
    // Newer qBittorrent can keep the list in a database instead.
    let db = candidates.iter().filter_map(|d| d.parent()).any(|p| p.join("torrents.db").exists());
    if db {
        return Err("qBittorrent keeps its torrents in a database here, which Haul can't read. In qBittorrent, set Tools › Options › Advanced › \"Resume data storage type\" to \"Fastresume files\", restart qBittorrent, then try again.".into());
    }
    Err(match custom {
        Some(c) => format!("No qBittorrent torrents in {}. Pick qBittorrent's BT_backup folder (for a portable copy, its profile folder).", c.display()),
        None => "Couldn't find qBittorrent's torrents. If it's a portable copy, choose its folder.".into(),
    })
}

/// qBittorrent's queue order (hashes, first in line first).
fn read_queue(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("queue"))
        .map(|s| s.lines().map(|l| l.trim().to_ascii_lowercase()).filter(|l| l.len() == 40).collect())
        .unwrap_or_default()
}

fn split_path(s: &str) -> Vec<String> {
    s.split(['/', '\\']).filter(|c| !c.is_empty() && *c != ".").map(String::from).collect()
}

fn is_absolute_any(s: &str) -> bool {
    let b = s.as_bytes();
    Path::new(s).is_absolute() || s.starts_with("\\\\") || s.starts_with('/') || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
}

/// An absolute path from components split off one (keeps "C:" and a leading "/").
fn absolute_from(original: &str, comps: &[String]) -> PathBuf {
    let sep = std::path::MAIN_SEPARATOR_STR;
    let unc = original.starts_with("\\\\");
    let root = if unc { "\\\\" } else if original.starts_with('/') { "/" } else { "" };
    let mut s = format!("{root}{}", comps.join(sep));
    if s.len() == 2 && s.ends_with(':') {
        s.push_str(sep);
    }
    PathBuf::from(s)
}

struct TFile {
    path: Vec<String>,
    len: u64,
}

/// A torrent's files (the way the engine lists them: with padding files, without the
/// torrent's name for multi-file torrents).
fn info_files(info: &Node) -> Result<(String, Vec<TFile>, bool), String> {
    let name = info.get_str("name").unwrap_or_default();
    if let Some(files) = info.get("files") {
        let mut out = Vec::new();
        for f in files.list() {
            let len = f.get_int("length").ok_or("a file has no length")?.max(0) as u64;
            let path: Vec<String> = f.get("path").map(|p| p.list().iter().filter_map(|c| c.str()).collect()).unwrap_or_default();
            out.push(TFile { path, len });
        }
        Ok((name, out, true))
    } else if let Some(len) = info.get_int("length") {
        Ok((name.clone(), vec![TFile { path: vec![name], len: len.max(0) as u64 }], false))
    } else {
        Err("no files listed".into())
    }
}

fn haul_priority(lt: i64) -> u8 {
    // qBittorrent: 0 = don't download, 1 = normal, 6 = high, 7 = maximum.
    match lt {
        i64::MIN..=0 => 0,
        1..=5 => 2,
        _ => 3,
    }
}

/// Where each file is (relative to the save path, or absolute), and Haul's folder for them.
pub struct Layout {
    pub dir: PathBuf,
    pub moved: usize,
    pub partial: Vec<(PathBuf, PathBuf)>,
}

/// Works out the folder to hand the engine so its file paths land on qBittorrent's files.
/// `mapped` is libtorrent's list of renamed files (qBittorrent uses it for "Don't create
/// subfolder", "Create subfolder" and the ".!qB" ending).
pub fn resolve_layout(save_path: &str, name: &str, files: &[(Vec<String>, u64)], multi: bool, mapped: &[String]) -> Layout {
    let mut by_dir: HashMap<PathBuf, u64> = HashMap::new();
    let mut per_file: Vec<(PathBuf, Option<PathBuf>)> = Vec::new(); // (dir candidate, actual path if .!qB)
    for (i, (path, len)) in files.iter().enumerate() {
        let haul_rel: Vec<String> = if multi { path.clone() } else { vec![name.to_string()] };
        let m = mapped.get(i).map(|s| s.as_str()).unwrap_or("");
        let (abs, mut actual): (bool, Vec<String>) = if m.is_empty() {
            (false, if multi { std::iter::once(name.to_string()).chain(path.iter().cloned()).collect() } else { vec![name.to_string()] })
        } else {
            (is_absolute_any(m), split_path(m))
        };
        let mut partial = false;
        if let Some(last) = actual.last_mut() {
            if let Some(stripped) = last.strip_suffix(".!qB") {
                *last = stripped.to_string();
                partial = true;
            }
        }
        let fits = actual.len() >= haul_rel.len() && actual[actual.len() - haul_rel.len()..] == haul_rel[..];
        let dir = if fits {
            let prefix = &actual[..actual.len() - haul_rel.len()];
            if abs { absolute_from(m, prefix) } else { prefix.iter().fold(PathBuf::from(save_path), |p, c| p.join(c)) }
        } else {
            // Renamed to something else: no folder makes the engine's path match it.
            PathBuf::new()
        };
        let actual_path = if partial {
            let mut full_comps = actual.clone();
            if let Some(l) = full_comps.last_mut() {
                l.push_str(".!qB");
            }
            Some(if abs { absolute_from(m, &full_comps) } else { full_comps.iter().fold(PathBuf::from(save_path), |p, c| p.join(c)) })
        } else {
            None
        };
        if fits {
            *by_dir.entry(dir.clone()).or_default() += len.max(&1);
        }
        per_file.push((dir, actual_path));
    }
    let default_dir = if multi { PathBuf::from(save_path).join(name) } else { PathBuf::from(save_path) };
    let dir = by_dir.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(d, _)| d).unwrap_or(default_dir);
    let mut moved = 0;
    let mut partial = Vec::new();
    for (i, (d, actual)) in per_file.into_iter().enumerate() {
        if d != dir {
            moved += 1;
            continue;
        }
        if let Some(from) = actual {
            let rel: Vec<String> = if multi { files[i].0.clone() } else { vec![name.to_string()] };
            let to = rel.iter().fold(dir.clone(), |p, c| p.join(c));
            partial.push((from, to));
        }
    }
    Layout { dir, moved, partial }
}

fn sha1_hex(b: &[u8]) -> String {
    hex::encode(Sha1::digest(b))
}

/// A .torrent with its trackers put back (qBittorrent saves only the `info` part).
fn rebuild_torrent(info_raw: &[u8], trackers: &[Vec<String>], web_seeds: &[String], extra: &Node) -> Vec<u8> {
    let mut out = Vec::with_capacity(info_raw.len() + 512);
    out.push(b'd');
    let tiers: Vec<&Vec<String>> = trackers.iter().filter(|t| !t.is_empty()).collect();
    if let Some(first) = tiers.first().and_then(|t| t.first()) {
        bencode::put_bytes(&mut out, b"announce");
        bencode::put_bytes(&mut out, first.as_bytes());
        bencode::put_bytes(&mut out, b"announce-list");
        out.push(b'l');
        for t in &tiers {
            out.push(b'l');
            for u in t.iter() {
                bencode::put_bytes(&mut out, u.as_bytes());
            }
            out.push(b'e');
        }
        out.push(b'e');
    }
    if let Some(c) = extra.get("comment").and_then(|n| n.bytes()) {
        bencode::put_bytes(&mut out, b"comment");
        bencode::put_bytes(&mut out, c);
    }
    if let Some(c) = extra.get("created by").and_then(|n| n.bytes()) {
        bencode::put_bytes(&mut out, b"created by");
        bencode::put_bytes(&mut out, c);
    }
    if let Some(d) = extra.get_int("creation date") {
        bencode::put_bytes(&mut out, b"creation date");
        bencode::put_int(&mut out, d);
    }
    bencode::put_bytes(&mut out, b"info");
    out.extend_from_slice(info_raw);
    if !web_seeds.is_empty() {
        bencode::put_bytes(&mut out, b"url-list");
        out.push(b'l');
        for u in web_seeds {
            bencode::put_bytes(&mut out, u.as_bytes());
        }
        out.push(b'e');
    }
    out.push(b'e');
    out
}

fn magnet_for(hash: &str, name: &str, trackers: &[Vec<String>]) -> String {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    let mut m = format!("magnet:?xt=urn:btih:{hash}");
    if !name.is_empty() {
        m.push_str(&format!("&dn={}", utf8_percent_encode(name, NON_ALPHANUMERIC)));
    }
    for t in trackers.iter().flatten() {
        m.push_str(&format!("&tr={}", utf8_percent_encode(t, NON_ALPHANUMERIC)));
    }
    m
}

/// The profile folder relative save paths are measured from in a portable qBittorrent
/// (BT_backup sits in `<profile>/qBittorrent/data/BT_backup`, paths are relative to
/// `<profile>/qBittorrent`).
fn portable_base(bt_backup: &Path) -> PathBuf {
    bt_backup.parent().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_else(|| bt_backup.to_path_buf())
}

fn resolve_save_path(s: &str, bt_backup: &Path) -> String {
    if s.is_empty() || is_absolute_any(s) {
        s.to_string()
    } else {
        split_path(s).iter().fold(portable_base(bt_backup), |p, c| p.join(c)).to_string_lossy().to_string()
    }
}

/// Reads one torrent from qBittorrent's files. `id` is the file name (its info hash).
pub fn parse_qbittorrent(id: &str, fastresume: &[u8], torrent_file: Option<&[u8]>, bt_backup: &Path) -> Result<QbTorrent, String> {
    let r = bencode::decode(fastresume).map_err(|e| format!("its resume data is damaged ({e})"))?;
    let meta = match torrent_file {
        Some(b) if !b.is_empty() => Some(bencode::decode(b).map_err(|e| format!("its .torrent is damaged ({e})"))?),
        _ => None,
    };
    let mut t = QbTorrent::default();

    // Trackers: qBittorrent keeps them in the resume data.
    let mut trackers: Vec<Vec<String>> = r.get("trackers").map(|tl| tl.list().iter().map(|tier| tier.list().iter().filter_map(|u| u.str()).collect()).collect()).unwrap_or_default();
    if let Some(m) = &meta {
        let mut seen: HashSet<String> = trackers.iter().flatten().cloned().collect();
        let mut add = |u: String| {
            if !u.is_empty() && seen.insert(u.clone()) {
                trackers.push(vec![u]);
            }
        };
        for tier in m.get("announce-list").map(|n| n.list()).unwrap_or(&[]) {
            for u in tier.list() {
                add(u.str().unwrap_or_default());
            }
        }
        add(m.get_str("announce").unwrap_or_default());
    }
    trackers.retain(|t| !t.is_empty());
    let web_seeds: Vec<String> = r.get("url-list").map(|l| l.list().iter().filter_map(|u| u.str()).collect()).unwrap_or_default();

    let info = meta.as_ref().and_then(|m| m.get("info")).or_else(|| r.get("info"));
    let save = r.get_str("save_path").filter(|s| !s.is_empty()).or_else(|| r.get_str("qBt-savePath").filter(|s| !s.is_empty())).ok_or("qBittorrent saved no folder for it")?;
    let save = resolve_save_path(&save, bt_backup);
    let custom_name = r.get_str("qBt-name").filter(|s| !s.trim().is_empty());

    let prios: Vec<i64> = r.get("file_priority").map(|l| l.list().iter().map(|p| p.int().unwrap_or(4)).collect()).unwrap_or_default();
    let pieces: Option<&[u8]> = r.get("pieces").and_then(|p| p.bytes());

    match info {
        Some(info) => {
            if info.get("pieces").is_none() {
                return Err("it's a BitTorrent v2-only torrent, which Haul's engine can't open".into());
            }
            let hash = sha1_hex(info.raw);
            let (name, files, multi) = info_files(info).map_err(|e| format!("its .torrent is damaged ({e})"))?;
            let piece_len = info.get_int("piece length").unwrap_or(0).max(0) as u64;
            let extra = meta.clone().unwrap_or_else(|| bencode::decode(b"de").unwrap());
            t.torrent = Some(rebuild_torrent(info.raw, &trackers, &web_seeds, &extra));
            t.hash = hash;
            t.name = custom_name.unwrap_or(name.clone());
            let mapped: Vec<String> = r.get("mapped_files").map(|l| l.list().iter().map(|m| m.str().unwrap_or_default()).collect()).unwrap_or_default();
            let fl: Vec<(Vec<String>, u64)> = files.iter().map(|f| (f.path.clone(), f.len)).collect();
            let layout = resolve_layout(&save, &name, &fl, multi, &mapped);
            t.dir = layout.dir;
            t.moved = layout.moved;
            t.partial = layout.partial;
            t.files = files.iter().map(|f| (if multi { f.path.join("/") } else { name.clone() }, f.len)).collect();
            t.prio = (0..files.len()).map(|i| haul_priority(prios.get(i).copied().unwrap_or(4))).collect();
            // What's on disk, from libtorrent's piece record (byte per piece, bit 1 = have).
            let mut offset = 0u64;
            for (i, f) in files.iter().enumerate() {
                let picked = t.prio[i] > 0;
                if picked {
                    t.wanted += f.len;
                }
                if picked && f.len > 0 && piece_len > 0 {
                    if let Some(p) = pieces {
                        let first = offset / piece_len;
                        let last = (offset + f.len - 1) / piece_len;
                        let mut have = 0u64;
                        for pi in first..=last {
                            if p.get(pi as usize).is_some_and(|b| b & 1 == 1) {
                                let ps = pi * piece_len;
                                let pe = ps + piece_len;
                                have += pe.min(offset + f.len) - ps.max(offset);
                            }
                        }
                        t.have += have;
                    }
                }
                offset += f.len;
            }
            if t.moved > 0 {
                t.notes.push(format!("{} file{} qBittorrent keeps under another name or folder will download again", t.moved, if t.moved == 1 { "" } else { "s" }));
            }
        }
        None => {
            // Still waiting for its metadata in qBittorrent: comes over as a magnet link.
            let ih = r.get("info-hash").and_then(|n| n.bytes()).filter(|b| b.len() == 20).map(hex::encode);
            let hash = ih.unwrap_or_else(|| id.to_ascii_lowercase());
            if hash.len() != 40 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err("it has no file list and no info hash".into());
            }
            let name = custom_name.or_else(|| r.get_str("name")).unwrap_or_default();
            t.magnet = magnet_for(&hash, &name, &trackers);
            t.name = if name.is_empty() { hash.clone() } else { name };
            t.hash = hash;
            t.dir = PathBuf::from(&save);
            t.notes.push("qBittorrent never got its file list; Haul fetches it again".into());
        }
    }

    let flag = |k: &str| r.get_int(k).map(|v| v != 0);
    t.stopped = match (flag("paused"), flag("auto_managed")) {
        (Some(p), Some(a)) => p && !a,
        (Some(p), None) => p,
        _ => flag("qBt-paused").unwrap_or(false),
    } || flag("qBt-stopped").unwrap_or(false);
    t.finished = flag("qBt-seedStatus").unwrap_or(false) || (t.wanted > 0 && t.have >= t.wanted);
    if t.finished && t.torrent.is_some() {
        t.have = t.wanted;
    }
    t.sequential = flag("sequential_download").unwrap_or(false);
    let kb = |k: &str| r.get_int(k).filter(|v| *v > 0).map(|v| ((v + 1023) / 1024).min(u32::MAX as i64) as u32).unwrap_or(0);
    t.limit_down_kb = kb("download_rate_limit");
    t.limit_up_kb = kb("upload_rate_limit");
    // qBittorrent: -2 = use the global limit, -1 = no limit.
    let ratio = match r.get("qBt-ratioLimit") {
        Some(n) => match n.int() {
            Some(i) => i as f64 / 1000.0,
            None => n.str().and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(-2.0),
        },
        None => -2.0,
    };
    t.ratio_limit = if ratio <= -1.5 { -1.0 } else if ratio < 0.0 { 0.0 } else { ratio };
    let mins = r.get_int("qBt-seedingTimeLimit").unwrap_or(-2);
    t.seed_time_limit = match mins {
        i64::MIN..=-2 => -1,
        -1 => 0,
        m => m,
    };
    t.uploaded = r.get_int("total_uploaded").unwrap_or(0).max(0) as u64;
    t.seeding_secs = r.get_int("seeding_time").unwrap_or(0).max(0) as u64;
    t.added = r.get_int("added_time").unwrap_or(0).max(0);
    t.finished_at = r.get_int("completed_time").unwrap_or(0).max(0);
    if t.finished && t.finished_at == 0 {
        t.finished_at = chrono::Utc::now().timestamp();
    }
    t.category = r.get_str("qBt-category").unwrap_or_default();
    Ok(t)
}

/// Haul's category for a qBittorrent one: the same name if Haul has it, else Haul's own rules.
fn haul_category(qb: &str, files: &[(String, u64)], name: &str) -> String {
    let s = settings::get();
    let wanted = qb.trim();
    if !wanted.is_empty() {
        let last = wanted.rsplit('/').next().unwrap_or(wanted);
        if let Some(k) = s.folders.keys().find(|k| k.eq_ignore_ascii_case(wanted) || k.eq_ignore_ascii_case(last)) {
            return k.clone();
        }
    }
    let (main, size) = sorter::main_file(files.iter().map(|(p, sz)| (p.as_str(), *sz))).unwrap_or((name, 0));
    sorter::categorize(&s.rules, main, size, "")
}

fn scan_qbittorrent(custom: Option<&Path>) -> Result<(Scan, HashMap<String, Plan>), String> {
    let dir = find_qbittorrent(custom)?;
    let queue = read_queue(&dir);
    let mut found: Vec<(String, Result<QbTorrent, String>)> = Vec::new();
    let mut entries = std::fs::read_dir(&dir).map_err(|e| format!("Couldn't read {}: {e}", dir.display()))?.flatten().map(|e| e.path()).collect::<Vec<_>>();
    entries.sort();
    for p in entries {
        if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("fastresume")) {
            continue;
        }
        let id = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let res = std::fs::read(&p).map_err(|e| format!("couldn't read it ({e})")).and_then(|fr| {
            let tf = std::fs::read(p.with_extension("torrent")).ok();
            parse_qbittorrent(&id, &fr, tf.as_deref(), &dir)
        });
        found.push((id, res));
    }
    // qBittorrent's queue order first, then oldest first.
    let pos = |id: &str| queue.iter().position(|q| q.eq_ignore_ascii_case(id)).unwrap_or(usize::MAX);
    found.sort_by_key(|(id, r)| (pos(id), r.as_ref().map(|t| t.added).unwrap_or(0)));

    let mut scan = Scan { app: "qbittorrent".into(), location: dir.to_string_lossy().to_string(), app_running: app_running("qbittorrent.exe"), ..Default::default() };
    let mut plans = HashMap::new();
    let mut seen = HashSet::new();
    for (id, res) in found {
        match res {
            Ok(mut t) => {
                if !seen.insert(t.hash.clone()) {
                    continue;
                }
                t.category = haul_category(&t.category, &t.files, &t.name);
                let exists = model::with(|st| st.by_hash(&t.hash).is_some());
                let mut note = t.notes.join(". ");
                if !t.partial.is_empty() {
                    let n = t.partial.len();
                    let extra = format!("{n} unfinished file{} named .!qB", if n == 1 { "" } else { "s" });
                    note = if note.is_empty() { extra } else { format!("{note}. {extra}") };
                }
                let key = format!("qb:{}", t.hash);
                scan.entries.push(Entry {
                    key: key.clone(),
                    kind: if t.torrent.is_some() { "torrent".into() } else { "magnet".into() },
                    name: t.name.clone(),
                    size: t.wanted,
                    done: t.have,
                    folder: t.dir.to_string_lossy().to_string(),
                    category: t.category.clone(),
                    paused: t.stopped,
                    finished: t.finished,
                    files: t.files.len(),
                    url: String::new(),
                    note,
                    status: if exists { "exists".into() } else if t.torrent.is_some() && !t.prio.iter().any(|p| *p > 0) { "unsupported".into() } else { "ready".into() },
                });
                plans.insert(key, Plan::Torrent(t));
            }
            Err(e) => scan.entries.push(Entry {
                key: format!("qb:{id}"),
                kind: "torrent".into(),
                name: id.clone(),
                note: format!("Can't bring this one over: {e}"),
                status: "unsupported".into(),
                ..Default::default()
            }),
        }
    }
    if scan.app_running {
        scan.notes.push("qBittorrent is open. Close it before importing, so the two apps don't write to the same files.".into());
    }
    if scan.entries.iter().any(|e| e.note.contains(".!qB")) {
        scan.notes.push("Some unfinished files carry qBittorrent's .!qB ending. Haul can rename them so it keeps what's downloaded; qBittorrent then won't find them.".into());
    }
    Ok((scan, plans))
}

/// Is a program running (Windows)? Used to warn before importing from an open qBittorrent.
fn app_running(exe: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(out) = std::process::Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {exe}"), "/NH", "/FO", "CSV"])
            .creation_flags(0x0800_0000)
            .output()
        {
            return String::from_utf8_lossy(&out.stdout).to_ascii_lowercase().contains(&exe.to_ascii_lowercase());
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        false
    }
}

async fn add_qbittorrent(t: &QbTorrent, paused_all: bool, rename: bool, out: &mut Outcome) {
    if model::with(|st| st.by_hash(&t.hash).is_some()) {
        out.skipped += 1;
        return;
    }
    let paused = paused_all || t.stopped;
    let Some(bytes) = &t.torrent else {
        // No metadata yet: add the magnet as usual and let Haul pick the folder.
        match engine::add_torrent(engine::TorrentAdd { source: t.magnet.clone(), direct: true, debrid: Some(false), ..Default::default() }) {
            Ok(r) if r.existing => out.skipped += 1,
            Ok(r) => {
                if paused {
                    engine::pause(vec![r.id]).await;
                }
                out.added += 1;
            }
            Err(e) => out.failed.push(format!("{}: {e}", t.name)),
        }
        return;
    };
    if torrent::quick_hash(bytes).as_deref() != Some(t.hash.as_str()) {
        out.failed.push(format!("{}: the engine couldn't read its .torrent", t.name));
        return;
    }
    std::fs::create_dir_all(paths::get().torrents()).ok();
    if let Err(e) = std::fs::write(torrent::torrent_file_path(&t.hash), bytes) {
        out.failed.push(format!("{}: couldn't save its .torrent ({e})", t.name));
        return;
    }
    if rename {
        for (from, to) in &t.partial {
            if from.is_file() && !to.exists() {
                if let Some(p) = to.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                if std::fs::rename(from, to).is_ok() {
                    out.renamed += 1;
                }
            }
        }
    }
    let dir = t.dir.to_string_lossy().to_string();
    let id = model::with(|st| {
        st.insert(Item {
            kind: Kind::Torrent,
            name: t.name.clone(),
            source: format!("magnet:?xt=urn:btih:{}", t.hash),
            info_hash: t.hash.clone(),
            save_dir: dir.clone(),
            category: t.category.clone(),
            file_prio: t.prio.clone(),
            sequential: t.sequential,
            paused,
            status: if paused { Status::Paused } else { Status::Queued },
            size: t.wanted,
            uploaded: t.uploaded,
            seeding_secs: t.seeding_secs,
            added: t.added,
            finished_at: if t.finished { t.finished_at } else { 0 },
            // It finished in qBittorrent: no "Download complete", no extracting again.
            notified: t.finished,
            extracted: t.finished,
            limit_down: t.limit_down_kb,
            limit_up: t.limit_up_kb,
            ratio_limit: t.ratio_limit,
            seed_time_limit: t.seed_time_limit,
            eta: -1,
            note: "Checking what's already on disk".into(),
            ..Default::default()
        })
    });
    // Added paused: the engine checks the pieces on disk first, then the queue starts it.
    match torrent::add(&t.hash, &dir, Some(engine::selected_files(&t.prio)), true).await {
        Ok(()) => out.added += 1,
        Err(e) => {
            model::with(|st| {
                st.get_mut(id).map(|i| {
                    i.status = Status::Error;
                    i.error = format!("{e:#}");
                    i.note.clear();
                })
            });
            out.failed.push(format!("{}: {e:#}", t.name));
        }
    }
}

// ================================================================== IDM

/// One download from IDM's list or an IDM export file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IdmEntry {
    pub url: String,
    /// Full path of the file IDM saves to, when known.
    pub file_path: String,
    pub file_name: String,
    /// Folder (export files can name one).
    pub folder: String,
    pub referrer: String,
    pub user_agent: String,
    pub cookies: String,
    /// It had sign-in details (not brought over).
    pub had_login: bool,
}

#[derive(Clone, Debug)]
struct HttpPlan {
    entry: IdmEntry,
    dir: String,
    file_name: String,
    finished: bool,
    size: u64,
    finished_at: i64,
    category: String,
}

/// Text from a file IDM wrote: UTF-8 or UTF-16, with or without a byte order mark.
pub fn decode_text(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        let u: Vec<u16> = rest.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    String::from_utf8_lossy(b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)).into_owned()
}

fn downloadable(u: &str) -> bool {
    url::Url::parse(u).is_ok_and(|p| matches!(p.scheme(), "http" | "https" | "ftp" | "ftps"))
}

/// IDM's export file (Tasks › Export › To IDM export file, .ef2): each download is a block
/// between a "<" line and a ">" line; the link comes first, then "key: value" lines.
pub fn parse_ef2(text: &str) -> Vec<IdmEntry> {
    let mut out = Vec::new();
    let mut cur: Option<IdmEntry> = None;
    for line in text.lines().map(str::trim) {
        if line == "<" {
            cur = Some(IdmEntry::default());
            continue;
        }
        if line == ">" {
            if let Some(e) = cur.take().filter(|e| downloadable(&e.url)) {
                out.push(e);
            }
            continue;
        }
        let Some(e) = cur.as_mut() else { continue };
        if line.is_empty() {
            continue;
        }
        if e.url.is_empty() {
            e.url = line.to_string();
            continue;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim().to_string();
        match k.trim().to_ascii_lowercase().as_str() {
            "referer" | "referrer" => e.referrer = v,
            "user-agent" => e.user_agent = v,
            "cookie" | "cookies" => e.cookies = v,
            "filename" => e.file_name = v,
            "filepath" => e.folder = v,
            "username" | "password" => e.had_login |= !v.is_empty(),
            _ => {}
        }
    }
    out
}

/// A plain list of links (Tasks › Export › To text file, or any text with links in it).
pub fn parse_link_list(text: &str) -> Vec<IdmEntry> {
    text.split(|c: char| c.is_whitespace() || c == '"' || c == '<' || c == '>')
        .map(|t| t.trim_end_matches([',', ';', ')', '\'']))
        .filter(|t| downloadable(t))
        .map(|t| IdmEntry { url: t.to_string(), ..Default::default() })
        .collect()
}

#[cfg_attr(not(windows), allow(dead_code))]
/// A value from one of IDM's registry keys.
#[derive(Clone, Debug)]
pub enum RegValue {
    Str(String),
    Num(u64),
}

#[cfg_attr(not(windows), allow(dead_code))]
/// One download from IDM's own list (a numbered key under HKCU\Software\DownloadManager).
/// The link is in `Url0`; the other names are looked up loosely.
pub fn idm_from_registry(values: &[(String, RegValue)]) -> Option<IdmEntry> {
    let get = |names: &[&str]| -> String {
        values
            .iter()
            .find(|(k, _)| names.iter().any(|n| k.eq_ignore_ascii_case(n)))
            .and_then(|(_, v)| match v {
                RegValue::Str(s) => Some(s.trim().trim_end_matches('\0').to_string()),
                RegValue::Num(_) => None,
            })
            .unwrap_or_default()
    };
    let url = get(&["Url0", "Url"]);
    if !downloadable(&url) {
        return None;
    }
    let full = get(&["LocalFileName", "FullPath", "SaveTo"]);
    let file_path = if is_absolute_any(&full) { full.clone() } else { String::new() };
    let file_name = if file_path.is_empty() { get(&["FileName"]) } else { String::new() };
    Some(IdmEntry {
        url,
        file_path,
        file_name,
        referrer: get(&["Referer", "Referrer"]),
        user_agent: get(&["UserAgent", "User-Agent"]),
        had_login: !get(&["Password", "Pwd"]).is_empty(),
        ..Default::default()
    })
}

#[cfg(windows)]
fn read_idm_registry() -> Result<Vec<IdmEntry>, String> {
    use winreg::enums::{RegType, HKEY_CURRENT_USER, KEY_READ};
    let root = winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\DownloadManager", KEY_READ)
        .map_err(|_| "Couldn't find Internet Download Manager's list on this PC. In IDM, use Tasks › Export › To IDM export file, then pick that file here.".to_string())?;
    let mut keys: Vec<(u64, String)> = root.enum_keys().flatten().filter_map(|k| k.parse::<u64>().ok().map(|n| (n, k))).collect();
    keys.sort();
    let mut out = Vec::new();
    for (_, k) in keys {
        let Ok(sub) = root.open_subkey_with_flags(&k, KEY_READ) else { continue };
        let mut values = Vec::new();
        for (name, v) in sub.enum_values().flatten() {
            let val = match v.vtype {
                RegType::REG_SZ | RegType::REG_EXPAND_SZ => RegValue::Str(String::from_utf16_lossy(&v.bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())),
                RegType::REG_DWORD if v.bytes.len() >= 4 => RegValue::Num(u32::from_le_bytes([v.bytes[0], v.bytes[1], v.bytes[2], v.bytes[3]]) as u64),
                _ => continue,
            };
            values.push((name, val));
        }
        if let Some(e) = idm_from_registry(&values) {
            out.push(e);
        }
    }
    Ok(out)
}

#[cfg(not(windows))]
fn read_idm_registry() -> Result<Vec<IdmEntry>, String> {
    Err("Internet Download Manager's own list is only on Windows. Pick an IDM export file instead.".into())
}

fn scan_idm(file: Option<&Path>) -> Result<(Scan, HashMap<String, Plan>), String> {
    let (location, list) = match file {
        Some(f) => {
            let b = std::fs::read(f).map_err(|e| format!("Couldn't open {}: {e}", f.display()))?;
            let text = decode_text(&b);
            let list = if text.lines().any(|l| l.trim() == "<") { parse_ef2(&text) } else { parse_link_list(&text) };
            (f.to_string_lossy().to_string(), list)
        }
        None => ("Internet Download Manager's download list".to_string(), read_idm_registry()?),
    };
    if list.is_empty() {
        return Err("There are no downloads in it.".into());
    }
    let s = settings::get();
    let mut scan = Scan { app: "idm".into(), location, ..Default::default() };
    let mut plans = HashMap::new();
    let mut seen = HashSet::new();
    let had_login = list.iter().any(|e| e.had_login);
    for (i, e) in list.into_iter().enumerate() {
        let (dir, file_name) = if !e.file_path.is_empty() {
            let p = PathBuf::from(&e.file_path);
            (p.parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default(), p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
        } else {
            let name = if e.file_name.trim().is_empty() { http::url_name(&e.url).unwrap_or_default() } else { e.file_name.trim().to_string() };
            (e.folder.trim().to_string(), model::sanitize(&name))
        };
        let label = if file_name.is_empty() { e.url.clone() } else { file_name.clone() };
        let category = sorter::categorize(&s.rules, &label, 0, &e.url);
        let dir = if dir.is_empty() { sorter::folder_for(&s, &category).to_string_lossy().to_string() } else { dir };
        if !seen.insert((e.url.clone(), dir.to_ascii_lowercase(), file_name.to_ascii_lowercase())) {
            continue;
        }
        let full = if file_name.is_empty() { None } else { Some(Path::new(&dir).join(&file_name)) };
        let meta = full.as_ref().and_then(|p| std::fs::metadata(p).ok()).filter(|m| m.is_file());
        let finished = meta.is_some();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let finished_at = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let exists = model::with(|st| {
            st.items.iter().any(|it| {
                matches!(it.kind, Kind::Http) && (it.source == e.url || it.debrid_link == e.url) && (file_name.is_empty() || it.file_name.is_empty() || it.file_name.eq_ignore_ascii_case(&file_name))
            })
        });
        let key = format!("idm:{i}");
        scan.entries.push(Entry {
            key: key.clone(),
            kind: "http".into(),
            name: label,
            size,
            done: size,
            folder: dir.clone(),
            category: category.clone(),
            paused: !finished,
            finished,
            files: 1,
            url: e.url.clone(),
            note: if finished { String::new() } else { "Starts from the beginning (IDM's partial data can't be reused)".into() },
            status: if exists { "exists".into() } else { "ready".into() },
        });
        plans.insert(key, Plan::Http(HttpPlan { entry: e, dir, file_name, finished, size, finished_at, category }));
    }
    if had_login {
        scan.notes.push("Sign-in names and passwords saved in IDM aren't brought over.".into());
    }
    Ok((scan, plans))
}

fn add_idm(p: &HttpPlan, paused_all: bool, out: &mut Outcome) {
    let e = &p.entry;
    let dup = model::with(|st| {
        st.items.iter().any(|it| {
            matches!(it.kind, Kind::Http) && (it.source == e.url || it.debrid_link == e.url) && (p.file_name.is_empty() || it.file_name.is_empty() || it.file_name.eq_ignore_ascii_case(&p.file_name))
        })
    });
    if dup {
        out.skipped += 1;
        return;
    }
    let paused = paused_all;
    let name = if p.file_name.is_empty() { http::url_name(&e.url).unwrap_or_else(|| e.url.clone()) } else { p.file_name.clone() };
    model::with(|st| {
        st.insert(Item {
            kind: Kind::Http,
            name: name.clone(),
            file_name: p.file_name.clone(),
            source: e.url.clone(),
            referrer: e.referrer.clone(),
            cookies: e.cookies.clone(),
            user_agent: e.user_agent.clone(),
            save_dir: p.dir.clone(),
            category: p.category.clone(),
            size: p.size,
            done: if p.finished { p.size } else { 0 },
            finished_at: if p.finished { p.finished_at } else { 0 },
            notified: p.finished,
            extracted: p.finished,
            paused: paused && !p.finished,
            status: if p.finished { Status::Completed } else if paused { Status::Paused } else { Status::Queued },
            safety: Some(crate::safety::link_report(&e.url, "", &name, "", 0)),
            ratio_limit: -1.0,
            seed_time_limit: -1,
            eta: -1,
            ..Default::default()
        })
    });
    out.added += 1;
}

// ================================================================== the two steps

/// Reads the other app's list for the import window. `path` is a folder (qBittorrent) or
/// file (IDM) the user picked; empty = the usual place.
pub fn scan(app: &str, path: &str) -> Result<Scan, String> {
    let custom = (!path.trim().is_empty()).then(|| PathBuf::from(path.trim()));
    let (scan, plans) = match app {
        "qbittorrent" => scan_qbittorrent(custom.as_deref())?,
        "idm" => scan_idm(custom.as_deref())?,
        _ => return Err("Unknown app".into()),
    };
    *LAST.lock() = Some((app.to_string(), plans));
    Ok(scan)
}

/// Adds what the user picked from the last scan.
pub async fn run(keys: Vec<String>, paused: bool, rename_partial: bool) -> Result<Outcome, String> {
    let Some((app, plans)) = LAST.lock().clone() else { return Err("Read the list again, then import.".into()) };
    if app == "qbittorrent" && keys.iter().any(|k| matches!(plans.get(k), Some(Plan::Torrent(t)) if t.torrent.is_some())) && torrent::session().is_none() {
        return Err("Torrents are stopped (Settings › Torrents). Start them, then import.".into());
    }
    let mut out = Outcome::default();
    for k in &keys {
        match plans.get(k) {
            Some(Plan::Torrent(t)) => add_qbittorrent(t, paused, rename_partial, &mut out).await,
            Some(Plan::Http(p)) => add_idm(p, paused, &mut out),
            None => out.skipped += 1,
        }
    }
    model::save_if_dirty();
    let views: Vec<serde_json::Value> = model::with(|st| st.items.iter().map(|i| i.view()).collect());
    engine::emit("items", views);
    paths::log(format!("import from {app}: {} added, {} skipped, {} failed, {} renamed", out.added, out.skipped, out.failed.len(), out.renamed));
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // ---- building qBittorrent's files for tests

    pub fn bstr(out: &mut Vec<u8>, s: &[u8]) {
        bencode::put_bytes(out, s);
    }

    /// An `info` dictionary for real data on disk (piece hashes computed), BEP 3 style.
    /// `files`: (path under the torrent, contents); one entry with an empty path = single file.
    pub fn make_info(name: &str, files: &[(&str, &[u8])], piece_len: usize) -> Vec<u8> {
        let all: Vec<u8> = files.iter().flat_map(|(_, d)| d.iter().copied()).collect();
        let pieces: Vec<u8> = all.chunks(piece_len).flat_map(|c| Sha1::digest(c).to_vec()).collect();
        let mut o = vec![b'd'];
        if files.len() == 1 && files[0].0.is_empty() {
            bstr(&mut o, b"length");
            bencode::put_int(&mut o, files[0].1.len() as i64);
        } else {
            bstr(&mut o, b"files");
            o.push(b'l');
            for (p, d) in files {
                o.push(b'd');
                bstr(&mut o, b"length");
                bencode::put_int(&mut o, d.len() as i64);
                bstr(&mut o, b"path");
                o.push(b'l');
                for c in p.split('/') {
                    bstr(&mut o, c.as_bytes());
                }
                o.push(b'e');
                o.push(b'e');
            }
            o.push(b'e');
        }
        bstr(&mut o, b"name");
        bstr(&mut o, name.as_bytes());
        bstr(&mut o, b"piece length");
        bencode::put_int(&mut o, piece_len as i64);
        bstr(&mut o, b"pieces");
        bstr(&mut o, &pieces);
        o.push(b'e');
        o
    }

    /// qBittorrent's .torrent: just info (plus creation details), no trackers.
    pub fn qb_torrent(info: &[u8]) -> Vec<u8> {
        let mut o = vec![b'd'];
        bstr(&mut o, b"created by");
        bstr(&mut o, b"qBittorrent v5.0.0");
        bstr(&mut o, b"creation date");
        bencode::put_int(&mut o, 1_700_000_000);
        bstr(&mut o, b"info");
        o.extend_from_slice(info);
        o.push(b'e');
        o
    }

    pub enum V<'a> {
        I(i64),
        S(&'a str),
        L(Vec<V<'a>>),
        B(Vec<u8>),
    }

    pub fn enc(o: &mut Vec<u8>, v: &V) {
        match v {
            V::I(n) => bencode::put_int(o, *n),
            V::S(s) => bstr(o, s.as_bytes()),
            V::B(b) => bstr(o, b),
            V::L(l) => {
                o.push(b'l');
                for x in l {
                    enc(o, x);
                }
                o.push(b'e');
            }
        }
    }

    /// A resume file from (key, value) pairs (sorted, as bencode wants).
    pub fn fastresume(mut kv: Vec<(&str, V)>) -> Vec<u8> {
        kv.sort_by(|a, b| a.0.cmp(b.0));
        let mut o = vec![b'd'];
        for (k, v) in &kv {
            bstr(&mut o, k.as_bytes());
            enc(&mut o, v);
        }
        o.push(b'e');
        o
    }

    fn base_resume<'a>(save: &'a str) -> Vec<(&'a str, V<'a>)> {
        vec![
            ("file-format", V::S("libtorrent resume file")),
            ("save_path", V::S(save)),
            ("qBt-savePath", V::S(save)),
            ("paused", V::I(0)),
            ("auto_managed", V::I(1)),
            ("trackers", V::L(vec![V::L(vec![V::S("udp://tracker.example:1337/announce")]), V::L(vec![V::S("https://t2.example/announce")])])),
        ]
    }

    #[test]
    fn reads_a_multi_file_torrent_with_its_settings() {
        let info = make_info("Show", &[("s01/e1.mkv", &[1u8; 100]), ("s01/e2.mkv", &[2u8; 60]), ("notes.txt", &[3u8; 10])], 32);
        let hash = sha1_hex(&info);
        let mut kv = base_resume("D:/Torrents");
        kv.extend([
            ("file_priority", V::L(vec![V::I(1), V::I(0), V::I(7)])),
            ("qBt-category", V::S("TV")),
            ("qBt-ratioLimit", V::I(2500)),
            ("qBt-seedingTimeLimit", V::I(-1)),
            ("upload_rate_limit", V::I(51200)),
            ("download_rate_limit", V::I(-1)),
            ("total_uploaded", V::I(12345)),
            ("added_time", V::I(1_700_000_100)),
            ("sequential_download", V::I(1)),
            // pieces 0..3 had (bytes 0..128), the rest not.
            ("pieces", V::B(vec![1, 1, 1, 1, 0, 0])),
        ]);
        let t = parse_qbittorrent(&hash, &fastresume(kv), Some(&qb_torrent(&info)), Path::new("/x/BT_backup")).unwrap();
        assert_eq!(t.hash, hash);
        assert_eq!(t.name, "Show");
        assert_eq!(t.dir, PathBuf::from("D:/Torrents").join("Show"));
        assert_eq!(t.files, vec![("s01/e1.mkv".to_string(), 100), ("s01/e2.mkv".to_string(), 60), ("notes.txt".to_string(), 10)]);
        assert_eq!(t.prio, vec![2, 0, 3]);
        assert_eq!(t.wanted, 110);
        assert_eq!(t.have, 100, "all of e1 (pieces 0-3); notes.txt sits in a missing piece");
        assert!(!t.finished && !t.stopped && t.sequential);
        assert_eq!((t.ratio_limit, t.seed_time_limit), (2.5, 0));
        assert_eq!((t.limit_up_kb, t.limit_down_kb), (50, 0));
        assert_eq!((t.uploaded, t.added), (12345, 1_700_000_100));
        assert_eq!(t.category, "TV");
        // The rebuilt .torrent keeps the info hash and gets its trackers back.
        let rebuilt = t.torrent.unwrap();
        let n = bencode::decode(&rebuilt).unwrap();
        assert_eq!(sha1_hex(n.get("info").unwrap().raw), hash);
        assert_eq!(n.get_str("announce").as_deref(), Some("udp://tracker.example:1337/announce"));
        assert_eq!(n.get("announce-list").unwrap().list().len(), 2);
        assert_eq!(n.get_str("created by").as_deref(), Some("qBittorrent v5.0.0"));
        let parsed = librqbit::torrent_from_bytes(&rebuilt).expect("the engine reads it");
        assert_eq!(parsed.info_hash.as_string(), hash);
        assert_eq!(torrent::quick_hash(&rebuilt).unwrap(), hash);
    }

    #[test]
    fn stopped_and_finished_and_limits() {
        let info = make_info("film.mkv", &[("", &[9u8; 50])], 16);
        let hash = sha1_hex(&info);
        let mut kv = base_resume("/data/dl");
        kv.retain(|(k, _)| *k != "paused" && *k != "auto_managed");
        kv.extend([
            ("paused", V::I(1)),
            ("auto_managed", V::I(0)),
            ("qBt-seedStatus", V::I(1)),
            ("completed_time", V::I(1_700_000_500)),
            ("qBt-ratioLimit", V::S("-2")),
            ("qBt-seedingTimeLimit", V::I(90)),
            ("seeding_time", V::I(3600)),
        ]);
        let t = parse_qbittorrent(&hash, &fastresume(kv), Some(&qb_torrent(&info)), Path::new("/x/BT_backup")).unwrap();
        assert!(t.stopped && t.finished);
        assert_eq!(t.dir, PathBuf::from("/data/dl"), "single file: the folder it's in");
        assert_eq!(t.files, vec![("film.mkv".to_string(), 50)]);
        assert_eq!((t.have, t.wanted), (50, 50));
        assert_eq!((t.ratio_limit, t.seed_time_limit, t.seeding_secs, t.finished_at), (-1.0, 90, 3600, 1_700_000_500));
        // Paused only for a moment by qBittorrent itself (still auto-managed): not stopped.
        let mut kv = base_resume("/data/dl");
        kv.retain(|(k, _)| *k != "paused");
        kv.push(("paused", V::I(1)));
        let t = parse_qbittorrent(&hash, &fastresume(kv), Some(&qb_torrent(&info)), Path::new("/x/BT_backup")).unwrap();
        assert!(!t.stopped);
        assert_eq!(t.ratio_limit, -1.0, "no ratio key: the global limit");
    }

    #[test]
    fn layouts() {
        let files = vec![(vec!["a".to_string(), "e1.mkv".to_string()], 10u64), (vec!["e2.mkv".to_string()], 20u64)];
        // Original: <save>/<name>/...
        let l = resolve_layout("/s", "Show", &files, true, &[]);
        assert_eq!((l.dir, l.moved), (PathBuf::from("/s/Show"), 0));
        // "Don't create subfolder": the root is renamed away.
        let l = resolve_layout("/s", "Show", &files, true, &["a/e1.mkv".into(), "e2.mkv".into()]);
        assert_eq!((l.dir, l.moved), (PathBuf::from("/s"), 0));
        // Root folder renamed.
        let l = resolve_layout("/s", "Show", &files, true, &["Show (2019)/a/e1.mkv".into(), "Show (2019)/e2.mkv".into()]);
        assert_eq!(l.dir, PathBuf::from("/s/Show (2019)"));
        // One file renamed on its own: it's the one that downloads again.
        let l = resolve_layout("/s", "Show", &files, true, &["".into(), "Show/other name.mkv".into()]);
        assert_eq!((l.dir, l.moved), (PathBuf::from("/s/Show"), 1));
        // .!qB ending on an unfinished file.
        let l = resolve_layout("/s", "Show", &files, true, &["".into(), "Show/e2.mkv.!qB".into()]);
        assert_eq!((l.dir.clone(), l.moved), (PathBuf::from("/s/Show"), 0));
        assert_eq!(l.partial, vec![(PathBuf::from("/s/Show/e2.mkv.!qB"), PathBuf::from("/s/Show/e2.mkv"))]);
        // Single file, "Create subfolder".
        let single = vec![(vec!["film.mkv".to_string()], 5u64)];
        let l = resolve_layout("/s", "film.mkv", &single, false, &["film/film.mkv".into()]);
        assert_eq!(l.dir, PathBuf::from("/s/film"));
        // A file moved to an absolute place.
        let l = resolve_layout("/s", "film.mkv", &single, false, &["/elsewhere/movies/film.mkv".into()]);
        assert_eq!(l.dir, PathBuf::from("/elsewhere/movies"));
        assert!(is_absolute_any("D:\\x") && is_absolute_any("\\\\nas\\share") && !is_absolute_any("rel\\x"));
    }

    #[test]
    fn magnet_without_metadata_and_portable_paths() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let mut kv = base_resume("../../Downloads");
        kv.push(("info-hash", V::B(hex::decode(hash).unwrap())));
        kv.push(("name", V::S("Some thing")));
        let t = parse_qbittorrent(hash, &fastresume(kv), None, Path::new("/apps/qbt/profile/qBittorrent/data/BT_backup")).unwrap();
        assert!(t.torrent.is_none());
        assert_eq!(t.name, "Some thing");
        assert!(t.magnet.starts_with(&format!("magnet:?xt=urn:btih:{hash}&dn=Some%20thing&tr=udp%3A%2F%2F")), "{}", t.magnet);
        assert_eq!(t.dir, PathBuf::from("/apps/qbt/profile/qBittorrent/../../Downloads"), "relative to the portable profile");
        // No folder at all: refused.
        let err = parse_qbittorrent(hash, &fastresume(vec![("info-hash", V::B(hex::decode(hash).unwrap()))]), None, Path::new("/x")).unwrap_err();
        assert!(err.contains("folder"), "{err}");
        assert!(parse_qbittorrent(hash, b"garbage", None, Path::new("/x")).unwrap_err().contains("damaged"));
    }

    #[test]
    fn v2_only_is_refused() {
        let mut info = vec![b'd'];
        bstr(&mut info, b"meta version");
        bencode::put_int(&mut info, 2);
        bstr(&mut info, b"name");
        bstr(&mut info, b"x");
        info.push(b'e');
        let err = parse_qbittorrent("ab", &fastresume(base_resume("/s")), Some(&qb_torrent(&info)), Path::new("/x")).unwrap_err();
        assert!(err.contains("v2"), "{err}");
    }

    #[test]
    fn finds_bt_backup_and_reads_the_queue() {
        let dir = std::env::temp_dir().join(format!("haul-qb-find-{}", std::process::id()));
        let bt = dir.join("profile/qBittorrent/data/BT_backup");
        std::fs::create_dir_all(&bt).unwrap();
        assert!(find_qbittorrent(Some(&dir)).unwrap_err().contains("No qBittorrent torrents"));
        std::fs::write(dir.join("profile/qBittorrent/data/torrents.db"), b"x").unwrap();
        assert!(find_qbittorrent(Some(&dir)).unwrap_err().contains("database"));
        std::fs::write(bt.join("aa.fastresume"), b"de").unwrap();
        assert_eq!(find_qbittorrent(Some(&dir)).unwrap(), bt);
        assert_eq!(find_qbittorrent(Some(&bt)).unwrap(), bt);
        std::fs::write(bt.join("queue"), "B".repeat(40) + "\nshort\n" + &"a".repeat(40)).unwrap();
        assert_eq!(read_queue(&bt), vec!["b".repeat(40), "a".repeat(40)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- IDM

    #[test]
    fn reads_idm_export_files() {
        let ef2 = "<\r\nhttps://files.example.com/a/setup.exe\r\nreferer: https://example.com/page\r\nUser-Agent: Mozilla/5.0 (Windows NT 10.0)\r\nfilename: Setup 2.exe\r\n>\r\n<\r\nnot a link\r\n>\r\n<\r\nftp://ftp.example.org/pub/x.iso\r\ncookie: a=1; b=2\r\nfilepath: D:\\ISOs\r\nusername: me\r\npassword: secret\r\n>\r\n";
        let l = parse_ef2(ef2);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].url, "https://files.example.com/a/setup.exe");
        assert_eq!(l[0].referrer, "https://example.com/page");
        assert_eq!(l[0].user_agent, "Mozilla/5.0 (Windows NT 10.0)");
        assert_eq!(l[0].file_name, "Setup 2.exe");
        assert_eq!((l[1].cookies.as_str(), l[1].folder.as_str(), l[1].had_login), ("a=1; b=2", "D:\\ISOs", true));
        // UTF-16 with a byte order mark (as some Windows tools write).
        let mut b = vec![0xFF, 0xFE];
        for u in ef2.encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(parse_ef2(&decode_text(&b)), l);
        assert_eq!(decode_text(b"\xEF\xBB\xBFhi"), "hi");
        // A plain text export.
        let txt = "https://a.example/1.zip\nsome words http://b.example/2.rar, \"https://c.example/3.7z\"\nmailto:x@y\n";
        let urls: Vec<String> = parse_link_list(txt).into_iter().map(|e| e.url).collect();
        assert_eq!(urls, vec!["https://a.example/1.zip", "http://b.example/2.rar", "https://c.example/3.7z"]);
    }

    #[test]
    fn reads_an_idm_registry_entry() {
        let v = vec![
            ("Url0".to_string(), RegValue::Str("https://dl.example.com/big.zip\0".into())),
            ("LocalFileName".to_string(), RegValue::Str("C:\\Users\\me\\Downloads\\Compressed\\big.zip".into())),
            ("Referer".to_string(), RegValue::Str("https://example.com/".into())),
            ("Size".to_string(), RegValue::Num(5)),
        ];
        let e = idm_from_registry(&v).unwrap();
        assert_eq!(e.url, "https://dl.example.com/big.zip");
        assert_eq!(e.file_path, "C:\\Users\\me\\Downloads\\Compressed\\big.zip");
        assert_eq!(e.referrer, "https://example.com/");
        assert!(idm_from_registry(&[("Url0".into(), RegValue::Str("".into()))]).is_none());
        assert!(idm_from_registry(&[("Other".into(), RegValue::Num(1))]).is_none());
    }

    #[test]
    fn scans_an_idm_file_with_finished_and_unfinished_downloads() {
        let dir = std::env::temp_dir().join(format!("haul-idm-{}", std::process::id()));
        let dl = dir.join("dl");
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::write(dl.join("done.bin"), vec![7u8; 1234]).unwrap();
        let ef2 = format!(
            "<\nhttps://idm-test.example/f/done.bin\nfilepath: {d}\n>\n<\nhttps://idm-test.example/f/todo.bin\nfilepath: {d}\n>\n<\nhttps://idm-test.example/f/todo.bin\nfilepath: {d}\n>\n",
            d = dl.display()
        );
        let f = dir.join("list.ef2");
        std::fs::write(&f, ef2).unwrap();
        model::with(|st| st.items.retain(|i| !i.source.starts_with("https://idm-test.example/")));
        let s = scan("idm", &f.to_string_lossy()).unwrap();
        assert_eq!(s.entries.len(), 2, "the repeat is dropped");
        let done = s.entries.iter().find(|e| e.name == "done.bin").unwrap();
        assert!(done.finished && done.size == 1234 && done.status == "ready");
        let todo = s.entries.iter().find(|e| e.name == "todo.bin").unwrap();
        assert!(!todo.finished && todo.note.contains("beginning"));
        assert_eq!(todo.folder, dl.to_string_lossy());

        let out = tauri::async_runtime::block_on(run(s.entries.iter().map(|e| e.key.clone()).collect(), true, false)).unwrap();
        assert_eq!((out.added, out.skipped), (2, 0));
        let items: Vec<Item> = model::with(|st| st.items.iter().filter(|i| i.source.starts_with("https://idm-test.example/")).cloned().collect());
        let d = items.iter().find(|i| i.file_name == "done.bin").unwrap();
        assert_eq!((d.status, d.done, d.size, d.notified), (Status::Completed, 1234, 1234, true));
        let t = items.iter().find(|i| i.file_name == "todo.bin").unwrap();
        assert_eq!((t.status, t.paused, t.done), (Status::Paused, true, 0));
        // Importing again skips them, and a new scan marks them as already there.
        let again = scan("idm", &f.to_string_lossy()).unwrap();
        assert!(again.entries.iter().all(|e| e.status == "exists"));
        let out = tauri::async_runtime::block_on(run(again.entries.iter().map(|e| e.key.clone()).collect(), true, false)).unwrap();
        assert_eq!((out.added, out.skipped), (0, 2));
        model::with(|st| st.items.retain(|i| !i.source.starts_with("https://idm-test.example/")));
        model::mark_dirty();
        model::save_if_dirty();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir).unwrap().flatten().map(|e| (e.file_name().to_string_lossy().to_string(), std::fs::read(e.path()).unwrap())).collect();
        v.sort();
        v
    }

    /// The whole way: a qBittorrent torrent saved with "Don't create subfolder" and one
    /// unfinished ".!qB" file comes over, finds all its data, and qBittorrent's files stay as
    /// they were.
    #[test]
    fn imports_a_qbittorrent_torrent_without_downloading_again() {
        let _engine = torrent::TEST_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("haul-qb-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let save = root.join("downloads");
        let bt = root.join("BT_backup");
        std::fs::create_dir_all(save.join("sub")).unwrap();
        std::fs::create_dir_all(&bt).unwrap();
        // Unique data per run, so it never matches a torrent left in the engine's session.
        let seed = std::process::id().wrapping_mul(31).wrapping_add(chrono::Utc::now().timestamp_subsec_nanos());
        let bytes = |n: usize, s: u32| -> Vec<u8> { (0..n as u32).map(|i| (i.wrapping_mul(2654435761).wrapping_add(s) >> 13) as u8).collect() };
        let a = bytes(300_000, seed);
        let b = bytes(120_000, seed ^ 0x5bd1e995);
        let info = make_info("Pack", &[("a.bin", &a), ("sub/b.bin", &b)], 32 << 10);
        let hash = sha1_hex(&info);
        // "Don't create subfolder": no "Pack" folder; b.bin still carries ".!qB".
        std::fs::write(save.join("a.bin"), &a).unwrap();
        std::fs::write(save.join("sub/b.bin.!qB"), &b).unwrap();
        let save_s = save.to_string_lossy().to_string();
        let mut kv = base_resume(&save_s);
        kv.extend([
            ("mapped_files", V::L(vec![V::S("a.bin"), V::S("sub/b.bin.!qB")])),
            ("file_priority", V::L(vec![V::I(1), V::I(6)])),
            ("pieces", V::B(vec![1; 14])),
            ("qBt-category", V::S("Stuff")),
        ]);
        std::fs::write(bt.join(format!("{hash}.fastresume")), fastresume(kv)).unwrap();
        std::fs::write(bt.join(format!("{hash}.torrent")), qb_torrent(&info)).unwrap();
        let before = snapshot(&bt);

        settings::update(|s| {
            s.dht = false;
            s.upnp = false;
        });
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            torrent::start().await.expect("engine");
            let s = scan("qbittorrent", &root.to_string_lossy()).unwrap();
            assert_eq!(s.location, bt.to_string_lossy());
            assert_eq!(s.entries.len(), 1);
            let e = &s.entries[0];
            assert_eq!((e.status.as_str(), e.kind.as_str(), e.size, e.done), ("ready", "torrent", 420_000, 420_000), "{e:?}");
            assert_eq!(e.folder, save_s, "the save folder itself, no torrent-name folder");
            assert!(e.note.contains(".!qB"), "{}", e.note);

            let out = run(vec![e.key.clone()], true, true).await.unwrap();
            assert_eq!((out.added, out.renamed, out.failed.len()), (1, 1, 0), "{out:?}");
            assert!(save.join("sub/b.bin").is_file() && !save.join("sub/b.bin.!qB").exists());
            while torrent::stats(&hash).is_none_or(|st| st.state == "checking" || st.state == "initializing") {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            for _ in 0..3 {
                engine::tick(0.05).await;
            }
            let it = model::with(|st| st.by_hash(&hash).cloned()).unwrap();
            assert_eq!(it.done, 420_000, "everything found on disk: {it:?}");
            assert_eq!((it.file_prio.clone(), it.paused, it.save_dir.clone()), (vec![2, 3], true, save_s.clone()));
            assert!(it.notified && it.extracted, "finished in qBittorrent: no alerts or extracting again");
            assert!(torrent::torrent_file_path(&hash).is_file());

            // Already there now: a second import adds nothing.
            let again = scan("qbittorrent", &bt.to_string_lossy()).unwrap();
            assert_eq!(again.entries[0].status, "exists");
            let out = run(vec![again.entries[0].key.clone()], true, false).await.unwrap();
            assert_eq!((out.added, out.skipped), (0, 1));

            torrent::remove(&hash, false).await;
            model::with(|st| st.items.retain(|i| !i.info_hash.eq_ignore_ascii_case(&hash)));
            model::mark_dirty();
            model::save_if_dirty();
            torrent::shutdown().await;
        });
        assert_eq!(snapshot(&bt), before, "qBittorrent's files are untouched");
        let _ = std::fs::remove_dir_all(&root);
    }
}
