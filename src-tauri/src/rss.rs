//! RSS auto-download: Haul follows torrent feeds and adds new items that match your rules,
//! like qBittorrent's RSS downloader. Feeds, rules and what each feed has shown are kept in
//! rss.json next to settings.json.
//!
//! Duplicate protection, in order: an item is looked at once (by its id in its feed); a title
//! already downloaded by any rule is skipped; "One copy of each episode" skips other releases
//! of an episode a rule already got (a REPACK / PROPER / v2 may replace it once); and a torrent
//! already in Haul is never added twice (by info hash).
//!
//! Items already in a feed when it's added are not downloaded on their own: rules act on what
//! arrives later. The rule editor's preview has "Download matches" for the ones already there.

use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

use crate::{engine, paths, settings};

/// Items kept per feed (the newest; ones still in the feed are always kept).
const KEEP_PER_FEED: usize = 300;
/// Minutes between checks when a feed doesn't say.
pub const DEFAULT_REFRESH: u32 = 30;
pub const MIN_REFRESH: u32 = 5;
/// More matches than this in one check is almost always a rule that's too loose.
const MAX_PER_CHECK: usize = 15;
/// Titles remembered for "already downloaded".
const KEEP_GOT: usize = 3000;
/// A failed download is tried again on the next checks, this many times in all.
const MAX_TRIES: u32 = 3;

// ---------------------------------------------------------------- data

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Feed {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    /// Minutes between checks; 0 = the default.
    pub refresh: u32,
    /// Unix seconds.
    pub last_check: i64,
    pub last_ok: i64,
    /// Why the last check failed ("" = it worked).
    pub error: String,
    /// Had its first look. Items already in a feed when it's added aren't auto-downloaded.
    pub primed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Rule {
    pub id: u64,
    pub name: String,
    pub enabled: bool,
    /// Feed ids this rule watches. Empty = every feed.
    pub feeds: Vec<u64>,
    /// Words that must all be in the title. `|` separates alternatives, "quotes" keep a phrase
    /// together, `*` and `?` are wildcards. Empty = anything.
    pub must: String,
    /// Any of these words (same syntax) rules an item out.
    pub must_not: String,
    /// `must` / `must_not` are regular expressions instead.
    pub regex: bool,
    /// Episodes to take, e.g. "S02", "S01E05-", "1x01-12; 2x03". Empty = any.
    pub episodes: String,
    /// One copy of each episode (the first release wins; a REPACK / PROPER may replace it once).
    pub smart: bool,
    /// MB; 0 = no limit. Items whose size the feed doesn't give pass.
    pub min_size_mb: f64,
    pub max_size_mb: f64,
    /// Haul category (and so its folder). Empty = sorted like any other download.
    pub category: String,
    /// Save here instead. Empty = the category's folder.
    pub folder: String,
    /// "settings" (follow Settings › Debrid), "always" or "never".
    pub debrid: String,
    /// Add it paused.
    pub paused: bool,
    /// Unix seconds of the last download, and how many in all.
    pub last_match: i64,
    pub matched: u32,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            enabled: true,
            feeds: vec![],
            must: String::new(),
            must_not: String::new(),
            regex: false,
            episodes: String::new(),
            smart: true,
            min_size_mb: 0.0,
            max_size_mb: 0.0,
            category: String::new(),
            folder: String::new(),
            debrid: "settings".into(),
            paused: false,
            last_match: 0,
            matched: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Article {
    pub feed: u64,
    /// The item's id in its feed (guid, else its link, else its title).
    pub key: String,
    pub title: String,
    /// What to download: a magnet link or a .torrent URL.
    pub link: String,
    /// A web page about it, if the feed gives one.
    pub page: String,
    /// Info hash (lowercase hex) when the feed gives it.
    pub hash: String,
    /// Bytes; 0 = unknown.
    pub size: u64,
    pub seeders: i64,
    /// Published (unix seconds; 0 = unknown).
    pub date: i64,
    /// When Haul first saw it.
    pub seen: i64,
    /// "" new, "old" (in the feed before it was added), "downloaded", "skipped", "failed".
    pub state: String,
    /// Which rule took it, or why not.
    pub note: String,
    /// The download's id in Haul.
    pub item: u64,
    pub tries: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Store {
    /// Rules download on their own. (Feeds are still checked while this is off.)
    pub enabled: bool,
    pub feeds: Vec<Feed>,
    pub rules: Vec<Rule>,
    pub articles: Vec<Article>,
    /// Per rule: episodes already downloaded ("smart" filter).
    pub episodes: BTreeMap<u64, BTreeSet<String>>,
    /// Titles downloaded by any rule (normalized), oldest first.
    pub got: Vec<String>,
    pub next_id: u64,
}

impl Default for Store {
    fn default() -> Self {
        Self { enabled: true, feeds: vec![], rules: vec![], articles: vec![], episodes: BTreeMap::new(), got: vec![], next_id: 1 }
    }
}

impl Store {
    fn new_id(&mut self) -> u64 {
        let used = self.feeds.iter().map(|f| f.id).chain(self.rules.iter().map(|r| r.id)).max().unwrap_or(0);
        self.next_id = self.next_id.max(used + 1);
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    fn feed(&self, id: u64) -> Option<&Feed> {
        self.feeds.iter().find(|f| f.id == id)
    }
    fn rule(&self, id: u64) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }
    fn article_mut(&mut self, feed: u64, key: &str) -> Option<&mut Article> {
        self.articles.iter_mut().find(|a| a.feed == feed && a.key == key)
    }
    fn has_got(&self, title: &str) -> bool {
        let n = normalize(title);
        !n.is_empty() && self.got.contains(&n)
    }
    fn add_got(&mut self, title: &str) {
        let n = normalize(title);
        if n.is_empty() || self.got.contains(&n) {
            return;
        }
        self.got.push(n);
        if self.got.len() > KEEP_GOT {
            let extra = self.got.len() - KEEP_GOT;
            self.got.drain(..extra);
        }
    }
}

// ---------------------------------------------------------------- storage

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
/// One check (and its downloads) at a time, so two never race on the same item.
static CHECKING: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn file() -> std::path::PathBuf {
    paths::get().data.join("rss.json")
}

fn cell() -> &'static Mutex<Store> {
    STORE.get_or_init(|| Mutex::new(std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()))
}

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    f(&mut cell().lock())
}

/// Changes the store, saves it and tells the UI.
fn update<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let (r, snapshot) = {
        let mut g = cell().lock();
        let r = f(&mut g);
        (r, g.clone())
    };
    if let Ok(b) = serde_json::to_vec_pretty(&snapshot) {
        let _ = paths::write_atomic(&file(), &b);
    }
    engine::emit("rss", view_of(&snapshot));
    r
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

// ---------------------------------------------------------------- feed parsing

/// One item of a feed, as read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub key: String,
    pub title: String,
    pub link: String,
    pub page: String,
    pub hash: String,
    pub size: u64,
    pub seeders: i64,
    pub date: i64,
}

pub struct ParsedFeed {
    pub title: String,
    pub items: Vec<Parsed>,
}

/// All the text inside a node (CDATA included), trimmed.
fn text_of(n: roxmltree::Node) -> String {
    let mut s = String::new();
    for d in n.descendants().filter(|d| d.is_text()) {
        s.push_str(d.text().unwrap_or(""));
    }
    s.trim().to_string()
}

fn is_torrent_url(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    let path = l.split(['?', '#']).next().unwrap_or("");
    path.ends_with(".torrent") || l.contains("/download") || l.contains("action=download") || l.contains("torrent_pass") || l.contains("passkey")
}

fn is_link(u: &str) -> bool {
    u.starts_with("magnet:") || u.starts_with("http://") || u.starts_with("https://")
}

/// "1.4 GiB", "700 MB", "1,234,567" → bytes.
pub fn parse_size(s: &str) -> u64 {
    let s = s.trim().replace(',', "");
    if let Ok(n) = s.parse::<u64>() {
        return n;
    }
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let Ok(n) = num.parse::<f64>() else { return 0 };
    let unit = unit.trim().to_ascii_lowercase();
    let mult: f64 = match unit.trim_end_matches("ytes").trim_end_matches('b').trim_end_matches('i') {
        "" => 1.0,
        "k" => 1024.0,
        "m" => 1_048_576.0,
        "g" => 1_073_741_824.0,
        "t" => 1_099_511_627_776.0,
        _ => return 0,
    };
    (n * mult) as u64
}

fn parse_date(s: &str) -> i64 {
    let s = s.trim();
    chrono::DateTime::parse_from_rfc2822(s)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(s))
        .map(|d| d.timestamp())
        // Some feeds write "GMT" / "UT" oddly or leave out the weekday; try once more without it.
        .or_else(|_| chrono::DateTime::parse_from_rfc2822(s.split_once(", ").map(|(_, r)| r).unwrap_or(s)).map(|d| d.timestamp()))
        .unwrap_or(0)
}

fn hash_from_magnet(m: &str) -> String {
    let lower = m.to_ascii_lowercase();
    let Some(p) = lower.find("urn:btih:") else { return String::new() };
    let h: String = lower[p + 9..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    if h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit()) {
        h
    } else {
        String::new()
    }
}

/// Reads RSS 2.0 or Atom, including Torznab, ezRSS (torrent:) and nyaa: extras.
pub fn parse_feed(xml: &str) -> Result<ParsedFeed, String> {
    let xml = xml.trim_start_matches('\u{feff}').trim_start();
    let doc = roxmltree::Document::parse_with_options(xml, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() })
        .map_err(|_| "That address didn't return an RSS or Atom feed".to_string())?;
    let root = doc.root_element();
    let root_name = root.tag_name().name();
    if !matches!(root_name, "rss" | "feed" | "RDF") {
        return Err("That address didn't return an RSS or Atom feed".into());
    }
    if let Some(err) = doc.descendants().find(|n| n.has_tag_name("error") && n.attribute("description").is_some()) {
        return Err(format!("The feed said: {}", err.attribute("description").unwrap_or("error")));
    }
    let title = root
        .descendants()
        .find(|n| n.tag_name().name() == "title" && n.parent().is_some_and(|p| matches!(p.tag_name().name(), "channel" | "feed")))
        .map(text_of)
        .unwrap_or_default();
    let mut items = Vec::new();
    for item in doc.descendants().filter(|n| n.is_element() && matches!(n.tag_name().name(), "item" | "entry")) {
        let kids: Vec<roxmltree::Node> = item.children().filter(|c| c.is_element()).collect();
        let child = |name: &str| kids.iter().find(|c| c.tag_name().name().eq_ignore_ascii_case(name)).map(|c| text_of(*c)).filter(|t| !t.is_empty());
        let attr = |name: &str| {
            kids.iter()
                .find(|c| c.tag_name().name() == "attr" && c.attribute("name").is_some_and(|n| n.eq_ignore_ascii_case(name)))
                .and_then(|c| c.attribute("value"))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let title = child("title").unwrap_or_default();
        // Atom: <link href> (rel=enclosure for the .torrent); RSS: <link>text</link>.
        let mut enclosure = String::new();
        // The enclosure says it's a .torrent (Torznab's "api?t=get&id=…" doesn't look like one).
        let mut enc_torrent = false;
        let mut link = String::new();
        for l in kids.iter().filter(|c| c.tag_name().name() == "link") {
            if let Some(href) = l.attribute("href") {
                let rel = l.attribute("rel").unwrap_or("alternate");
                let ty = l.attribute("type").unwrap_or("");
                if rel == "enclosure" || ty.contains("bittorrent") {
                    enclosure = href.trim().to_string();
                    enc_torrent = ty.contains("bittorrent");
                } else if link.is_empty() {
                    link = href.trim().to_string();
                }
            } else if link.is_empty() {
                link = text_of(*l);
            }
        }
        let mut enc_len = 0;
        if let Some(e) = kids.iter().find(|c| c.tag_name().name() == "enclosure") {
            if let Some(u) = e.attribute("url") {
                enclosure = u.trim().to_string();
                enc_torrent = e.attribute("type").is_some_and(|t| t.contains("bittorrent"));
            }
            enc_len = e.attribute("length").map(parse_size).unwrap_or(0);
        }
        let magnet = attr("magneturl")
            .or_else(|| child("magnetURI"))
            .or_else(|| child("magnetUri"))
            .filter(|m| m.starts_with("magnet:"))
            .or_else(|| Some(link.clone()).filter(|l| l.starts_with("magnet:")))
            .or_else(|| Some(enclosure.clone()).filter(|l| l.starts_with("magnet:")));
        let mut hash = attr("infohash")
            .or_else(|| child("infoHash"))
            .map(|h| h.to_ascii_lowercase())
            .filter(|h| h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit()))
            .unwrap_or_default();
        if hash.is_empty() {
            if let Some(m) = &magnet {
                hash = hash_from_magnet(m);
            }
        }
        // A .torrent file is best (private trackers need it, and it has the file list at once),
        // then a magnet, then whatever the link is.
        let torrent_url = Some(enclosure.clone())
            .filter(|e| enc_torrent && e.starts_with("http"))
            .or_else(|| [enclosure.as_str(), link.as_str()].into_iter().find(|u| u.starts_with("http") && is_torrent_url(u)).map(str::to_string));
        let download = torrent_url
            .or(magnet.clone())
            .or_else(|| Some(enclosure.clone()).filter(|e| is_link(e)))
            .or_else(|| (!hash.is_empty()).then(|| format!("magnet:?xt=urn:btih:{hash}&dn={}", percent_encoding::utf8_percent_encode(&title, percent_encoding::NON_ALPHANUMERIC))))
            .or_else(|| Some(link.clone()).filter(|l| is_link(l)))
            .unwrap_or_default();
        if download.is_empty() || title.is_empty() {
            continue;
        }
        let page = [child("comments").unwrap_or_default(), link.clone(), child("guid").unwrap_or_default(), child("id").unwrap_or_default()]
            .into_iter()
            .find(|u| u.starts_with("http") && *u != download && !is_torrent_url(u))
            .unwrap_or_default();
        let size = attr("size")
            .map(|s| parse_size(&s))
            .or_else(|| child("size").map(|s| parse_size(&s)))
            .or_else(|| child("contentLength").map(|s| parse_size(&s)))
            .filter(|s| *s > 0)
            .unwrap_or(enc_len);
        let seeders = attr("seeders").or_else(|| child("seeders")).and_then(|s| s.parse().ok()).unwrap_or(-1);
        let date = ["pubDate", "published", "updated", "date"].iter().find_map(|t| child(t)).map(|d| parse_date(&d)).unwrap_or(0);
        let key = child("guid").or_else(|| child("id")).unwrap_or_else(|| if download.is_empty() { title.clone() } else { download.clone() });
        items.push(Parsed { key, title, link: download, page, hash, size, seeders, date });
    }
    Ok(ParsedFeed { title, items })
}

// ---------------------------------------------------------------- matching

/// Lowercase words, punctuation and separators as single spaces: "Show.Name.S01E02.1080p-GRP"
/// and "[Group] Show Name - 02" compare by their words.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = true;
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            out.push(c);
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// A plain search term as a regex over normalized text: whole words, `*` / `?` wildcards.
fn term_regex(term: &str) -> Option<String> {
    let mut words = Vec::new();
    for w in term.split_whitespace() {
        let mut word = String::new();
        let mut piece = String::new();
        let flush = |piece: &mut String, word: &mut String| {
            let n = normalize(piece);
            word.push_str(&regex::escape(&n));
            piece.clear();
        };
        for c in w.chars() {
            match c {
                '*' => {
                    flush(&mut piece, &mut word);
                    word.push_str(r"\S*");
                }
                '?' => {
                    flush(&mut piece, &mut word);
                    word.push_str(r"\S");
                }
                _ => piece.push(c),
            }
        }
        flush(&mut piece, &mut word);
        if !word.is_empty() {
            words.push(word);
        }
    }
    if words.is_empty() {
        return None;
    }
    Some(format!(r"(?:^| ){}(?: |$)", words.join(" ")))
}

/// Splits "a b | "c d" e" into alternatives of terms (a phrase in quotes is one term).
fn parse_terms(s: &str) -> Vec<Vec<String>> {
    let mut alts = Vec::new();
    for alt in s.split('|') {
        let mut terms = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        for c in alt.chars() {
            match c {
                '"' => {
                    if !cur.trim().is_empty() {
                        terms.push(cur.trim().to_string());
                    }
                    cur.clear();
                    quoted = !quoted;
                }
                c if c.is_whitespace() && !quoted => {
                    if !cur.trim().is_empty() {
                        terms.push(cur.trim().to_string());
                    }
                    cur.clear();
                }
                c => cur.push(c),
            }
        }
        if !cur.trim().is_empty() {
            terms.push(cur.trim().to_string());
        }
        if !terms.is_empty() {
            alts.push(terms);
        }
    }
    alts
}

enum Pattern {
    /// Matches anything.
    Any,
    /// Plain: any alternative whose terms all match (over normalized text).
    Words(Vec<Vec<Regex>>),
    /// A regular expression over the title as it is.
    Regex(Regex),
}

impl Pattern {
    /// `any_word`: one matching word is enough (for "must not contain").
    fn new(src: &str, regex: bool, any_word: bool, what: &str) -> Result<Pattern, String> {
        if src.trim().is_empty() {
            return Ok(Pattern::Any);
        }
        if regex {
            return regex::RegexBuilder::new(src.trim())
                .case_insensitive(true)
                .size_limit(1 << 20)
                .build()
                .map(Pattern::Regex)
                .map_err(|e| format!("{what} isn't a valid regular expression: {}", e.to_string().lines().last().unwrap_or("")));
        }
        let mut alts = Vec::new();
        let parsed = parse_terms(src);
        let parsed: Vec<Vec<String>> = if any_word { parsed.into_iter().flatten().map(|t| vec![t]).collect() } else { parsed };
        for terms in parsed {
            let res: Vec<Regex> = terms.iter().filter_map(|t| term_regex(t)).filter_map(|r| Regex::new(&r).ok()).collect();
            if !res.is_empty() {
                alts.push(res);
            }
        }
        Ok(if alts.is_empty() { Pattern::Any } else { Pattern::Words(alts) })
    }

    fn is_any(&self) -> bool {
        matches!(self, Pattern::Any)
    }

    fn matches(&self, title: &str, norm: &str) -> bool {
        match self {
            Pattern::Any => true,
            Pattern::Words(alts) => alts.iter().any(|terms| terms.iter().all(|r| r.is_match(norm))),
            Pattern::Regex(r) => r.is_match(title),
        }
    }
}

/// Season and episode (or the date, for daily shows) read from a title.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Episode {
    pub season: u32,
    /// First and last episode (the same unless it's a double episode). 0 = a whole season.
    pub first: u32,
    pub last: u32,
    /// "2026-12-17" for a dated episode.
    pub date: String,
    /// REPACK / PROPER / v2: a fixed release of something already out.
    pub repack: bool,
}

impl Episode {
    /// What "one copy of each episode" remembers.
    pub fn key(&self) -> String {
        if !self.date.is_empty() {
            return format!("D{}", self.date);
        }
        if self.first == 0 {
            return format!("S{}", self.season);
        }
        if self.last > self.first {
            format!("S{}E{}-{}", self.season, self.first, self.last)
        } else {
            format!("S{}E{}", self.season, self.first)
        }
    }
    /// "S01E05", "S01E05-E06", "Season 2", "2026-12-17".
    pub fn label(&self) -> String {
        if !self.date.is_empty() {
            return self.date.clone();
        }
        if self.first == 0 {
            return format!("Season {}", self.season);
        }
        if self.last > self.first {
            format!("S{:02}E{:02}-E{:02}", self.season, self.first, self.last)
        } else {
            format!("S{:02}E{:02}", self.season, self.first)
        }
    }
}

struct EpisodeRes {
    sxe: Regex,
    nxn: Regex,
    date: Regex,
    anime: Regex,
    season: Regex,
    repack: Regex,
}

fn episode_res() -> &'static EpisodeRes {
    static R: OnceLock<EpisodeRes> = OnceLock::new();
    R.get_or_init(|| EpisodeRes {
        sxe: Regex::new(r"(?i)(?:^|[^a-z0-9])s(\d{1,3})[ ._]?e(\d{1,4})(?:[ ._-]{0,2}e(\d{1,4}))?(?:[^0-9]|$)").unwrap(),
        nxn: Regex::new(r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^0-9a-z]|$)").unwrap(),
        date: Regex::new(r"(?:^|[^0-9])((?:19|20)\d{2})[ ._-](\d{2})[ ._-](\d{2})(?:[^0-9]|$)").unwrap(),
        anime: Regex::new(r"(?i)\s[-–]\s(\d{1,4})(?:v(\d))?(?:\s|$|\[|\(|\.)").unwrap(),
        season: Regex::new(r"(?i)(?:^|[^a-z0-9])(?:s(\d{1,3})|season[ ._]?(\d{1,3}))(?:[^a-z0-9]|$)").unwrap(),
        repack: Regex::new(r"(?i)(?:^|[^a-z0-9])(repack|proper|rerip|real)(?:[^a-z0-9]|$)").unwrap(),
    })
}

/// Reads the episode from a title, if it names one.
pub fn episode(title: &str) -> Option<Episode> {
    let r = episode_res();
    let mut repack = r.repack.is_match(title);
    let num = |m: Option<regex::Match>| m.and_then(|m| m.as_str().parse::<u32>().ok());
    let mut ep = if let Some(c) = r.sxe.captures(title) {
        let (s, e) = (num(c.get(1))?, num(c.get(2))?);
        let last = num(c.get(3)).filter(|l| *l > e && *l - e < 10).unwrap_or(e);
        Episode { season: s, first: e, last, ..Default::default() }
    } else if let Some(c) = r.nxn.captures(title) {
        let (s, e) = (num(c.get(1))?, num(c.get(2))?);
        Episode { season: s, first: e, last: e, ..Default::default() }
    } else if let Some(c) = r.date.captures(title) {
        let (y, m, d) = (num(c.get(1))?, num(c.get(2))?, num(c.get(3))?);
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            return None;
        }
        Episode { date: format!("{y:04}-{m:02}-{d:02}"), ..Default::default() }
    } else if let Some(c) = r.anime.captures(title).filter(|c| {
        // " - 2024 " is a year, not episode 2024.
        let n = c.get(1).map(|m| m.as_str()).unwrap_or("");
        !(n.len() == 4 && (n.starts_with("19") || n.starts_with("20")))
    }) {
        let e = num(c.get(1))?;
        if c.get(2).and_then(|v| v.as_str().parse::<u32>().ok()).is_some_and(|v| v > 1) {
            repack = true;
        }
        // Absolute numbering: season 1 unless the title says otherwise.
        let s = r.season.captures(title).and_then(|c| num(c.get(1)).or(num(c.get(2)))).unwrap_or(1);
        Episode { season: s, first: e, last: e, ..Default::default() }
    } else if let Some(c) = r.season.captures(title) {
        let s = num(c.get(1)).or(num(c.get(2)))?;
        Episode { season: s, ..Default::default() }
    } else {
        return None;
    };
    ep.repack = repack;
    Some(ep)
}

/// One part of an episode filter: from (season, episode) to (season, episode), inclusive.
#[derive(Clone, Debug, PartialEq)]
struct EpRange {
    from: (u32, u32),
    /// None = no end.
    to: Option<(u32, u32)>,
}

/// "S02", "S02-", "S01E05", "S01E05-", "S01E05-S01E10", "1x05-10", "1x02; 8-15; 30-" (a bare
/// number takes the season before it).
fn parse_episodes(s: &str) -> Result<Vec<EpRange>, String> {
    let bad = |p: &str| format!("Episodes: \"{p}\" isn't understood. Try S02, S01E05-, S01E05-S01E10 or 1x01-12.");
    let point = Regex::new(r"(?i)^(?:s(\d{1,3})(?:\s*e(\d{1,4}))?|(\d{1,3})x(\d{1,4})?|e?(\d{1,4}))$").unwrap();
    let mut season = 1;
    let mut out = Vec::new();
    // Returns (season, Some(episode) | None for a whole season).
    let read = |p: &str, season: &mut u32| -> Option<(u32, Option<u32>)> {
        let c = point.captures(p.trim())?;
        let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        if let Some(s) = n(1).or(n(3)) {
            *season = s;
            Some((s, n(2).or(n(4))))
        } else {
            Some((*season, Some(n(5)?)))
        }
    };
    for part in s.split([';', ',']).map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (part, None),
        };
        let (s1, e1) = read(a, &mut season).ok_or_else(|| bad(part))?;
        let from = (s1, e1.unwrap_or(0));
        let to = match b {
            None => Some((s1, e1.unwrap_or(u32::MAX))),
            Some("") => None,
            Some(b) => {
                let (s2, e2) = read(b, &mut season).ok_or_else(|| bad(part))?;
                Some((s2, e2.unwrap_or(u32::MAX)))
            }
        };
        if to.is_some_and(|t| t < from) {
            return Err(bad(part));
        }
        out.push(EpRange { from, to });
    }
    Ok(out)
}

fn episode_wanted(ranges: &[EpRange], ep: &Episode) -> bool {
    if ep.first == 0 {
        // A season pack: wanted if any wanted episode is in that season.
        return ranges.iter().any(|r| r.from.0 <= ep.season && r.to.is_none_or(|t| t.0 >= ep.season));
    }
    let at = (ep.season, ep.first);
    ranges.iter().any(|r| r.from <= at && r.to.is_none_or(|t| at <= t))
}

/// A rule, ready to test titles.
pub struct Matcher {
    must: Pattern,
    must_not: Pattern,
    episodes: Vec<EpRange>,
    min: u64,
    max: u64,
    feeds: Vec<u64>,
}

impl Matcher {
    pub fn new(r: &Rule) -> Result<Matcher, String> {
        Ok(Matcher {
            must: Pattern::new(&r.must, r.regex, false, "Must contain")?,
            must_not: Pattern::new(&r.must_not, r.regex, true, "Must not contain")?,
            episodes: parse_episodes(&r.episodes)?,
            min: (r.min_size_mb.max(0.0) * 1_048_576.0) as u64,
            max: (r.max_size_mb.max(0.0) * 1_048_576.0) as u64,
            feeds: r.feeds.clone(),
        })
    }

    pub fn watches(&self, feed: u64) -> bool {
        self.feeds.is_empty() || self.feeds.contains(&feed)
    }

    /// Does the title (and size) fit? Err says why not, for the preview.
    pub fn test(&self, title: &str, size: u64) -> Result<Option<Episode>, &'static str> {
        let norm = normalize(title);
        if !self.must.matches(title, &norm) {
            return Err("words");
        }
        if !self.must_not.is_any() && self.must_not.matches(title, &norm) {
            return Err("excluded");
        }
        if size > 0 && ((self.min > 0 && size < self.min) || (self.max > 0 && size > self.max)) {
            return Err("size");
        }
        let ep = episode(title);
        if !self.episodes.is_empty() && !ep.as_ref().is_some_and(|e| e.date.is_empty() && episode_wanted(&self.episodes, e)) {
            return Err("episode");
        }
        Ok(ep)
    }
}

/// With "one copy of each episode": may this release be taken? Records it if so.
fn claim_episode(store: &mut Store, rule: u64, ep: &Episode) -> bool {
    let set = store.episodes.entry(rule).or_default();
    let key = ep.key();
    // A season pack also covers its episodes; a pack after them isn't needed either.
    if ep.first > 0 && set.contains(&format!("S{}", ep.season)) {
        return false;
    }
    if !set.contains(&key) {
        set.insert(key);
        return true;
    }
    let fixed = format!("{key}!");
    if ep.repack && !set.contains(&fixed) {
        set.insert(fixed);
        return true;
    }
    false
}

fn unclaim_episode(store: &mut Store, rule: u64, ep: &Episode) {
    if let Some(set) = store.episodes.get_mut(&rule) {
        let key = ep.key();
        if !set.remove(&format!("{key}!")) {
            set.remove(&key);
        }
    }
}

/// A download a check decided on (made under the lock; carried out after it).
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub feed: u64,
    pub key: String,
    pub rule: u64,
    pub episode: Option<Episode>,
}

/// Looks at a feed's new items (state "") and decides what to download. Items no rule wants
/// are marked looked-at, so a rule added later doesn't suddenly fetch old items.
pub fn evaluate(store: &mut Store, feed: u64) -> Vec<Plan> {
    let rules: Vec<(Rule, Matcher)> = store.rules.iter().filter(|r| r.enabled).filter_map(|r| Matcher::new(r).ok().map(|m| (r.clone(), m))).filter(|(_, m)| m.watches(feed)).collect();
    let mut fresh: Vec<(i64, String)> = store.articles.iter().filter(|a| a.feed == feed && (a.state.is_empty() || (a.state == "failed" && a.tries < MAX_TRIES && a.item == 0))).map(|a| (a.date, a.key.clone())).collect();
    // Oldest first: with one copy per episode, the first release out wins.
    fresh.sort();
    let mut plans = Vec::new();
    for (_, key) in fresh {
        let Some(a) = store.articles.iter().find(|a| a.feed == feed && a.key == key).cloned() else { continue };
        let retry = a.state == "failed";
        let mut taken = None;
        let mut note = String::new();
        for (rule, m) in &rules {
            let Ok(ep) = m.test(&a.title, a.size) else { continue };
            if retry {
                // A retry keeps the rule (and episode) it already claimed.
                if a.note.contains(&format!("“{}”", rule.name)) || rules.len() == 1 {
                    taken = Some((rule.id, ep));
                    break;
                }
                continue;
            }
            if store.has_got(&a.title) {
                note = format!("Already downloaded (rule “{}”)", rule.name);
                break;
            }
            if !a.hash.is_empty() && crate::model::with(|st| st.by_hash(&a.hash).is_some()) {
                note = format!("Already in Haul (rule “{}”)", rule.name);
                break;
            }
            if rule.smart {
                if let Some(e) = &ep {
                    if !claim_episode(store, rule.id, e) {
                        note = format!("{} already downloaded (rule “{}”)", e.label(), rule.name);
                        break;
                    }
                }
            }
            taken = Some((rule.id, if rule.smart { ep } else { None }));
            break;
        }
        let Some(art) = store.article_mut(feed, &key) else { continue };
        match taken {
            Some((rule, ep)) if plans.len() < MAX_PER_CHECK => {
                if !retry {
                    store.add_got(&a.title);
                }
                plans.push(Plan { feed, key, rule, episode: ep });
            }
            Some((rule, ep)) => {
                art.state = "skipped".into();
                art.note = "Too many matches at once. Check the rule, or download it from the preview.".into();
                if let Some(e) = ep {
                    unclaim_episode(store, rule, &e);
                }
            }
            None if retry => {
                // The rule changed or went away: leave it as failed for good.
                art.tries = MAX_TRIES;
            }
            None => {
                art.state = if note.is_empty() { "seen".into() } else { "skipped".into() };
                art.note = note;
            }
        }
    }
    plans
}

/// Merges a fresh read of a feed into the store. Returns how many items were new.
pub fn merge(store: &mut Store, feed: u64, items: Vec<Parsed>, at: i64) -> usize {
    let primed = store.feed(feed).is_some_and(|f| f.primed);
    let current: HashSet<String> = items.iter().map(|p| p.key.clone()).collect();
    let mut added = 0;
    for p in items {
        if let Some(a) = store.article_mut(feed, &p.key) {
            // Keep what we know; refresh what the feed may have updated.
            a.title = p.title;
            a.link = p.link;
            if p.size > 0 {
                a.size = p.size;
            }
            if p.seeders >= 0 {
                a.seeders = p.seeders;
            }
            if !p.hash.is_empty() {
                a.hash = p.hash;
            }
            if !p.page.is_empty() {
                a.page = p.page;
            }
            continue;
        }
        added += 1;
        store.articles.push(Article {
            feed,
            key: p.key,
            title: p.title,
            link: p.link,
            page: p.page,
            hash: p.hash,
            size: p.size,
            seeders: p.seeders,
            date: if p.date > 0 { p.date } else { at },
            seen: at,
            state: if primed { String::new() } else { "old".into() },
            ..Default::default()
        });
    }
    // Trim: keep everything still in the feed, then the newest of the rest.
    let mut mine: Vec<(i64, String)> = store.articles.iter().filter(|a| a.feed == feed && !current.contains(&a.key)).map(|a| (a.seen.max(a.date), a.key.clone())).collect();
    let room = KEEP_PER_FEED.saturating_sub(current.len());
    if mine.len() > room {
        mine.sort_by(|a, b| b.cmp(a));
        let drop: HashSet<String> = mine.into_iter().skip(room).map(|(_, k)| k).collect();
        store.articles.retain(|a| a.feed != feed || !drop.contains(&a.key));
    }
    if let Some(f) = store.feeds.iter_mut().find(|f| f.id == feed) {
        f.primed = true;
    }
    added
}

// ---------------------------------------------------------------- network

async fn fetch_feed(url: &str) -> Result<ParsedFeed, String> {
    let r = crate::http::client()
        .get(url)
        .header("Accept", "application/rss+xml, application/atom+xml, application/xml;q=0.9, text/xml;q=0.8, */*;q=0.5")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "The feed took too long to answer".to_string() } else { format!("Couldn't reach the feed ({})", e.without_url()) })?;
    let status = r.status();
    if !status.is_success() {
        return Err(match status.as_u16() {
            401 | 403 => format!("The feed refused Haul ({status}). Check the passkey or address."),
            404 => "The feed wasn't found (404). Check the address.".into(),
            429 => "The site says it's checked too often (429). Try a longer refresh time.".into(),
            _ => format!("The feed answered {status}"),
        });
    }
    if r.content_length().is_some_and(|l| l > 16 << 20) {
        return Err("That feed is too big".into());
    }
    let b = r.bytes().await.map_err(|e| format!("The feed stopped halfway ({})", e.without_url()))?;
    if b.len() > 16 << 20 {
        return Err("That feed is too big".into());
    }
    parse_feed(&String::from_utf8_lossy(&b))
}

/// Adds an item to Haul. `rule` sets where it goes and how it starts.
async fn grab(a: &Article, rule: Option<&Rule>) -> Result<engine::AddResult, String> {
    let link = a.link.trim();
    let mut add = if link.starts_with("magnet:") {
        engine::TorrentAdd { source: link.to_string(), ..Default::default() }
    } else {
        match crate::search::fetch(link).await? {
            Ok(magnet) => engine::TorrentAdd { source: magnet, ..Default::default() },
            Err(bytes) => engine::TorrentAdd { source: link.to_string(), bytes: Some(bytes), ..Default::default() },
        }
    };
    add.direct = true;
    if let Some(r) = rule {
        add.debrid = match r.debrid.as_str() {
            "always" => Some(true),
            "never" => Some(false),
            _ => None,
        };
        add.category = r.category.trim().to_string();
        add.folder = r.folder.trim().to_string();
        add.paused = r.paused;
    }
    engine::add_torrent(add)
}

/// Carries out the plans of a check, one at a time.
async fn carry_out(plans: Vec<Plan>) {
    for p in plans {
        let (article, rule) = with(|s| (s.articles.iter().find(|a| a.feed == p.feed && a.key == p.key).cloned(), s.rule(p.rule).cloned()));
        let (Some(article), Some(rule)) = (article, rule) else { continue };
        let res = grab(&article, Some(&rule)).await;
        let ok = res.is_ok();
        update(|s| {
            if let Some(a) = s.article_mut(p.feed, &p.key) {
                a.tries += 1;
                match &res {
                    Ok(r) => {
                        a.state = "downloaded".into();
                        a.item = r.id;
                        a.note = if r.existing { format!("Already in Haul (rule “{}”)", rule.name) } else { format!("Rule “{}”", rule.name) };
                    }
                    Err(e) => {
                        a.state = "failed".into();
                        a.note = format!("{e} (rule “{}”)", rule.name);
                    }
                }
            }
            if ok {
                if let Some(r) = s.rules.iter_mut().find(|r| r.id == p.rule) {
                    r.matched += 1;
                    r.last_match = now();
                }
            } else if article.tries + 1 >= MAX_TRIES {
                // Gave up: let another release of the episode through.
                if let Some(e) = &p.episode {
                    unclaim_episode(s, p.rule, e);
                }
            }
        });
        match res {
            Ok(r) if !r.existing => {
                paths::log(format!("rss: rule {} added {}", rule.name, article.title));
                engine::toast(format!("Feed: downloading {}", article.title), "info");
                if settings::with(|s| s.notify_complete) {
                    crate::notify::show(r.id, "New from your feeds", &article.title, false);
                }
            }
            Ok(_) => {}
            Err(e) => paths::log(format!("rss: {} failed: {e}", article.title)),
        }
    }
}

/// Reads one feed now and downloads what its rules want.
async fn check(feed_id: u64) -> Result<(), String> {
    let _one = CHECKING.get_or_init(|| tokio::sync::Mutex::new(())).lock().await;
    let Some(feed) = with(|s| s.feed(feed_id).cloned()) else { return Err("That feed is gone".into()) };
    let res = fetch_feed(&feed.url).await;
    let t = now();
    let plans = update(|s| {
        let auto = s.enabled;
        let mut plans = Vec::new();
        let result = match res {
            Ok(parsed) => {
                let was_primed = s.feed(feed_id).is_some_and(|f| f.primed);
                merge(s, feed_id, parsed.items, t);
                if let Some(f) = s.feeds.iter_mut().find(|f| f.id == feed_id) {
                    if f.name.trim().is_empty() {
                        f.name = if parsed.title.is_empty() { crate::sorter::site(&f.url) } else { parsed.title };
                    }
                    f.last_ok = t;
                    f.error.clear();
                }
                if auto && was_primed {
                    plans = evaluate(s, feed_id);
                }
                Ok(())
            }
            Err(e) => {
                if let Some(f) = s.feeds.iter_mut().find(|f| f.id == feed_id) {
                    f.error = e.clone();
                }
                Err(e)
            }
        };
        if let Some(f) = s.feeds.iter_mut().find(|f| f.id == feed_id) {
            f.last_check = t;
        }
        result.map(|_| plans)
    })?;
    carry_out(plans).await;
    Ok(())
}

/// Checks each feed when it's due. Runs for the life of the app.
pub async fn background() {
    tokio::time::sleep(Duration::from_secs(20)).await;
    loop {
        let due: Vec<u64> = with(|s| {
            let t = now();
            s.feeds.iter().filter(|f| f.enabled && t - f.last_check >= refresh_secs(f)).map(|f| f.id).collect()
        });
        for id in due {
            if let Err(e) = check(id).await {
                paths::log(format!("rss: feed {id}: {e}"));
            }
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

fn refresh_secs(f: &Feed) -> i64 {
    let mins = if f.refresh == 0 { DEFAULT_REFRESH } else { f.refresh.max(MIN_REFRESH) };
    // A feed that keeps failing is checked less often, up to every 2 hours.
    let backoff = if f.error.is_empty() { 1 } else { 2 };
    (mins as i64 * 60 * backoff).min(2 * 3600).max(MIN_REFRESH as i64 * 60)
}

// ---------------------------------------------------------------- UI

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FeedView {
    #[serde(flatten)]
    pub feed: Feed,
    pub count: usize,
    pub downloaded: usize,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub enabled: bool,
    pub feeds: Vec<FeedView>,
    pub rules: Vec<Rule>,
}

fn view_of(s: &Store) -> View {
    View {
        enabled: s.enabled,
        feeds: s
            .feeds
            .iter()
            .map(|f| FeedView {
                feed: f.clone(),
                count: s.articles.iter().filter(|a| a.feed == f.id).count(),
                downloaded: s.articles.iter().filter(|a| a.feed == f.id && a.state == "downloaded").count(),
            })
            .collect(),
        rules: s.rules.clone(),
    }
}

type R<T> = Result<T, String>;

#[tauri::command]
pub fn rss_get() -> View {
    with(|s| view_of(s))
}

/// A feed's items (all feeds when `feed` is None), newest first.
#[tauri::command]
pub fn rss_articles(feed: Option<u64>) -> Vec<Article> {
    let mut v: Vec<Article> = with(|s| s.articles.iter().filter(|a| feed.is_none_or(|f| a.feed == f)).cloned().collect());
    v.sort_by(|a, b| b.date.cmp(&a.date).then(b.seen.cmp(&a.seen)));
    v.truncate(1000);
    v
}

#[tauri::command]
pub async fn rss_add_feed(url: String, name: Option<String>, refresh: Option<u32>) -> R<View> {
    let url = url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("A feed address starts with http:// or https://".into());
    }
    if with(|s| s.feeds.iter().any(|f| f.url == url)) {
        return Err("That feed is already added".into());
    }
    // Read it once first, so a wrong address is caught now.
    let parsed = fetch_feed(&url).await?;
    let t = now();
    let id = update(|s| {
        let id = s.new_id();
        let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| if parsed.title.is_empty() { crate::sorter::site(&url) } else { parsed.title.clone() });
        s.feeds.push(Feed { id, name, url: url.clone(), enabled: true, refresh: refresh.unwrap_or(0), last_check: t, last_ok: t, error: String::new(), primed: false });
        merge(s, id, parsed.items, t);
        id
    });
    paths::log(format!("rss: added feed {id} ({})", crate::sorter::site(&url)));
    Ok(rss_get())
}

#[tauri::command]
pub fn rss_edit_feed(feed: Feed) -> R<View> {
    let url = feed.url.trim().to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("A feed address starts with http:// or https://".into());
    }
    update(|s| {
        if s.feeds.iter().any(|f| f.id != feed.id && f.url == url) {
            return Err("Another feed already has that address".to_string());
        }
        let f = s.feeds.iter_mut().find(|f| f.id == feed.id).ok_or("That feed is gone")?;
        if f.url != url {
            f.url = url;
            // A new address: check it soon.
            f.last_check = 0;
        }
        f.name = feed.name.trim().to_string();
        f.enabled = feed.enabled;
        f.refresh = if feed.refresh == 0 { 0 } else { feed.refresh.clamp(MIN_REFRESH, 24 * 60) };
        Ok(())
    })?;
    Ok(rss_get())
}

#[tauri::command]
pub fn rss_remove_feed(id: u64) -> View {
    update(|s| {
        s.feeds.retain(|f| f.id != id);
        s.articles.retain(|a| a.feed != id);
        for r in s.rules.iter_mut() {
            r.feeds.retain(|f| *f != id);
        }
    });
    rss_get()
}

/// Checks a feed (or all of them) now.
#[tauri::command]
pub async fn rss_refresh(id: Option<u64>) -> R<View> {
    let ids: Vec<u64> = with(|s| s.feeds.iter().filter(|f| id.is_none_or(|i| f.id == i) && (id.is_some() || f.enabled)).map(|f| f.id).collect());
    let mut errors = Vec::new();
    for i in ids {
        if let Err(e) = check(i).await {
            errors.push(e);
        }
    }
    match (id, errors.into_iter().next()) {
        (Some(_), Some(e)) => Err(e),
        _ => Ok(rss_get()),
    }
}

#[tauri::command]
pub fn rss_set_enabled(enabled: bool) -> View {
    update(|s| s.enabled = enabled);
    rss_get()
}

#[tauri::command]
pub fn rss_save_rule(rule: Rule) -> R<View> {
    Matcher::new(&rule)?;
    let mut rule = rule;
    rule.name = rule.name.trim().to_string();
    if rule.name.is_empty() {
        rule.name = if rule.must.trim().is_empty() { "New rule".into() } else { rule.must.trim().chars().take(40).collect() };
    }
    if !matches!(rule.debrid.as_str(), "settings" | "always" | "never") {
        rule.debrid = "settings".into();
    }
    update(|s| {
        if rule.id != 0 {
            if let Some(old) = s.rules.iter_mut().find(|r| r.id == rule.id) {
                rule.matched = old.matched;
                rule.last_match = old.last_match;
                *old = rule;
                return;
            }
        }
        rule.id = s.new_id();
        rule.matched = 0;
        rule.last_match = 0;
        s.rules.push(rule);
    });
    Ok(rss_get())
}

#[tauri::command]
pub fn rss_remove_rule(id: u64) -> View {
    update(|s| {
        s.rules.retain(|r| r.id != id);
        s.episodes.remove(&id);
    });
    rss_get()
}

/// Lets a rule's episodes be downloaded again.
#[tauri::command]
pub fn rss_forget_episodes(id: u64) -> View {
    update(|s| {
        s.episodes.remove(&id);
    });
    rss_get()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewHit {
    pub article: Article,
    pub feed_name: String,
    /// "S01E05" etc., when the title names one.
    pub episode: String,
    /// "new" (would download), "downloaded" (Haul has it), "duplicate" (another release of an
    /// episode the rule already got, or a title already downloaded).
    pub verdict: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub hits: Vec<PreviewHit>,
    /// Items looked at (in the rule's feeds).
    pub checked: usize,
    /// The rule takes everything in its feeds.
    pub takes_all: bool,
}

/// What a rule (saved or not) matches among the items Haul has seen, newest first.
#[tauri::command]
pub fn rss_preview(rule: Rule) -> R<Preview> {
    let m = Matcher::new(&rule)?;
    let takes_all = m.must.is_any() && m.episodes.is_empty() && m.min == 0 && m.max == 0;
    Ok(with(|s| {
        let mut arts: Vec<&Article> = s.articles.iter().filter(|a| m.watches(a.feed)).collect();
        arts.sort_by_key(|a| std::cmp::Reverse(a.date));
        let checked = arts.len();
        let done = s.episodes.get(&rule.id).cloned().unwrap_or_default();
        let mut taken: BTreeSet<String> = BTreeSet::new();
        let mut hits = Vec::new();
        // Oldest first, as a check would, so the first release of each episode is the one kept.
        for a in arts.into_iter().rev() {
            let Ok(ep) = m.test(&a.title, a.size) else { continue };
            let key = ep.as_ref().map(|e| e.key());
            let verdict = if a.state == "downloaded" || (!a.hash.is_empty() && crate::model::with(|st| st.by_hash(&a.hash).is_some())) {
                "downloaded"
            } else if rule.smart && key.as_ref().is_some_and(|k| (done.contains(k) && !ep.as_ref().is_some_and(|e| e.repack && !done.contains(&format!("{k}!")))) || taken.contains(k)) {
                "duplicate"
            } else {
                "new"
            };
            if rule.smart && verdict != "duplicate" {
                if let Some(k) = key {
                    taken.insert(k);
                }
            }
            hits.push(PreviewHit {
                article: a.clone(),
                feed_name: s.feed(a.feed).map(|f| f.name.clone()).unwrap_or_default(),
                episode: ep.map(|e| e.label()).unwrap_or_default(),
                verdict: verdict.into(),
            });
        }
        hits.reverse();
        hits.truncate(500);
        Preview { hits, checked, takes_all }
    }))
}

/// Downloads one item now (from the feed list, or a rule's preview with that rule's options).
#[tauri::command]
pub async fn rss_download(feed: u64, key: String, rule: Option<u64>) -> R<u64> {
    let (article, rule) = with(|s| (s.articles.iter().find(|a| a.feed == feed && a.key == key).cloned(), rule.and_then(|r| s.rule(r).cloned())));
    let article = article.ok_or("That item is no longer in the feed")?;
    let res = grab(&article, rule.as_ref()).await;
    update(|s| {
        let ep = episode(&article.title);
        if let (Ok(_), Some(r), Some(e)) = (&res, &rule, &ep) {
            if r.smart {
                claim_episode(s, r.id, e);
            }
        }
        if res.is_ok() {
            s.add_got(&article.title);
        }
        if let Some(a) = s.article_mut(feed, &key) {
            match &res {
                Ok(r) => {
                    a.state = "downloaded".into();
                    a.item = r.id;
                    a.note = if r.existing { "Already in Haul".into() } else { "Downloaded by you".into() };
                }
                Err(e) => {
                    a.state = "failed".into();
                    a.note = e.clone();
                    a.tries = MAX_TRIES;
                }
            }
        }
    });
    let r = res?;
    if r.existing {
        engine::toast("That torrent is already in Haul", "info");
    }
    Ok(r.id)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(must: &str) -> Rule {
        Rule { id: 1, name: "r".into(), must: must.into(), ..Default::default() }
    }

    fn test(r: &Rule, title: &str) -> bool {
        Matcher::new(r).unwrap().test(title, 0).is_ok()
    }

    #[test]
    fn words_wildcards_and_alternatives() {
        let r = rule("show name 1080p");
        assert!(test(&r, "Show.Name.S01E02.1080p.WEB.h264-GRP"));
        assert!(test(&r, "[SubsPlease] Show Name - 02 (1080p) [ABCD1234].mkv"));
        assert!(!test(&r, "Show.Name.S01E02.720p.WEB"));
        assert!(!test(&r, "Other.Show.S01E02.1080p"), "every word must be there");
        // Whole words only: "cam" doesn't match "camera".
        let mut r = rule("show");
        r.must_not = "cam ts".into();
        assert!(test(&r, "Show.Camera.Club.S01E01"));
        assert!(!test(&r, "Show.2026.CAM"));
        assert!(!test(&r, "Show 2026 TS x264"));
        assert!(test(&r, "Show.Nights.2026"));
        // Wildcards and alternatives.
        assert!(test(&rule("x26*"), "Movie.2026.1080p.x265-GRP"));
        assert!(test(&rule("s0?e01"), "Show.S02E01.720p"));
        let alt = rule("alpha 1080p | beta");
        assert!(test(&alt, "Alpha.S01E01.1080p"));
        assert!(test(&alt, "Beta.S01E01.720p"));
        assert!(!test(&alt, "Alpha.S01E01.720p"));
        // A quoted phrase stays together.
        let q = rule("\"the office\"");
        assert!(test(&q, "The.Office.US.S09E01"));
        assert!(!test(&q, "Office.The.Movie"));
        // Empty takes everything.
        assert!(test(&rule(""), "Anything at all"));
        // Not Latin letters.
        assert!(test(&rule("進撃の巨人"), "[Group] 進撃の巨人 - 05 [1080p]"));
    }

    #[test]
    fn regex_rules() {
        let mut r = rule(r"^show\.name\.s\d+e\d+\.1080p");
        r.regex = true;
        assert!(test(&r, "Show.Name.S01E05.1080p.WEB"));
        assert!(!test(&r, "Show.Name.S01E05.720p"));
        r.must_not = "(?:hevc|x265)".into();
        assert!(!test(&r, "Show.Name.S01E05.1080p.x265"));
        r.must = "(".into();
        assert!(Matcher::new(&r).err().unwrap().contains("Must contain"));
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1.5 GiB"), 1_610_612_736);
        assert_eq!(parse_size("700 MB"), 734_003_200);
        assert_eq!(parse_size("1,234"), 1234);
        assert_eq!(parse_size("12 KiB"), 12_288);
        assert_eq!(parse_size("huge"), 0);
        let mut r = rule("");
        r.min_size_mb = 100.0;
        r.max_size_mb = 2000.0;
        let m = Matcher::new(&r).unwrap();
        assert_eq!(m.test("small", 50 << 20), Err("size"));
        assert_eq!(m.test("big", 3000 << 20), Err("size"));
        assert!(m.test("ok", 500 << 20).is_ok());
        assert!(m.test("unknown size passes", 0).is_ok());
    }

    #[test]
    fn episodes_from_titles() {
        let e = episode("Show.Name.S01E05.1080p.WEB").unwrap();
        assert_eq!((e.season, e.first, e.last, e.repack), (1, 5, 5, false));
        assert_eq!(e.label(), "S01E05");
        let e = episode("Show S02E03E04 720p").unwrap();
        assert_eq!((e.season, e.first, e.last), (2, 3, 4));
        let e = episode("Show.S03E10-E11.1080p").unwrap();
        assert_eq!((e.first, e.last), (10, 11));
        // A resolution after the episode is not a second episode.
        assert_eq!(episode("Show.S01E01-1080p").unwrap().last, 1);
        assert_eq!(episode("Show 4x12 HDTV").unwrap().key(), "S4E12");
        assert!(episode("Movie.1920x1080.mkv").is_none());
        assert_eq!(episode("The Daily Show 2026.12.17 Guest 720p").unwrap().key(), "D2026-12-17");
        let e = episode("[SubsPlease] Frieren - 28 (1080p) [ABCD].mkv").unwrap();
        assert_eq!((e.season, e.first), (1, 28));
        assert!(episode("[Group] Frieren - 28v2 (1080p)").unwrap().repack);
        assert!(episode("Some Show - 2024 [1080p]").is_none_or(|e| e.first != 2024));
        assert!(episode("Show.Name.S01E05.REPACK.1080p").unwrap().repack);
        let p = episode("Show.Name.S02.COMPLETE.1080p").unwrap();
        assert_eq!((p.season, p.first, p.key()), (2, 0, "S2".to_string()));
        assert!(episode("Some.Movie.2019.1080p.BluRay").is_none());
    }

    #[test]
    fn episode_filter() {
        let wants = |f: &str, t: &str| {
            let mut r = rule("");
            r.episodes = f.into();
            test(&r, t)
        };
        assert!(wants("S02", "Show.S02E07.1080p"));
        assert!(!wants("S02", "Show.S03E01.1080p"));
        assert!(wants("S01E05-", "Show.S01E05"));
        assert!(wants("S01E05-", "Show.S03E01"));
        assert!(!wants("S01E05-", "Show.S01E04"));
        assert!(wants("1x01-12; 2x03", "Show 2x03"));
        assert!(!wants("1x01-12; 2x03", "Show 1x13"));
        assert!(wants("1x02; 8-15", "Show.S01E09"));
        assert!(wants("S01E05-S02E02", "Show.S02E01"));
        assert!(!wants("S01E05-S02E02", "Show.S02E03"));
        assert!(!wants("S02", "Show without an episode"));
        assert!(wants("S02-", "Show.S02.COMPLETE"));
        assert!(Matcher::new(&Rule { episodes: "banana".into(), ..rule("") }).is_err());
        assert!(Matcher::new(&Rule { episodes: "S03-S01".into(), ..rule("") }).is_err());
    }

    const RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:nyaa="https://nyaa.si/xmlns/nyaa" xmlns:torznab="http://torznab.com/schemas/2015/feed">
<channel>
  <title>Test tracker</title>
  <item>
    <title><![CDATA[Show.Name.S01E05.1080p.WEB-GRP]]></title>
    <link>https://tracker.example/download/123.torrent</link>
    <guid isPermaLink="true">https://tracker.example/view/123</guid>
    <pubDate>Tue, 15 Dec 2026 10:00:00 +0000</pubDate>
    <nyaa:infoHash>0123456789ABCDEF0123456789abcdef01234567</nyaa:infoHash>
    <nyaa:size>1.4 GiB</nyaa:size>
    <nyaa:seeders>42</nyaa:seeders>
  </item>
  <item>
    <title>Magnet only</title>
    <link>magnet:?xt=urn:btih:89abcdef0123456789abcdef0123456789abcdef&amp;dn=x</link>
  </item>
  <item>
    <title>Torznab item</title>
    <guid>tz-1</guid>
    <link>https://idx.example/details/9</link>
    <enclosure url="https://idx.example/api?t=get&amp;id=9" length="2048" type="application/x-bittorrent"/>
    <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"/>
    <torznab:attr name="size" value="734003200"/>
  </item>
  <item><title>No link at all</title></item>
</channel>
</rss>"#;

    #[test]
    fn reads_rss() {
        let f = parse_feed(RSS).unwrap();
        assert_eq!(f.title, "Test tracker");
        assert_eq!(f.items.len(), 3);
        let a = &f.items[0];
        assert_eq!(a.title, "Show.Name.S01E05.1080p.WEB-GRP");
        assert_eq!(a.link, "https://tracker.example/download/123.torrent");
        assert_eq!(a.page, "https://tracker.example/view/123");
        assert_eq!(a.key, "https://tracker.example/view/123");
        assert_eq!(a.hash, "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(a.size, 1_503_238_553);
        assert_eq!(a.seeders, 42);
        assert_eq!(a.date, 1_797_328_800);
        let m = &f.items[1];
        assert!(m.link.starts_with("magnet:"));
        assert_eq!(m.hash, "89abcdef0123456789abcdef0123456789abcdef");
        let t = &f.items[2];
        // The .torrent from the enclosure (works on private trackers), not the magnet.
        assert_eq!(t.link, "https://idx.example/api?t=get&id=9");
        assert_eq!(t.size, 734_003_200);
        assert_eq!(t.hash, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(t.page, "https://idx.example/details/9");
    }

    #[test]
    fn reads_atom_and_rejects_html() {
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Atom feed</title>
          <entry><title>Show S01E01</title><id>urn:1</id><updated>2026-12-16T08:00:00Z</updated>
            <link rel="alternate" href="https://site.example/s1e1"/>
            <link rel="enclosure" type="application/x-bittorrent" href="https://site.example/s1e1.torrent" length="999"/>
          </entry></feed>"#;
        let f = parse_feed(atom).unwrap();
        assert_eq!(f.title, "Atom feed");
        assert_eq!(f.items[0].link, "https://site.example/s1e1.torrent");
        assert_eq!(f.items[0].page, "https://site.example/s1e1");
        assert_eq!(f.items[0].date, 1_797_408_000);
        assert!(parse_feed("<html><body>Login</body></html>").is_err());
        assert!(parse_feed("not xml").is_err());
        // Only a hash: a magnet is made from it.
        let hash_only = r#"<rss><channel><item><title>Only hash</title><torrent:infoHash xmlns:torrent="http://xmlns.ezrss.it/0.1/">0123456789abcdef0123456789abcdef01234567</torrent:infoHash></item></channel></rss>"#;
        let f = parse_feed(hash_only).unwrap();
        assert!(f.items[0].link.starts_with("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Only"));
    }

    fn article(_feed: u64, key: &str, title: &str, date: i64) -> Parsed {
        Parsed { key: key.into(), title: title.into(), link: format!("magnet:?xt=urn:btih:{key}"), date, seeders: -1, ..Default::default() }
    }

    #[test]
    fn first_look_is_not_downloaded() {
        let mut s = Store::default();
        s.feeds.push(Feed { id: 1, enabled: true, ..Default::default() });
        s.rules.push(rule(""));
        assert_eq!(merge(&mut s, 1, vec![article(1, "a", "Old item", 1)], 10), 1);
        assert_eq!(s.articles[0].state, "old");
        assert!(evaluate(&mut s, 1).is_empty());
        // The next item that arrives is new.
        assert_eq!(merge(&mut s, 1, vec![article(1, "a", "Old item", 1), article(1, "b", "New item", 2)], 20), 1);
        let plans = evaluate(&mut s, 1);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].key, "b");
        // Looked at once: a second check plans nothing more.
        s.article_mut(1, "b").unwrap().state = "downloaded".into();
        assert!(evaluate(&mut s, 1).is_empty());
    }

    #[test]
    fn duplicates_and_one_copy_per_episode() {
        let mut s = Store::default();
        s.feeds.push(Feed { id: 1, primed: true, ..Default::default() });
        s.feeds.push(Feed { id: 2, primed: true, ..Default::default() });
        s.rules.push(rule("show name"));
        merge(
            &mut s,
            1,
            vec![
                article(1, "a", "Show.Name.S01E05.1080p.WEB-AAA", 1),
                article(1, "b", "Show.Name.S01E05.720p.HDTV-BBB", 2),
                article(1, "c", "Show.Name.S01E06.1080p.WEB-AAA", 3),
                article(1, "d", "Other.Show.S01E05", 4),
            ],
            10,
        );
        let plans = evaluate(&mut s, 1);
        let keys: Vec<&str> = plans.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["a", "c"], "the first release of each episode only");
        assert_eq!(s.article_mut(1, "b").unwrap().state, "skipped");
        assert!(s.article_mut(1, "b").unwrap().note.contains("S01E05"));
        assert_eq!(s.article_mut(1, "d").unwrap().state, "seen");
        // The same title from another feed is already downloaded.
        merge(&mut s, 2, vec![article(2, "x", "Show.Name.S01E06.1080p.WEB-AAA", 5)], 11);
        assert!(evaluate(&mut s, 2).is_empty());
        // A REPACK of an episode it has gets through once.
        merge(&mut s, 2, vec![article(2, "y", "Show.Name.S01E05.REPACK.1080p.WEB-AAA", 6), article(2, "z", "Show.Name.S01E05.PROPER.720p-CCC", 7)], 12);
        let plans = evaluate(&mut s, 2);
        assert_eq!(plans.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), ["y"]);
        // Without the smart filter, other releases are taken too.
        let mut s2 = Store::default();
        s2.feeds.push(Feed { id: 1, primed: true, ..Default::default() });
        s2.rules.push(Rule { smart: false, ..rule("show name") });
        merge(&mut s2, 1, vec![article(1, "a", "Show.Name.S01E05.1080p-AAA", 1), article(1, "b", "Show.Name.S01E05.720p-BBB", 2)], 10);
        assert_eq!(evaluate(&mut s2, 1).len(), 2);
    }

    #[test]
    fn rules_only_watch_their_feeds_and_disabled_rules_sleep() {
        let mut s = Store::default();
        s.feeds.push(Feed { id: 1, primed: true, ..Default::default() });
        s.feeds.push(Feed { id: 2, primed: true, ..Default::default() });
        s.rules.push(Rule { feeds: vec![2], ..rule("") });
        merge(&mut s, 1, vec![article(1, "a", "Anything", 1)], 10);
        assert!(evaluate(&mut s, 1).is_empty());
        merge(&mut s, 2, vec![article(2, "b", "Anything else", 1)], 10);
        assert_eq!(evaluate(&mut s, 2).len(), 1);
        s.rules[0].enabled = false;
        merge(&mut s, 2, vec![article(2, "c", "More", 2)], 11);
        assert!(evaluate(&mut s, 2).is_empty());
    }

    #[test]
    fn too_many_at_once_are_held_back() {
        let mut s = Store::default();
        s.feeds.push(Feed { id: 1, primed: true, ..Default::default() });
        s.rules.push(rule(""));
        let items: Vec<Parsed> = (0..40).map(|i| article(1, &format!("k{i}"), &format!("Item number {i}"), i)).collect();
        merge(&mut s, 1, items, 10);
        assert_eq!(evaluate(&mut s, 1).len(), MAX_PER_CHECK);
        assert_eq!(s.articles.iter().filter(|a| a.state == "skipped").count(), 40 - MAX_PER_CHECK);
    }

    #[test]
    fn failed_downloads_are_retried_by_the_same_rule() {
        let mut s = Store::default();
        s.feeds.push(Feed { id: 1, primed: true, ..Default::default() });
        s.rules.push(rule("show"));
        merge(&mut s, 1, vec![article(1, "a", "Show.S01E01", 1)], 10);
        assert_eq!(evaluate(&mut s, 1).len(), 1);
        let a = s.article_mut(1, "a").unwrap();
        a.state = "failed".into();
        a.tries = 1;
        a.note = "timeout (rule “r”)".into();
        let again = evaluate(&mut s, 1);
        assert_eq!(again.len(), 1, "tried again on the next check");
        s.article_mut(1, "a").unwrap().tries = MAX_TRIES;
        assert!(evaluate(&mut s, 1).is_empty(), "then given up");
    }

    #[test]
    fn feeds_are_trimmed_but_keep_current_items() {
        let mut s = Store::default();
        s.feeds.push(Feed { id: 1, primed: true, ..Default::default() });
        for round in 0..4 {
            let items: Vec<Parsed> = (0..100).map(|i| article(1, &format!("r{round}-{i}"), &format!("Title {round} {i}"), round * 1000 + i)).collect();
            merge(&mut s, 1, items, round * 1000);
        }
        let mine: Vec<&Article> = s.articles.iter().filter(|a| a.feed == 1).collect();
        assert_eq!(mine.len(), KEEP_PER_FEED);
        assert!(mine.iter().any(|a| a.key == "r3-99"));
        assert!(!mine.iter().any(|a| a.key == "r0-0"));
    }

    #[test]
    fn season_pack_covers_its_episodes() {
        let mut s = Store::default();
        let pack = episode("Show.S02.COMPLETE").unwrap();
        assert!(claim_episode(&mut s, 1, &pack));
        assert!(!claim_episode(&mut s, 1, &episode("Show.S02E04").unwrap()));
        assert!(claim_episode(&mut s, 1, &episode("Show.S03E01").unwrap()));
        unclaim_episode(&mut s, 1, &episode("Show.S03E01").unwrap());
        assert!(claim_episode(&mut s, 1, &episode("Show.S03E01").unwrap()));
    }

    #[test]
    fn old_files_load() {
        let s: Store = serde_json::from_str(r#"{"feeds":[{"id":3,"url":"https://x"}],"rules":[{"id":4,"must":"x"}]}"#).unwrap();
        assert!(s.enabled);
        assert!(s.rules[0].smart);
        assert_eq!(s.rules[0].debrid, "settings");
        let mut s = s;
        assert_eq!(s.new_id(), 5);
    }
}
