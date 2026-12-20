//! Autosort for what's already in the list: a one-time relabel into the newer categories
//! (Movies, Shows, Games), changing a download's category by hand, and the optional
//! "Move finished downloads into their category folders".

use crate::model::{self, Kind, Status};
use crate::{settings, sorter};
use std::path::{Path, PathBuf};

/// The category autosort would give an existing download, if it's more specific than the one
/// it has. Only broad categories are refined (a category picked by hand or by the user's own
/// rules is left alone).
fn better(it: &model::Item) -> Option<String> {
    if !matches!(it.category.as_str(), "Video" | "Archives" | "Software" | "Other" | "") {
        return None;
    }
    // yt-dlp downloads are clips and music, not films or episodes.
    if it.kind == Kind::Media {
        return None;
    }
    let rules = settings::with(|s| s.rules.clone());
    let main = if it.file_name.is_empty() { it.name.as_str() } else { it.file_name.as_str() };
    let base = if it.category.is_empty() { sorter::categorize(&rules, main, it.size, "") } else { it.category.clone() };
    let mut c = sorter::refine(&base, &[it.name.as_str(), main], &[], it.size);
    if c == "Other" {
        c = sorter::categorize_name(&rules, &it.name, it.size);
    }
    (c != it.category).then_some(c)
}

/// Once per install: sorts what's already in the list into the newer categories. Only the
/// labels change; files stay where they are.
pub fn relabel_once() {
    if settings::with(|s| s.autosorted) {
        return;
    }
    let n = model::with(|st| {
        let mut n = 0;
        for it in &mut st.items {
            if let Some(c) = better(it) {
                it.category = c;
                n += 1;
            }
        }
        n
    });
    if n > 0 {
        model::mark_dirty();
        crate::paths::log(format!("autosort: sorted {n} existing downloads into categories"));
    }
    settings::update(|s| s.autosorted = true);
}

/// Changing a download's category by hand. Its files aren't moved.
pub fn set_category(id: u64, category: &str) -> Result<(), String> {
    let category = category.trim();
    if category.is_empty() {
        return Err("Pick a category".into());
    }
    let view = model::with(|st| {
        st.get_mut(id).map(|i| {
            i.category = category.to_string();
            i.view()
        })
    })
    .ok_or("That download isn't there any more")?;
    model::mark_dirty();
    crate::engine::emit("items", vec![view]);
    Ok(())
}

#[derive(serde::Serialize, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct MoveReport {
    pub moved: u32,
    /// Already in the right folder.
    pub in_place: u32,
    /// Not moved: torrents (they keep seeding from where they are), downloads saved to a
    /// folder of your own, files that aren't there.
    pub skipped: u32,
    pub failed: Vec<String>,
}

fn same(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
    n(a) == n(b)
}

/// Where a finished download's folder should be: its place under the sorting folder it's in now
/// (the default folder or any category's folder), moved under its category's folder. None for
/// a download saved to a folder of the user's own.
pub fn target_dir(save_dir: &str, category: &str, s: &settings::Settings) -> Option<PathBuf> {
    let dir = PathBuf::from(save_dir);
    let mut roots: Vec<PathBuf> = s.folders.values().filter(|f| !f.trim().is_empty()).map(|f| PathBuf::from(crate::paths::expand_env(f))).collect();
    roots.push(PathBuf::from(crate::paths::expand_env(&s.download_dir)));
    // The longest root that contains it (Downloads\Video before Downloads).
    roots.sort_by_key(|r| std::cmp::Reverse(r.as_os_str().len()));
    let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_ascii_lowercase();
    let d = norm(&dir);
    let root = roots.iter().find(|r| {
        let r = norm(r);
        d == r || d.starts_with(&format!("{r}/"))
    })?;
    let rest = dir.strip_prefix(root).ok().map(Path::to_path_buf).or_else(|| {
        // Different letter case or slashes: take the same number of components off.
        let skip = root.components().count();
        Some(dir.components().skip(skip).collect())
    })?;
    let base = sorter::folder_for(s, category);
    Some(if rest.as_os_str().is_empty() { base } else { base.join(rest) })
}

fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p)?;
    }
    if to.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "a file with that name is already there"));
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        // Another drive: copy, then remove the original only once the copy is complete.
        Err(_) => {
            let n = std::fs::copy(from, to)?;
            if n != std::fs::metadata(from)?.len() {
                let _ = std::fs::remove_file(to);
                return Err(std::io::Error::other("the copy came out the wrong size"));
            }
            std::fs::remove_file(from)
        }
    }
}

/// Removes folders left empty by a move, up to (not including) `stop`.
fn prune(mut dir: PathBuf, stops: &[PathBuf]) {
    while !stops.iter().any(|s| same(s, &dir)) {
        if std::fs::remove_dir(&dir).is_err() {
            break; // not empty (or not ours)
        }
        match dir.parent() {
            Some(p) => dir = p.to_path_buf(),
            None => break,
        }
    }
}

/// "Move finished downloads into their category folders". Direct, debrid and video downloads
/// that are finished are moved; torrents stay put (they seed from where they are). Blocking.
pub fn move_to_folders() -> MoveReport {
    let s = settings::get();
    let mut report = MoveReport::default();
    if !s.sort_enabled {
        report.failed.push("Turn on “Sort into folders by category” first".into());
        return report;
    }
    let mut stops: Vec<PathBuf> = s.folders.values().map(|f| PathBuf::from(crate::paths::expand_env(f))).collect();
    stops.push(PathBuf::from(crate::paths::expand_env(&s.download_dir)));
    let items: Vec<model::Item> = model::with(|st| st.items.clone());
    for it in items {
        let movable = matches!(it.kind, Kind::Http | Kind::Media) && it.status == Status::Completed && !it.file_name.is_empty() && !it.held;
        if !movable || crate::verify::running(it.id).is_some() || crate::extract::running(it.id).is_some() {
            if it.status == Status::Completed || it.status == Status::Seeding {
                report.skipped += 1;
            }
            continue;
        }
        let Some(to_dir) = target_dir(&it.save_dir, &it.category, &s) else {
            report.skipped += 1;
            continue;
        };
        if same(&to_dir, Path::new(&it.save_dir)) {
            report.in_place += 1;
            continue;
        }
        let from = it.file_path();
        if !from.exists() {
            report.skipped += 1;
            continue;
        }
        let to = to_dir.join(&it.file_name);
        match move_file(&from, &to) {
            Ok(()) => {
                report.moved += 1;
                let view = model::with(|st| {
                    st.get_mut(it.id).map(|i| {
                        i.save_dir = to_dir.to_string_lossy().to_string();
                        i.view()
                    })
                });
                if let Some(v) = view {
                    crate::engine::emit("items", vec![v]);
                }
                if let Some(p) = from.parent() {
                    prune(p.to_path_buf(), &stops);
                }
            }
            Err(e) => report.failed.push(format!("{}: {e}", it.name)),
        }
    }
    model::mark_dirty();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_folders() {
        let mut s = settings::Settings { download_dir: "D:/DL".into(), sort_enabled: true, ..Default::default() };
        s.folders = [("Video", "D:/DL/Video"), ("Shows", "D:/DL/Shows"), ("Games", "E:/Games"), ("Archives", "D:/DL/Archives")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let t = |dir: &str, cat: &str| target_dir(dir, cat, &s).map(|p| p.to_string_lossy().replace('\\', "/"));
        // A season pack keeps its folders under the new category's folder.
        assert_eq!(t("D:/DL/Video/The Bear/S01", "Shows").as_deref(), Some("D:/DL/Shows/The Bear/S01"));
        assert_eq!(t("D:/DL/Archives", "Games").as_deref(), Some("E:/Games"));
        assert_eq!(t("D:/DL", "Games").as_deref(), Some("E:/Games"));
        // Already right.
        assert_eq!(t("E:/Games/GTA", "Games").as_deref(), Some("E:/Games/GTA"));
        // A folder of the user's own: left alone.
        assert_eq!(t("C:/Stuff", "Games"), None);
    }

    #[test]
    fn moves_files_and_tidies_up() {
        let d = std::env::temp_dir().join(format!("haul-autosort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a/sub")).unwrap();
        std::fs::write(d.join("a/sub/x.bin"), b"hello").unwrap();
        move_file(&d.join("a/sub/x.bin"), &d.join("b/sub/x.bin")).unwrap();
        assert_eq!(std::fs::read(d.join("b/sub/x.bin")).unwrap(), b"hello");
        prune(d.join("a/sub"), &[d.join("a")]);
        assert!(!d.join("a/sub").exists() && d.join("a").exists());
        // Never over an existing file.
        std::fs::write(d.join("y.bin"), b"1").unwrap();
        assert!(move_file(&d.join("y.bin"), &d.join("b/sub/x.bin")).is_err());
        assert_eq!(std::fs::read(d.join("b/sub/x.bin")).unwrap(), b"hello");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
