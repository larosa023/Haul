//! What you already have, and where your space goes.
//!
//! - "Already have it": a search result, a torrent being added or a cloud file is matched
//!   against your list (on this PC, downloading, kept in the cloud) and your debrid cloud, by
//!   info hash first, then by name. A different upload of the same title (another repack, another
//!   quality) is reported as "another version".
//! - Storage: the drives Haul saves to, how much each category of finished downloads takes, and
//!   what's safe to clean (archives already extracted, duplicate copies, entries whose files are
//!   gone).

use crate::model::{self, Item, Kind, Status};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// ---------------------------------------------------------------------------------------------
// Matching names and hashes

/// A torrent's info hash from a magnet link (hex or base32) or a bare hash, as lowercase hex.
pub fn hash_of(s: &str) -> Option<String> {
    let l = s.trim();
    let h = match l.to_ascii_lowercase().find("btih:") {
        Some(i) => l[i + 5..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>(),
        None => l.to_string(),
    };
    if h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(h.to_ascii_lowercase());
    }
    if h.len() == 32 {
        // base32 → 20 bytes
        let mut bits = 0u64;
        let mut n = 0;
        let mut out = Vec::with_capacity(20);
        for c in h.to_ascii_uppercase().chars() {
            let v = match c {
                'A'..='Z' => c as u64 - 'A' as u64,
                '2'..='7' => c as u64 - '2' as u64 + 26,
                _ => return None,
            };
            bits = (bits << 5) | v;
            n += 5;
            if n >= 8 {
                n -= 8;
                out.push((bits >> n) as u8);
                bits &= (1 << n) - 1;
            }
        }
        if out.len() == 20 {
            return Some(out.iter().map(|b| format!("{b:02x}")).collect());
        }
    }
    None
}

fn words(name: &str) -> Vec<String> {
    // Drop a file extension (".mkv", ".rar"), keep everything else as words.
    let stem = match name.rsplit_once('.') {
        Some((a, ext)) if (2..=4).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) && !ext.chars().all(|c| c.is_ascii_digit()) => a,
        _ => name,
    };
    stem.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The exact name, ignoring case, punctuation and the file extension.
pub fn name_key(name: &str) -> String {
    words(name).join(" ")
}

/// The title: the words before tags like [FitGirl Repack], -RUNE, 1080p, BluRay or a version
/// number. Episode markers are kept, so S01E01 and S01E02 are different titles.
pub fn title_key(name: &str) -> String {
    const TAGS: &[&str] = &[
        "repack", "fitgirl", "dodi", "elamigos", "kaoskrew", "gog", "codex", "rune", "empress", "tenoke", "skidrow", "plaza", "razor1911",
        "steamrip", "insaneramzes", "flt", "goldberg", "anadius", "xatab", "chovka", "multi", "1080p", "2160p", "720p", "480p", "4k",
        "uhd", "hdr", "bluray", "bdrip", "brrip", "webrip", "webdl", "web", "hdrip", "dvdrip", "remux", "x264", "x265", "hevc", "h264",
        "h265", "aac", "dts", "proper", "complete", "deluxe", "edition", "goty", "update", "build", "incl", "dlc", "dlcs", "yts", "yify",
        "rarbg", "eztv", "mp4", "mkv",
    ];
    let mut out: Vec<String> = Vec::new();
    // Text in brackets is tags ("[FitGirl Repack]", "(2023)") except a year, which helps.
    let mut clean = String::new();
    let mut depth = 0;
    for c in name.chars() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth = (depth - 1).max(0),
            _ if depth == 0 => clean.push(c),
            _ => {}
        }
    }
    for w in words(&clean) {
        let version = w.starts_with('v') && w.len() > 1 && w[1..].chars().all(|c| c.is_ascii_digit());
        if TAGS.contains(&w.as_str()) || version {
            break;
        }
        out.push(w);
    }
    out.join(" ")
}

#[derive(Deserialize)]
pub struct Probe {
    #[serde(default)]
    pub name: String,
    /// A magnet link or info hash, if known.
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub size: u64,
    /// Don't report this download itself (the one being added).
    #[serde(default)]
    pub except: Option<u64>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Have {
    /// "same": this very torrent or file. "similar": another version of the same title.
    pub level: &'static str,
    /// "pc", "cloud", "downloading", "list".
    pub place: &'static str,
    /// What to show: "On this PC", "In your Real-Debrid cloud", "Downloading"…
    pub label: String,
    /// The name of what you have.
    pub name: String,
    /// It, in Haul's list (None: only in the debrid account).
    pub id: Option<u64>,
}

struct Known {
    name_key: String,
    title_key: String,
    hash: String,
    size: u64,
    place: &'static str,
    label: String,
    name: String,
    id: Option<u64>,
}

fn on_disk(it: &Item) -> bool {
    match it.kind {
        Kind::Http | Kind::Media => !it.file_name.is_empty() && it.file_path().exists(),
        Kind::Torrent => Path::new(&it.save_dir).join(&it.name).exists() || Path::new(&it.save_dir).exists() && it.done > 0,
        Kind::Debrid => false,
    }
}

fn place_of(it: &Item) -> Option<(&'static str, String)> {
    let svc = crate::debrid::name();
    if it.cloud_only {
        return Some(("cloud", format!("In your {svc} cloud")));
    }
    match it.status {
        Status::Completed | Status::Seeding => on_disk(it).then(|| ("pc", "On this PC".to_string())),
        Status::Error => None,
        Status::Paused => Some(("list", "In your list (paused)".into())),
        _ => Some(("downloading", "Downloading".into())),
    }
}

/// The debrid cloud, cached for a few minutes (refreshed in the background).
struct CloudCache {
    at: std::time::Instant,
    items: Vec<crate::debrid::CloudItem>,
    loading: bool,
}

static CLOUD: OnceLock<Mutex<Option<CloudCache>>> = OnceLock::new();

fn cloud_snapshot() -> Vec<crate::debrid::CloudItem> {
    if !crate::debrid::active() {
        return Vec::new();
    }
    let cell = CLOUD.get_or_init(|| Mutex::new(None));
    let mut g = cell.lock();
    let stale = g.as_ref().is_none_or(|c| c.at.elapsed() > std::time::Duration::from_secs(300));
    if stale && !g.as_ref().is_some_and(|c| c.loading) {
        match g.as_mut() {
            Some(c) => c.loading = true,
            None => *g = Some(CloudCache { at: std::time::Instant::now(), items: Vec::new(), loading: true }),
        }
        tauri::async_runtime::spawn(async {
            let got = crate::debrid::list().await;
            let mut g = CLOUD.get_or_init(|| Mutex::new(None)).lock();
            if let Some(c) = g.as_mut() {
                c.loading = false;
                if let Ok(items) = got {
                    c.items = items;
                    c.at = std::time::Instant::now();
                }
            }
        });
    }
    g.as_ref().map(|c| c.items.clone()).unwrap_or_default()
}

/// Forgets the cached cloud list (after adding or removing something there).
pub fn cloud_changed() {
    if let Some(c) = CLOUD.get() {
        if let Some(c) = c.lock().as_mut() {
            c.at = std::time::Instant::now() - std::time::Duration::from_secs(3600);
        }
    }
}

fn known() -> Vec<Known> {
    let mut out: Vec<Known> = Vec::new();
    let items: Vec<Item> = model::with(|st| st.items.clone());
    let mut debrid_ids = HashSet::new();
    for it in &items {
        if !it.debrid_id.is_empty() {
            debrid_ids.insert(it.debrid_id.clone());
        }
        let Some((place, label)) = place_of(it) else { continue };
        let name = if it.name.is_empty() { it.file_name.clone() } else { it.name.clone() };
        out.push(Known {
            name_key: name_key(&name),
            title_key: title_key(&name),
            hash: hash_of(&it.info_hash).or_else(|| hash_of(&it.source)).unwrap_or_default(),
            size: it.size,
            place,
            label,
            name,
            id: Some(it.id),
        });
    }
    let svc = crate::debrid::name();
    for c in cloud_snapshot() {
        if debrid_ids.contains(&c.id) || c.status == "error" {
            continue;
        }
        out.push(Known {
            name_key: name_key(&c.name),
            title_key: title_key(&c.name),
            hash: hash_of(&c.hash).unwrap_or_default(),
            size: c.size,
            place: "cloud",
            label: format!("In your {svc} cloud"),
            name: c.name.clone(),
            id: None,
        });
    }
    out
}

fn rank(place: &str) -> u8 {
    match place {
        "pc" => 0,
        "cloud" => 1,
        "downloading" => 2,
        _ => 3,
    }
}

fn check_with(known: &[Known], p: &Probe) -> Option<Have> {
    let hash = hash_of(&p.hash);
    let nk = name_key(&p.name);
    let tk = title_key(&p.name);
    let mut best: Option<(u8, &Known, &'static str)> = None;
    for k in known {
        if p.except.is_some() && k.id == p.except {
            continue;
        }
        let same = (hash.is_some() && hash.as_deref() == Some(k.hash.as_str()))
            || (!nk.is_empty() && nk == k.name_key && (p.size == 0 || k.size == 0 || p.size.abs_diff(k.size) <= p.size / 50));
        // A title alone needs to be specific enough not to match unrelated things.
        let similar = !same && tk.len() >= 6 && tk.contains(' ') == k.title_key.contains(' ') && tk == k.title_key;
        if !same && !similar {
            continue;
        }
        let level = if same { "same" } else { "similar" };
        let score = if same { 0 } else { 10 } + rank(k.place);
        if best.as_ref().is_none_or(|(s, _, _)| score < *s) {
            best = Some((score, k, level));
        }
    }
    best.map(|(_, k, level)| Have { level, place: k.place, label: k.label.clone(), name: k.name.clone(), id: k.id })
}

/// For each probe, what you already have that matches it, if anything.
pub fn check(probes: &[Probe]) -> Vec<Option<Have>> {
    let known = known();
    probes.iter().map(|p| check_with(&known, p)).collect()
}

// ---------------------------------------------------------------------------------------------
// Storage

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Drive {
    /// "C:\" (or "/" elsewhere).
    pub root: String,
    pub total: u64,
    pub free: u64,
    /// Haul's finished downloads on it.
    pub haul: u64,
    /// The folders Haul saves to on it ("Downloads", "Games"…).
    pub folders: Vec<String>,
}

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct CategoryUse {
    pub name: String,
    pub bytes: u64,
    pub count: u32,
}

#[derive(Serialize, Debug, Default, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: u64,
    pub name: String,
    pub bytes: u64,
    pub category: String,
    /// Details: which archive files, which copy is kept…
    pub note: String,
}

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DupGroup {
    pub name: String,
    /// The copy that's kept (the oldest).
    pub keep: Entry,
    pub extra: Vec<Entry>,
}

#[derive(Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub drives: Vec<Drive>,
    pub categories: Vec<CategoryUse>,
    pub total: u64,
    pub biggest: Vec<Entry>,
    /// Archives already extracted, still taking space.
    pub archives: Vec<Entry>,
    pub duplicates: Vec<DupGroup>,
    /// Finished downloads whose files aren't there any more.
    pub missing: Vec<Entry>,
    /// Kept in the debrid cloud only (no space here).
    pub cloud: u64,
    pub cloud_count: u32,
}

fn len(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// What a finished download takes on disk now (0 if its files are gone).
fn used(it: &Item) -> u64 {
    match it.kind {
        Kind::Http | Kind::Media => {
            if it.file_name.is_empty() {
                0
            } else {
                len(&it.file_path())
            }
        }
        Kind::Torrent => {
            let files = crate::torrent::files(&it.info_hash);
            if files.is_empty() {
                // The engine hasn't listed it (yet): go by what Haul knows.
                let p = Path::new(&it.save_dir).join(&it.name);
                return if p.exists() { if p.is_file() { len(&p) } else { it.done } } else { 0 };
            }
            files
                .iter()
                .enumerate()
                .filter(|(i, _)| it.file_prio.get(*i).copied().unwrap_or(1) > 0)
                .map(|(_, (p, _))| len(&Path::new(&it.save_dir).join(p)))
                .sum()
        }
        Kind::Debrid => 0,
    }
}

/// The archive files (with all their parts) of a direct or debrid download that were already
/// extracted, if what came out is still there.
pub fn extracted_archives(it: &Item) -> Vec<PathBuf> {
    if !matches!(it.kind, Kind::Http | Kind::Media) || it.extracted_parts.is_empty() || it.status != Status::Completed {
        return Vec::new();
    }
    let dir = PathBuf::from(&it.save_dir);
    let mut out = Vec::new();
    for name in &it.extracted_parts {
        let first = dir.join(name);
        let Ok((vols, stem)) = crate::extract::parts(&first) else { continue };
        let vols: Vec<PathBuf> = vols.into_iter().filter(|v| v.exists()).collect();
        if vols.is_empty() {
            continue;
        }
        // What came out: recorded since 0.15; for older ones, the folder named after it.
        let came_out = if it.extracted_to.is_empty() { dir.join(&stem).exists() } else { it.extracted_to.iter().any(|p| Path::new(p).exists()) };
        if came_out {
            out.extend(vols);
        }
    }
    out.sort();
    out.dedup();
    out
}

fn drive_root(p: &Path) -> PathBuf {
    let mut root = PathBuf::new();
    if let Some(c) = p.components().next() {
        root.push(c.as_os_str());
    }
    #[cfg(windows)]
    root.push("\\");
    if root.as_os_str().is_empty() {
        root.push("/");
    }
    root
}

pub fn report() -> Report {
    let s = crate::settings::get();
    let items: Vec<Item> = model::with(|st| st.items.clone());
    let mut r = Report::default();

    let mut cats: BTreeMap<String, (u64, u32)> = BTreeMap::new();
    let mut per_drive: HashMap<PathBuf, u64> = HashMap::new();
    let mut all: Vec<Entry> = Vec::new();
    // Duplicates: by hash, or by name and size.
    let mut groups: HashMap<String, Vec<(Item, u64)>> = HashMap::new();
    for it in &items {
        if it.cloud_only {
            r.cloud += it.size;
            r.cloud_count += 1;
            continue;
        }
        if !matches!(it.status, Status::Completed | Status::Seeding) || it.kind == Kind::Debrid {
            continue;
        }
        let b = used(it);
        if b == 0 {
            r.missing.push(Entry { id: it.id, name: it.name.clone(), bytes: it.size, category: it.category.clone(), note: it.save_dir.clone() });
            continue;
        }
        r.total += b;
        let c = cats.entry(if it.category.is_empty() { "Other".into() } else { it.category.clone() }).or_default();
        c.0 += b;
        c.1 += 1;
        *per_drive.entry(drive_root(Path::new(&it.save_dir))).or_default() += b;
        all.push(Entry { id: it.id, name: it.name.clone(), bytes: b, category: it.category.clone(), note: String::new() });

        let arch = extracted_archives(it);
        if !arch.is_empty() {
            let bytes: u64 = arch.iter().map(|p| len(p)).sum();
            let names: Vec<String> = arch.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).collect();
            let note = if names.len() == 1 { names[0].clone() } else { format!("{} and {} more parts", names[0], names.len() - 1) };
            r.archives.push(Entry { id: it.id, name: it.name.clone(), bytes, category: it.category.clone(), note });
        }

        let key = match hash_of(&it.info_hash).filter(|_| it.kind == Kind::Torrent) {
            Some(h) => format!("h:{h}"),
            None => format!("n:{}:{}", name_key(if it.file_name.is_empty() { &it.name } else { &it.file_name }), b),
        };
        groups.entry(key).or_default().push((it.clone(), b));
    }
    for (_, mut g) in groups {
        if g.len() < 2 {
            continue;
        }
        // The copy added first stays; a different folder is what makes the others extra copies.
        g.sort_by_key(|(i, _)| (i.added, i.id));
        let (k, kb) = &g[0];
        let keep_path = engine_path(k);
        let extra: Vec<Entry> = g[1..]
            .iter()
            .filter(|(i, _)| engine_path(i) != keep_path)
            .map(|(i, b)| Entry { id: i.id, name: i.name.clone(), bytes: *b, category: i.category.clone(), note: i.save_dir.clone() })
            .collect();
        if !extra.is_empty() {
            r.duplicates.push(DupGroup { name: k.name.clone(), keep: Entry { id: k.id, name: k.name.clone(), bytes: *kb, category: k.category.clone(), note: k.save_dir.clone() }, extra });
        }
    }
    r.duplicates.sort_by_key(|g| std::cmp::Reverse(g.extra.iter().map(|e| e.bytes).sum::<u64>()));
    r.archives.sort_by_key(|e| std::cmp::Reverse(e.bytes));
    all.sort_by_key(|e| std::cmp::Reverse(e.bytes));
    all.truncate(10);
    r.biggest = all;
    r.categories = cats.into_iter().map(|(name, (bytes, count))| CategoryUse { name, bytes, count }).collect();
    r.categories.sort_by_key(|c| std::cmp::Reverse(c.bytes));

    // The drives Haul saves to.
    let mut folders: Vec<PathBuf> = vec![PathBuf::from(crate::paths::expand_env(&s.download_dir))];
    if s.sort_enabled {
        folders.extend(s.folders.values().filter(|f| !f.trim().is_empty()).map(|f| PathBuf::from(crate::paths::expand_env(f))));
    }
    folders.extend(per_drive.keys().cloned());
    let mut drives: BTreeMap<PathBuf, Drive> = BTreeMap::new();
    for f in folders {
        let root = drive_root(&f);
        if drives.contains_key(&root) && f == root {
            continue;
        }
        let d = drives.entry(root.clone()).or_insert_with(|| {
            let probe = if root.exists() { root.clone() } else { f.clone() };
            Drive {
                root: root.to_string_lossy().to_string(),
                total: fs4::total_space(&probe).unwrap_or(0),
                free: crate::space::free(&probe).unwrap_or(0),
                haul: per_drive.get(&root).copied().unwrap_or(0),
                folders: Vec::new(),
            }
        });
        if f != root {
            let label = f.to_string_lossy().to_string();
            if !d.folders.contains(&label) {
                d.folders.push(label);
            }
        }
    }
    r.drives = drives.into_values().filter(|d| d.total > 0).collect();
    r
}

fn engine_path(it: &Item) -> PathBuf {
    match it.kind {
        Kind::Http | Kind::Media => it.file_path(),
        _ => Path::new(&it.save_dir).join(&it.name),
    }
}

/// Deletes extracted archives (what came out stays). Only direct and debrid downloads, and only
/// files Storage lists. Returns the bytes freed.
pub fn delete_archives(ids: &[u64]) -> (u64, Vec<String>) {
    let mut freed = 0;
    let mut failed = Vec::new();
    for id in ids {
        let Some(it) = model::with(|st| st.get(*id).cloned()) else { continue };
        for p in extracted_archives(&it) {
            let b = len(&p);
            match std::fs::remove_file(&p) {
                Ok(()) => freed += b,
                Err(e) => failed.push(format!("{}: {e}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
            }
        }
    }
    model::mark_dirty();
    (freed, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes() {
        let hex = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        assert_eq!(hash_of(&format!("magnet:?xt=urn:btih:{}&dn=x", hex.to_uppercase())).as_deref(), Some(hex));
        // The same hash in base32.
        assert_eq!(hash_of("magnet:?xt=urn:btih:3WBFL3G4PSSV7MF37AJSHWDQMLNR63I4").as_deref(), Some(hex));
        assert_eq!(hash_of("not a hash"), None);
    }

    #[test]
    fn titles() {
        assert_eq!(title_key("ARMORED CORE VI [FitGirl Repack]"), "armored core vi");
        assert_eq!(title_key("Armored.Core.VI.Fires.of.Rubicon-RUNE"), "armored core vi fires of rubicon");
        assert_eq!(title_key("The Witcher 3 - Remastered v4.04 [DODI Repack]"), "the witcher 3 remastered");
        assert_eq!(title_key("Dune.Part.Two.2024.2160p.UHD.BluRay.x265"), "dune part two 2024");
        assert_eq!(title_key("Dune Part Two (2024) [1080p] [YTS.MX]"), "dune part two");
        assert_ne!(title_key("Severance.S02E01.1080p.WEB"), title_key("Severance.S02E02.1080p.WEB"));
        assert_eq!(name_key("Godzilla Minus Zero 1080.mkv"), "godzilla minus zero 1080");
    }

    fn k(name: &str, hash: &str, place: &'static str, id: u64) -> Known {
        Known { name_key: name_key(name), title_key: title_key(name), hash: hash.into(), size: 0, place, label: place.into(), name: name.into(), id: Some(id) }
    }

    #[test]
    fn matching() {
        let hex = "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c";
        let known = vec![k("BioShock Infinite - Legacy Edition [FitGirl Repack]", hex, "cloud", 1), k("The Witcher 3 - Remastered [FitGirl Repack]", "", "pc", 2)];
        let p = |name: &str, hash: &str| Probe { name: name.into(), hash: hash.into(), size: 0, except: None };
        // The very same torrent, by hash, whatever its name.
        let h = check_with(&known, &p("whatever", &format!("magnet:?xt=urn:btih:{hex}"))).unwrap();
        assert_eq!((h.level, h.place, h.id), ("same", "cloud", Some(1)));
        // Another upload of the same game.
        let h = check_with(&known, &p("The Witcher 3 - Remastered v4.04 [DODI Repack]", "")).unwrap();
        assert_eq!((h.level, h.place), ("similar", "pc"));
        // Unrelated, and itself.
        assert!(check_with(&known, &p("The Witcher 2", "")).is_none());
        assert!(check_with(&known, &Probe { except: Some(1), ..p("x", hex) }).is_none());
    }

    #[test]
    fn storage_report_and_cleanup() {
        let d = std::env::temp_dir().join(format!("haul-storage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::create_dir_all(d.join("b")).unwrap();
        // A game archive that was extracted (its folder is there), a duplicate copy, a missing one.
        std::fs::write(d.join("a/Game.zip"), vec![7u8; 5000]).unwrap();
        std::fs::create_dir_all(d.join("a/Game")).unwrap();
        std::fs::write(d.join("a/movie.mkv"), vec![1u8; 3000]).unwrap();
        std::fs::write(d.join("b/movie.mkv"), vec![1u8; 3000]).unwrap();
        let dir = |x: &str| d.join(x).to_string_lossy().to_string();
        let item = |name: &str, folder: &str, cat: &str, added: i64| Item {
            kind: Kind::Http,
            name: name.into(),
            file_name: name.into(),
            save_dir: dir(folder),
            category: cat.into(),
            status: Status::Completed,
            added,
            ..Default::default()
        };
        let ids = model::with(|st| {
            let game = st.insert(Item { extracted_parts: vec!["Game.zip".into()], extracted_to: vec![dir("a/Game")], ..item("Game.zip", "a", "Games", 1) });
            let m1 = st.insert(item("movie.mkv", "a", "Movies", 2));
            let m2 = st.insert(item("movie.mkv", "b", "Movies", 3));
            let gone = st.insert(item("gone.mkv", "a", "Movies", 4));
            [game, m1, m2, gone]
        });
        let r = report();
        let ours = |id: u64| ids.contains(&id);
        let arch: Vec<_> = r.archives.iter().filter(|e| ours(e.id)).collect();
        assert_eq!((arch.len(), arch[0].id, arch[0].bytes), (1, ids[0], 5000));
        let dup: Vec<_> = r.duplicates.iter().filter(|g| ours(g.keep.id)).collect();
        assert_eq!(dup.len(), 1);
        assert_eq!((dup[0].keep.id, dup[0].extra[0].id), (ids[1], ids[2]), "the first one added is kept");
        assert!(r.missing.iter().any(|e| e.id == ids[3]));
        assert!(r.categories.iter().any(|c| c.name == "Games" && c.bytes >= 5000));
        assert!(!r.drives.is_empty() && r.drives[0].total > 0);

        // Deleting the extracted archive keeps what came out.
        let (freed, failed) = delete_archives(&[ids[0]]);
        assert_eq!((freed, failed.len()), (5000, 0));
        assert!(!d.join("a/Game.zip").exists() && d.join("a/Game").exists());
        // An archive whose contents are gone is never offered.
        std::fs::write(d.join("a/Game.zip"), vec![7u8; 10]).unwrap();
        std::fs::remove_dir_all(d.join("a/Game")).unwrap();
        assert!(extracted_archives(&model::with(|st| st.get(ids[0]).cloned()).unwrap()).is_empty());

        model::with(|st| st.items.retain(|i| !ids.contains(&i.id)));
        std::fs::remove_dir_all(&d).unwrap();
    }
}

