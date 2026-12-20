//! Picks a category (and so a folder) for a download from its file name, size and site.

use crate::settings::{Rule, Settings};
use std::path::PathBuf;

pub fn extension(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    // Multi-part archives and double extensions sort by what they really are.
    for double in ["tar.gz", "tar.bz2", "tar.xz", "tar.zst"] {
        if lower.ends_with(&format!(".{double}")) {
            return "gz".into();
        }
    }
    match lower.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && ext.len() <= 12 && !ext.contains(' ') => ext.to_string(),
        _ => String::new(),
    }
}

/// Host of a URL ("" for magnets and bad URLs).
pub fn site(source: &str) -> String {
    url::Url::parse(source).ok().and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase())).unwrap_or_default()
}

fn rule_matches(r: &Rule, ext: &str, size: u64, site: &str) -> bool {
    if !r.enabled {
        return false;
    }
    if !r.extensions.is_empty() && !r.extensions.iter().any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(ext)) {
        return false;
    }
    let mb = size as f64 / 1_048_576.0;
    // Size limits only apply once the size is known.
    if size > 0 {
        if r.min_size_mb > 0.0 && mb < r.min_size_mb {
            return false;
        }
        if r.max_size_mb > 0.0 && mb > r.max_size_mb {
            return false;
        }
    } else if r.min_size_mb > 0.0 {
        return false;
    }
    let want = r.site.trim().to_ascii_lowercase();
    if !want.is_empty() && !site.contains(&want) {
        return false;
    }
    // A rule with no conditions at all never matches (it would swallow everything).
    !(r.extensions.is_empty() && r.min_size_mb <= 0.0 && r.max_size_mb <= 0.0 && want.is_empty())
}

/// The category for a file. First matching rule wins; otherwise "Other". Then autosort makes
/// it more specific: a video becomes Shows or Movies, and a game repack packed as an archive or
/// installer becomes Games.
pub fn categorize(rules: &[Rule], name: &str, size: u64, source: &str) -> String {
    let ext = extension(name);
    let site = site(source);
    let by_rule = rules.iter().find(|r| rule_matches(r, &ext, size, &site)).map(|r| r.category.clone()).unwrap_or_else(|| "Other".into());
    refine(&by_rule, &[name], &[], size)
}

/// A torrent (or a debrid torrent): by its biggest file, with its own name and file list
/// helping autosort (a season pack is Shows, a FitGirl repack is Games).
pub fn categorize_torrent(rules: &[Rule], name: &str, files: &[(String, u64)], source: &str) -> String {
    let (main, size) = main_file(files.iter().map(|(p, sz)| (p.as_str(), *sz))).unwrap_or((name, 0));
    let ext = extension(main);
    let site = site(source);
    let by_rule = rules.iter().find(|r| rule_matches(r, &ext, size, &site)).map(|r| r.category.clone()).unwrap_or_else(|| "Other".into());
    let paths: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    refine(&by_rule, &[name, main], &paths, size)
}

/// Autosort for a name only (the debrid cloud library, where file lists aren't known).
pub fn categorize_name(rules: &[Rule], name: &str, size: u64) -> String {
    let c = categorize(rules, name, size, "");
    // A torrent name without an extension ("Show.S01.1080p.WEB-DL") still says what it is.
    if c == "Other" {
        if show_like(name) {
            return "Shows".into();
        }
        if movie_like(name) {
            return "Movies".into();
        }
    }
    c
}

/// Autosort applied over a rule's category. Only the built-in broad categories are refined; a
/// category from the user's own rules is kept as it is.
pub fn refine(category: &str, names: &[&str], files: &[&str], size: u64) -> String {
    match category {
        "Video" => {
            if names.iter().any(|n| show_like(n)) || files.iter().filter(|f| episode_like(f)).count() >= 2 {
                "Shows".into()
            } else if names.iter().any(|n| movie_like(n)) || size >= 700 * 1_048_576 {
                "Movies".into()
            } else {
                "Video".into()
            }
        }
        "Archives" | "Software" | "Other"
            if (names.iter().any(|n| game_like(n)) && !names.iter().any(|n| show_like(n) || movie_like(n))) || files.iter().any(|f| game_file(f)) =>
        {
            "Games".into()
        }
        _ => category.to_string(),
    }
}

fn words(name: &str) -> Vec<String> {
    name.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// S01E02, 1x02, "Season 2", "S01" + "complete", "Episode 5".
fn episode_like(name: &str) -> bool {
    let w = words(name);
    w.iter().any(|t| {
        let b = t.as_bytes();
        // s01e02 / s1e2 / s01e02e03
        if b.len() >= 4 && b[0] == b's' && b[1].is_ascii_digit() {
            if let Some(e) = t.find('e') {
                return t[1..e].chars().all(|c| c.is_ascii_digit()) && t.len() > e + 1 && t[e + 1..].chars().next().is_some_and(|c| c.is_ascii_digit());
            }
        }
        // 1x02
        if let Some((a, z)) = t.split_once('x') {
            return (1..=2).contains(&a.len()) && a.chars().all(|c| c.is_ascii_digit()) && z.len() == 2 && z.chars().all(|c| c.is_ascii_digit());
        }
        false
    }) || w.windows(2).any(|p| (p[0] == "episode" || p[0] == "ep") && p[1].chars().all(|c| c.is_ascii_digit()))
}

pub fn show_like(name: &str) -> bool {
    if episode_like(name) {
        return true;
    }
    let w = words(name);
    // "Season 2", "S01" (a season pack), "Complete Series"
    w.windows(2).any(|p| (p[0] == "season" || p[0] == "seasons") && p[1].chars().all(|c| c.is_ascii_digit()))
        || w.iter().any(|t| t.len() == 3 && t.starts_with('s') && t[1..].chars().all(|c| c.is_ascii_digit()))
        || w.windows(2).any(|p| p[0] == "complete" && p[1] == "series")
}

pub fn movie_like(name: &str) -> bool {
    let w = words(name);
    let year = w.iter().any(|t| t.len() == 4 && (t.starts_with("19") || t.starts_with("20")) && t.chars().all(|c| c.is_ascii_digit()));
    let tags = ["1080p", "2160p", "720p", "4k", "uhd", "bluray", "bdrip", "brrip", "webrip", "webdl", "web", "hdrip", "dvdrip", "remux", "hdr", "x264", "x265", "hevc", "h264", "h265", "imax", "yts", "yify"];
    year && w.iter().any(|t| tags.contains(&t.as_str()))
}

/// Release-group and repacker names that only ever mean PC games.
pub fn game_like(name: &str) -> bool {
    const GROUPS: &[&str] = &[
        "fitgirl", "dodi", "elamigos", "kaoskrew", "gog", "codex", "rune", "empress", "tenoke", "skidrow", "plaza", "razor1911",
        "steamrip", "insaneramzes", "darksiders", "flt", "goldberg", "anadius", "xatab", "chovka", "masquerade", "tinyrepacks", "repack",
    ];
    let w = words(name);
    let joined = w.join("");
    w.iter().any(|t| GROUPS.contains(&t.as_str())) || joined.contains("onlinefix") || joined.contains("fitgirl")
}

/// Files inside that give a game away: FitGirl's fg-01.bin parts, a repack's setup with data
/// parts, the "Verify BIN files" helper.
fn game_file(path: &str) -> bool {
    let f = path.rsplit(['/', '\\']).next().unwrap_or(path).to_ascii_lowercase();
    (f.starts_with("fg-") && f.ends_with(".bin")) || f.contains("verify bin files") || f.starts_with("fitgirl") || f == "quicksfv.exe"
}

/// Where a download goes: the category's folder when sorting is on, else the default folder.
pub fn folder_for(s: &Settings, category: &str) -> PathBuf {
    if s.sort_enabled {
        if let Some(f) = s.folders.get(category).filter(|f| !f.trim().is_empty()) {
            return PathBuf::from(crate::paths::expand_env(f));
        }
    }
    PathBuf::from(crate::paths::expand_env(&s.download_dir))
}

/// For a torrent, sort by its biggest file (a movie with subtitles is a Video).
pub fn main_file<'a>(files: impl Iterator<Item = (&'a str, u64)>) -> Option<(&'a str, u64)> {
    files.max_by_key(|(_, s)| *s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::default_rules;

    #[test]
    fn categories() {
        let r = default_rules();
        assert_eq!(categorize(&r, "Movie.2024.1080p.WEB-DL.mkv", 0, ""), "Movies");
        assert_eq!(categorize(&r, "clip.mp4", 10, ""), "Video");
        assert_eq!(categorize(&r, "The.Bear.S03E04.mkv", 0, ""), "Shows");
        assert_eq!(categorize(&r, "song.FLAC", 0, ""), "Music");
        assert_eq!(categorize(&r, "setup.exe", 0, ""), "Software");
        assert_eq!(categorize(&r, "x.tar.gz", 0, ""), "Archives");
        assert_eq!(categorize(&r, "notes", 0, ""), "Other");
    }

    #[test]
    fn autosort() {
        let r = default_rules();
        let f = |v: &[(&str, u64)]| v.iter().map(|(p, s)| (p.to_string(), *s)).collect::<Vec<_>>();
        // Shows: episodes, season packs, 1x02.
        assert_eq!(categorize_torrent(&r, "The.Last.of.Us.S02.2160p.WEB-DL", &f(&[("S02/e1.mkv", 4_000_000_000), ("S02/e2.mkv", 3_900_000_000)]), ""), "Shows");
        assert_eq!(categorize_torrent(&r, "Show", &f(&[("Show 1x01.mkv", 900_000_000), ("Show 1x02.mkv", 900_000_000)]), ""), "Shows");
        assert_eq!(categorize_name(&r, "Severance Season 2 Complete 1080p", 0), "Shows");
        // Movies: one big video, or a year plus a quality tag.
        assert_eq!(categorize_torrent(&r, "Dune.Part.Two.2024.2160p.UHD.BluRay", &f(&[("Dune.Part.Two.2024.mkv", 60_000_000_000), ("Sample/s.mkv", 50_000_000)]), ""), "Movies");
        assert_eq!(categorize_name(&r, "Oppenheimer (2023) [1080p] [YTS.MX]", 0), "Movies");
        assert_eq!(categorize_name(&r, "Heat.1995.REPACK.1080p.BluRay", 0), "Movies");
        // Games: repacks as archives or installers, FitGirl's parts.
        assert_eq!(categorize(&r, "GTA.6.Recomp-InsaneRamZes.rar", 147_000_000_000, ""), "Games");
        assert_eq!(categorize_torrent(&r, "Elden Ring [FitGirl Repack]", &f(&[("setup.exe", 5_000_000), ("fg-01.bin", 4_000_000_000), ("fg-02.bin", 4_000_000_000)]), ""), "Games");
        assert_eq!(categorize_torrent(&r, "Some Game", &f(&[("Verify BIN files before installation.bat", 100), ("data.bin", 9_000_000_000)]), ""), "Games");
        assert_eq!(categorize(&r, "Cyberpunk.2077-GOG.zip", 0, ""), "Games");
        // Not games: ordinary archives and programs.
        assert_eq!(categorize(&r, "photos-2024.zip", 0, ""), "Archives");
        assert_eq!(categorize(&r, "VSCodeSetup.exe", 0, ""), "Software");
        // The user's own rules are kept as they are.
        let mine = vec![Rule { category: "Anime".into(), extensions: vec!["mkv".into()], ..Default::default() }];
        assert_eq!(categorize(&mine, "Frieren.S01E05.mkv", 0, ""), "Anime");
    }

    #[test]
    fn site_and_size_rules() {
        let mut r = vec![Rule { category: "Games".into(), site: "itch.io".into(), ..Default::default() }];
        r.extend(default_rules());
        assert_eq!(categorize(&r, "game.zip", 10, "https://cdn.itch.io/x/game.zip"), "Games");
        assert_eq!(categorize(&r, "game.zip", 10, "https://example.com/game.zip"), "Archives");
        let big = vec![Rule { category: "Video".into(), extensions: vec!["zip".into()], min_size_mb: 1000.0, ..Default::default() }];
        assert_eq!(categorize(&big, "a.zip", 2_000 * 1_048_576, ""), "Movies");
        assert_eq!(categorize(&big, "a.zip", 2 * 1_048_576, ""), "Other");
        assert_eq!(categorize(&[Rule::default()], "a.zip", 1, ""), "Other");
    }
}
