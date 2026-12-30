//! The download list: one `Item` per direct download or torrent, saved to items.json.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::paths;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Http,
    Torrent,
    /// A torrent Real-Debrid downloads first; becomes direct download(s) when it's ready.
    Debrid,
    /// Video or music through yt-dlp (also HLS / DASH streams).
    Media,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Waiting for a free slot.
    #[default]
    Queued,
    /// Magnet link: finding the torrent's file list.
    Metadata,
    /// Torrent: checking pieces already on disk.
    Checking,
    Downloading,
    Seeding,
    Paused,
    Completed,
    Error,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub start: u64,
    /// Exclusive.
    pub end: u64,
    pub done: u64,
}

impl Segment {
    pub fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.start + self.done)
    }
}

/// A file inside a torrent (built from the torrent's metadata, not saved).
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFile {
    pub index: usize,
    pub path: String,
    pub size: u64,
    pub done: u64,
    /// 0 = skip, 1 = low, 2 = normal, 3 = high.
    pub priority: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    /// URL, or magnet link for torrents.
    pub source: String,
    pub referrer: String,
    pub cookies: String,
    pub user_agent: String,
    /// Folder the file (or torrent folder) goes in.
    pub save_dir: String,
    /// Direct downloads: the final file name.
    pub file_name: String,
    pub category: String,
    pub size: u64,
    pub done: u64,
    pub uploaded: u64,
    pub added: i64,
    pub finished_at: i64,
    /// Queue priority: -1 low, 0 normal, 1 high.
    pub priority: i8,
    /// KB/s, 0 = no limit of its own.
    pub limit_down: u32,
    pub limit_up: u32,
    /// The user paused it (it won't start until resumed).
    pub paused: bool,
    pub status: Status,
    pub error: String,
    pub sha256: String,
    /// "", "checking", "ok", "mismatch"
    pub hash_state: String,

    // Direct downloads
    pub resumable: bool,
    pub segments: Vec<Segment>,
    pub etag: String,
    pub last_modified: String,
    pub final_url: String,
    /// 0 = the default from Settings.
    pub connections: u32,
    pub retries: u32,

    // Torrents
    pub info_hash: String,
    pub file_prio: Vec<u8>,
    pub sequential: bool,
    /// -1 = use the global limit, 0 = no limit.
    pub ratio_limit: f64,
    /// Minutes. -1 = use the global limit, 0 = no limit.
    pub seed_time_limit: i64,
    pub seeding_secs: u64,

    // Real-Debrid
    /// The link Real-Debrid unrestricts (hoster link, or a Real-Debrid torrent link). Kept so an
    /// expired download link can be renewed.
    pub debrid_link: String,
    /// Real-Debrid torrent id (Debrid items).
    pub debrid_id: String,
    /// Real-Debrid file ids picked (Debrid items; empty = all).
    pub debrid_files: Vec<u64>,
    /// The download link was already renewed once after failing.
    pub debrid_renewed: bool,
    /// Pulled from the debrid cloud library: removing it from Haul leaves it in the account.
    pub debrid_keep: bool,
    /// Kept in the debrid cloud only: followed until the service has it, then nothing comes
    /// down to this PC until "Download to this PC". Left in the account when removed.
    pub cloud_only: bool,
    /// The debrid service itself failed this torrent (error, dead, bad magnet): Retry adds it
    /// to the service again instead of asking about the failed one.
    pub debrid_failed: bool,
    /// "Download tonight": started overnight (1–6 am) instead of now.
    pub tonight: bool,

    // Video / music (yt-dlp)
    pub media: Option<crate::media::MediaOptions>,

    // Hugging Face
    /// Git blob SHA-1 to check small (non-LFS) files against.
    pub git_sha1: String,
    /// Send the Hugging Face token (gated models).
    pub hf_auth: bool,
    /// Safety score: of the link when added, of the file once it's scanned.
    pub safety: Option<crate::safety::Report>,

    pub extracted: bool,
    /// Extracting: "", "running", "stopped", "password", "nospace", "waiting", "error", "done".
    pub extract_state: String,
    /// Archives of this download that are already extracted (file names), so Continue and
    /// Extract don't do them twice.
    pub extracted_parts: Vec<String>,
    /// Where extracted archives came out (so Storage only offers to delete an archive whose
    /// contents are still there).
    pub extracted_to: Vec<String>,
    pub notified: bool,
    /// Flagged by the safety scan and paused until the user reviews it (Continue or Delete).
    pub held: bool,
    /// Last Verify result: "", "intact", "damaged", "readable", "unchecked".
    pub verify_state: String,
    pub verify_note: String,
    /// When it was last verified (unix seconds).
    pub verified_at: i64,

    // Live values (not meaningful across restarts)
    #[serde(skip)]
    pub speed_down: u64,
    #[serde(skip)]
    pub speed_up: u64,
    #[serde(skip)]
    pub eta: i64,
    #[serde(skip)]
    pub peers: u32,
    #[serde(skip)]
    pub note: String,
    #[serde(skip)]
    pub files: Vec<TorrentFile>,
}

impl Item {
    pub fn is_finished(&self) -> bool {
        matches!(self.status, Status::Seeding | Status::Completed)
    }

    pub fn ratio(&self) -> f64 {
        if self.size == 0 { 0.0 } else { self.uploaded as f64 / self.size.max(1) as f64 }
    }

    /// Full path of a direct download's file.
    pub fn file_path(&self) -> std::path::PathBuf {
        std::path::Path::new(&self.save_dir).join(&self.file_name)
    }

    /// While a safety scan runs: files checked so far and in all.
    fn scan_progress(&self) -> Option<[u64; 2]> {
        crate::deepscan::running(self.id).map(|(d, t)| [d, t])
    }

    /// While Verify runs: bytes checked so far and in all.
    fn verify_progress(&self) -> Option<[u64; 2]> {
        crate::verify::running(self.id).map(|(d, t)| [d, t])
    }

    /// While extracting: bytes out so far and in all.
    fn extract_progress(&self) -> Option<[u64; 2]> {
        crate::extract::running(self.id).map(|(d, t)| [d, t])
    }

    /// What's shown in the list (no segments, files or cookies).
    pub fn view(&self) -> serde_json::Value {
        serde_json::to_value(self.view_ref()).unwrap_or_default()
    }

    /// The same as `view`, borrowed: nothing is copied until it's serialized.
    pub fn view_ref(&self) -> ItemView<'_> {
        ItemView {
            id: self.id,
            kind: self.kind,
            name: &self.name,
            source: if self.kind == Kind::Http { self.source.as_str() } else { "" },
            save_dir: &self.save_dir,
            file_name: &self.file_name,
            category: &self.category,
            size: self.size,
            done: self.done,
            uploaded: self.uploaded,
            added: self.added,
            finished_at: self.finished_at,
            priority: self.priority,
            limit_down: self.limit_down,
            limit_up: self.limit_up,
            paused: self.paused,
            status: self.status,
            error: &self.error,
            sha256: &self.sha256,
            hash_state: &self.hash_state,
            resumable: self.resumable,
            connections: self.connections,
            segments: self.segments.len(),
            info_hash: &self.info_hash,
            sequential: self.sequential,
            ratio_limit: self.ratio_limit,
            seed_time_limit: self.seed_time_limit,
            seeding_secs: self.seeding_secs,
            speed_down: self.speed_down,
            speed_up: self.speed_up,
            eta: self.eta,
            peers: self.peers,
            note: &self.note,
            file_count: if self.kind == Kind::Torrent { self.file_prio.len() } else { 1 },
            debrid: !self.debrid_link.is_empty() || self.kind == Kind::Debrid,
            debrid_link: &self.debrid_link,
            media: self.media.as_ref().map(|m| m.label()).unwrap_or_default(),
            safety: self.safety.as_ref(),
            held: self.held,
            scanning: self.scan_progress(),
            debrid_id: &self.debrid_id,
            cloud_only: self.cloud_only,
            tonight: self.tonight,
            verify_state: &self.verify_state,
            verify_note: &self.verify_note,
            verified_at: self.verified_at,
            verifying: self.verify_progress(),
            extracted: self.extracted,
            extract_state: &self.extract_state,
            extracting: self.extract_progress(),
        }
    }

    /// A fingerprint of `view`: equal views give equal numbers. Nothing is allocated.
    pub fn view_hash(&self) -> u64 {
        use std::hash::Hasher;
        struct W(std::collections::hash_map::DefaultHasher);
        impl std::io::Write for W {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.write(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut w = W(Default::default());
        let _ = serde_json::to_writer(&mut w, &self.view_ref());
        w.0.finish()
    }
}

/// What the window gets for one download (see `Item::view`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView<'a> {
    id: u64,
    kind: Kind,
    name: &'a str,
    source: &'a str,
    save_dir: &'a str,
    file_name: &'a str,
    category: &'a str,
    size: u64,
    done: u64,
    uploaded: u64,
    added: i64,
    finished_at: i64,
    priority: i8,
    limit_down: u32,
    limit_up: u32,
    paused: bool,
    status: Status,
    error: &'a str,
    sha256: &'a str,
    hash_state: &'a str,
    resumable: bool,
    connections: u32,
    segments: usize,
    info_hash: &'a str,
    sequential: bool,
    ratio_limit: f64,
    seed_time_limit: i64,
    seeding_secs: u64,
    speed_down: u64,
    speed_up: u64,
    eta: i64,
    peers: u32,
    note: &'a str,
    file_count: usize,
    debrid: bool,
    debrid_link: &'a str,
    media: String,
    safety: Option<&'a crate::safety::Report>,
    held: bool,
    scanning: Option<[u64; 2]>,
    debrid_id: &'a str,
    cloud_only: bool,
    tonight: bool,
    verify_state: &'a str,
    verify_note: &'a str,
    verified_at: i64,
    verifying: Option<[u64; 2]>,
    extracted: bool,
    extract_state: &'a str,
    extracting: Option<[u64; 2]>,
}

pub struct Store {
    pub items: Vec<Item>,
    next_id: u64,
    /// Where each id is in `items`. Checked on every lookup and rebuilt when the list was
    /// changed directly (reordered, filtered), so it can never point at the wrong download.
    index: std::cell::RefCell<std::collections::HashMap<u64, usize>>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
static DIRTY: AtomicBool = AtomicBool::new(false);
static COUNTERS_DIRTY: AtomicBool = AtomicBool::new(false);
static SAVING: Mutex<()> = Mutex::new(());
/// Fingerprint of what's in items.json now.
static LAST_SAVED: Mutex<Option<u64>> = Mutex::new(None);

fn cell() -> &'static Mutex<Store> {
    STORE.get_or_init(|| {
        let items: Vec<Item> = std::fs::read(paths::get().items())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let next_id = items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        Mutex::new(Store { items, next_id, index: Default::default() })
    })
}

pub fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    f(&mut cell().lock())
}

pub fn mark_dirty() {
    DIRTY.store(true, Ordering::Relaxed);
}

/// Only running counters changed (a torrent's progress, upload total, seeding time): saved with
/// the next save, or within `COUNTERS_EVERY` at the latest. Torrent progress itself is also kept
/// by the torrent engine, so nothing is lost if Haul closes in between.
pub fn mark_counters_dirty() {
    COUNTERS_DIRTY.store(true, Ordering::Relaxed);
}

/// How long changed counters may wait to be saved.
pub const COUNTERS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

impl Store {
    /// Where `id` is in the list, without going through every download.
    fn position(&self, id: u64) -> Option<usize> {
        let mut index = self.index.borrow_mut();
        if let Some(&p) = index.get(&id) {
            if self.items.get(p).is_some_and(|i| i.id == id) {
                return Some(p);
            }
        } else if index.len() == self.items.len() {
            // Most likely not in the list at all; a plain look confirms it.
            return self.items.iter().position(|i| i.id == id);
        }
        // The list changed under the index: build it again.
        index.clear();
        index.extend(self.items.iter().enumerate().map(|(p, i)| (i.id, p)));
        index.get(&id).copied()
    }
    pub fn get(&self, id: u64) -> Option<&Item> {
        self.position(id).map(|p| &self.items[p])
    }
    pub fn get_mut(&mut self, id: u64) -> Option<&mut Item> {
        mark_dirty();
        self.position(id).map(|p| &mut self.items[p])
    }
    /// Like `get_mut`, but doesn't count as a change by itself: for the once-a-second update,
    /// which says what it changed with `mark_dirty` / `mark_counters_dirty`.
    pub fn get_mut_quiet(&mut self, id: u64) -> Option<&mut Item> {
        self.position(id).map(|p| &mut self.items[p])
    }
    pub fn insert(&mut self, mut item: Item) -> u64 {
        item.id = self.next_id;
        self.next_id += 1;
        if item.added == 0 {
            item.added = chrono::Utc::now().timestamp();
        }
        let id = item.id;
        self.items.push(item);
        let index = self.index.get_mut();
        if index.len() + 1 == self.items.len() {
            index.insert(id, self.items.len() - 1);
        }
        mark_dirty();
        id
    }
    pub fn remove(&mut self, id: u64) -> Option<Item> {
        let pos = self.position(id)?;
        mark_dirty();
        Some(self.items.remove(pos))
    }
    pub fn by_hash(&self, hash: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.kind == Kind::Torrent && i.info_hash.eq_ignore_ascii_case(hash))
    }
}

/// Saves items.json if anything changed. Called by the engine every few seconds and on exit.
pub fn save_if_dirty() {
    save(true);
}

/// The engine's regular save: real changes right away, counters only when `counters_due`.
pub fn save_periodic(counters_due: bool) {
    save(counters_due);
}

fn save(counters: bool) {
    // One save at a time, so an older copy never lands after a newer one.
    let _turn = SAVING.lock();
    let dirty = DIRTY.swap(false, Ordering::Relaxed);
    let counters = counters && COUNTERS_DIRTY.load(Ordering::Relaxed);
    if !dirty && !counters {
        return;
    }
    COUNTERS_DIRTY.store(false, Ordering::Relaxed);
    // Copied under the lock (quick), turned into JSON and written without holding it, so the
    // window and the downloads don't wait on the disk.
    let items = with(|s| s.items.clone());
    let Ok(b) = serde_json::to_vec(&items) else { return };
    drop(items);
    let fingerprint = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        b.hash(&mut h);
        h.finish()
    };
    let path = paths::get().items();
    // Nothing that's kept on disk changed (only live values, like speeds): skip the write.
    if *LAST_SAVED.lock() == Some(fingerprint) && path.exists() {
        return;
    }
    if let Err(e) = paths::write_atomic(&path, &b) {
        paths::log(format!("saving items failed: {e}"));
        mark_dirty();
    } else {
        *LAST_SAVED.lock() = Some(fingerprint);
    }
}
/// Picks "name (1).ext", "name (2).ext"… when a file already exists or another item uses the name.
pub fn unique_name(dir: &std::path::Path, name: &str, taken: &[String]) -> String {
    let exists = |n: &str| dir.join(n).exists() || dir.join(format!("{n}.haul")).exists() || taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    if !exists(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 1..10_000 {
        let cand = format!("{stem} ({n}){ext}");
        if !exists(&cand) {
            return cand;
        }
    }
    format!("{stem}-{}{ext}", chrono::Utc::now().timestamp())
}

/// Removes characters Windows doesn't allow in file names.
pub fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    let stem = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let out = if reserved.contains(&stem.as_str()) { format!("_{trimmed}") } else { trimmed };
    if out.is_empty() { "download".into() } else { out.chars().take(200).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes() {
        assert_eq!(sanitize("a/b:c?.txt"), "a_b_c_.txt");
        assert_eq!(sanitize("con.txt"), "_con.txt");
        assert_eq!(sanitize("  "), "download");
        assert_eq!(sanitize("name. "), "name");
    }

    /// A store of its own (not the app's list), with ids 1..=n.
    fn store(n: u64) -> Store {
        let mut st = Store { items: Vec::new(), next_id: 1, index: Default::default() };
        for k in 0..n {
            st.insert(Item { name: format!("item {}", k + 1), ..Default::default() });
        }
        st
    }

    #[test]
    fn lookups_follow_every_change_to_the_list() {
        let mut st = store(50);
        let check = |st: &Store| {
            for it in &st.items {
                assert_eq!(st.get(it.id).map(|i| i.name.clone()), Some(it.name.clone()));
            }
        };
        check(&st);
        assert!(st.get(999).is_none());
        // Moved around directly (as "move to top" does), filtered, removed, added to.
        st.items.reverse();
        check(&st);
        st.items.swap(3, 40);
        check(&st);
        st.items.retain(|i| i.id % 3 != 0);
        check(&st);
        assert!(st.get(9).is_none());
        assert_eq!(st.remove(10).map(|i| i.id), Some(10));
        assert!(st.get(10).is_none());
        check(&st);
        let id = st.insert(Item { name: "new".into(), ..Default::default() });
        assert_eq!(st.get(id).map(|i| i.name.as_str()), Some("new"));
        check(&st);
        // Same length, different downloads.
        let first = st.items[0].id;
        st.items[0] = Item { id: 777, name: "swapped in".into(), ..Default::default() };
        assert!(st.get(first).is_none());
        assert_eq!(st.get(777).map(|i| i.name.as_str()), Some("swapped in"));
        st.get_mut_quiet(777).unwrap().name = "renamed".into();
        assert_eq!(st.get(777).map(|i| i.name.as_str()), Some("renamed"));
        check(&st);
    }

    #[test]
    fn view_fingerprint_follows_what_is_shown() {
        let mut it = Item { id: 5, kind: Kind::Torrent, name: "Show".into(), source: "magnet:?xt=urn:btih:x".into(), file_prio: vec![1, 1, 0], cookies: "secret=1".into(), ..Default::default() };
        let v = it.view();
        // What the window has always got: torrents don't show their magnet, cookies never go.
        assert_eq!(v["name"], "Show");
        assert_eq!(v["source"], "");
        assert_eq!(v["fileCount"], 3);
        assert_eq!(v["kind"], "torrent");
        assert_eq!(v["status"], "queued");
        assert_eq!(v["scanning"], serde_json::Value::Null);
        assert!(v.get("cookies").is_none() && v.get("filePrio").is_none());
        assert_eq!(v.as_object().unwrap().len(), 50);
        let h = it.view_hash();
        assert_eq!(h, it.view_hash());
        // Something not shown: same fingerprint. Something shown: a new one.
        it.cookies = "other".into();
        assert_eq!(h, it.view_hash());
        it.speed_down = 1000;
        assert_ne!(h, it.view_hash());
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("haul-un-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.zip"), b"x").unwrap();
        assert_eq!(unique_name(&dir, "a.zip", &[]), "a (1).zip");
        assert_eq!(unique_name(&dir, "b.zip", &["b.zip".into()]), "b (1).zip");
        assert_eq!(unique_name(&dir, "c", &[]), "c");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
