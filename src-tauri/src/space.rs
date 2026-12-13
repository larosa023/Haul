//! Free-space checks: a download that won't fit on its drive isn't started (it's paused with
//! a note saying how much room it needs), and the add window warns ahead of time, including
//! when there won't be room to extract an archive afterwards.

use std::path::{Path, PathBuf};

/// Always left free, so Windows and other programs keep working.
pub const MARGIN: u64 = 1 << 30;

/// Free bytes on the drive of `path` (or of its nearest existing parent folder).
pub fn free(path: &Path) -> Option<u64> {
    let mut p: PathBuf = path.to_path_buf();
    while !p.exists() {
        p = p.parent()?.to_path_buf();
    }
    fs4::available_space(&p).ok()
}

pub fn human(n: u64) -> String {
    let gb = n as f64 / (1u64 << 30) as f64;
    if gb >= 1.0 { format!("{gb:.1} GB") } else { format!("{:.0} MB", n as f64 / (1u64 << 20) as f64) }
}

/// Why a download can't start for lack of space, if it can't. `left` is what's still to come
/// (files are written sparsely, so what's already there takes no extra room).
pub fn problem(dir: &Path, left: u64) -> Option<String> {
    if left == 0 {
        return None;
    }
    let free = free(dir)?;
    (left + MARGIN > free).then(|| format!("Not enough space: needs {} more, {} free on the drive", human(left + MARGIN - free.min(left + MARGIN)), human(free)))
}

#[derive(serde::Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub free: u64,
    /// The download itself fits.
    pub fits: bool,
    /// There's room to extract it afterwards too (always true for non-archives).
    pub extract_fits: bool,
    /// Extracting will only fit in place (freeing the archive as it goes).
    pub in_place_needed: bool,
}

/// What the add window shows: will `size` fit in `dir`, and (for archives Haul will extract)
/// will its files fit too. Extracted size is guessed as the archive's size, since most large
/// archives (games, video) hardly compress.
pub fn forecast(dir: &Path, size: u64, archive: bool, auto_extract: bool, in_place: bool) -> Option<Forecast> {
    Some(forecast_with(free(dir)?, size, archive, auto_extract, in_place))
}

fn forecast_with(free: u64, size: u64, archive: bool, auto_extract: bool, in_place: bool) -> Forecast {
    let fits = size + MARGIN <= free;
    let extracting = archive && auto_extract && size > 0;
    let both = size * 2 + MARGIN <= free;
    Forecast {
        free,
        fits,
        extract_fits: !extracting || both || (in_place && fits),
        in_place_needed: extracting && !both && in_place && fits,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_space() {
        let dir = std::env::temp_dir();
        let free = free(&dir).unwrap();
        assert!(free > 0);
        // A missing folder is checked on its nearest existing parent.
        assert_eq!(super::free(&dir.join("no/such/folder")).map(|f| f > 0), Some(true));
        assert!(problem(&dir, 1 << 20).is_none() || free < MARGIN + (1 << 20));
        let msg = problem(&dir, free * 4).unwrap();
        assert!(msg.starts_with("Not enough space"), "{msg}");
        assert!(problem(&dir, 0).is_none());
        // The rules, on a pretend 30 GB of free space (this machine's own free space changes).
        const GB: u64 = 1 << 30;
        let f = forecast_with(30 * GB, 20 * GB, true, true, true);
        assert!(f.fits && f.extract_fits && f.in_place_needed, "{f:?}");
        let f = forecast_with(30 * GB, 20 * GB, true, true, false);
        assert!(f.fits && !f.extract_fits, "{f:?}");
        let f = forecast_with(30 * GB, 20 * GB, false, true, false);
        assert!(f.extract_fits && !f.in_place_needed);
        let f = forecast_with(30 * GB, 10 * GB, true, true, false);
        assert!(f.fits && f.extract_fits && !f.in_place_needed);
        assert!(!forecast_with(30 * GB, 40 * GB, false, false, false).fits);
    }
}
