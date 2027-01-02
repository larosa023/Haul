//! Channel watch: follow YouTube channels and playlists, and Haul downloads their new uploads
//! on its own, through yt-dlp like any other video.
//!
//! Each channel is checked through its public feed (youtube.com/feeds/videos.xml, the same RSS
//! machinery as Feeds), which needs no account or API key. If the feed doesn't answer, Haul
//! asks yt-dlp for the channel's newest videos instead. Kept in youtube.json next to settings.
//!
//! Videos already on a channel when you follow it aren't downloaded (unless you ask for the
//! latest few); only what comes after. Shorts are skipped unless you turn that off. Premieres
//! and live streams wait until they've ended, then download.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use crate::media::MediaOptions;
use crate::{engine, model, paths, rss, settings};

/// Videos kept per channel (the newest).
const KEEP_PER_CHANNEL: usize = 200;
/// Minutes between checks by default, and the least.
pub const DEFAULT_REFRESH: u32 = 60;
pub const MIN_REFRESH: u32 = 15;
/// A failed video is tried again on later checks, this many times in all.
const MAX_TRIES: u32 = 3;
/// A premiere or live stream is waited for this long before Haul gives up on it.
const MAX_WAIT_SECS: i64 = 3 * 86400;
/// "Also get the latest …" when following.
const MAX_BACKFILL: usize = 10;

// ---------------------------------------------------------------- data

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Channel {
    pub id: u64,
    pub name: String,
    /// "channel" or "playlist".
    pub kind: String,
    /// The channel (UC…) or playlist id on YouTube.
    pub source: String,
    pub enabled: bool,
    /// Skip Shorts.
    pub skip_shorts: bool,
    /// "settings" (Settings › Video & music), "best", "2160", "1440", "1080", "720", "480" or "audio".
    pub quality: String,
    /// Save into a folder named after the channel, inside the Video (or Music) folder.
    pub own_folder: bool,
    /// Minutes between checks; 0 = the default.
    pub refresh: u32,
    pub last_check: i64,
    pub last_ok: i64,
    pub error: String,
    pub primed: bool,
    /// How many videos Haul downloaded from it, and when the last one was.
    pub downloaded: u32,
    pub last_download: i64,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            kind: "channel".into(),
            source: String::new(),
            enabled: true,
            skip_shorts: true,
            quality: "settings".into(),
            own_folder: true,
            refresh: 0,
            last_check: 0,
            last_ok: 0,
            error: String::new(),
            primed: false,
            downloaded: 0,
            last_download: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Video {
    pub channel: u64,
    /// YouTube's video id.
    pub id: String,
    pub title: String,
    pub url: String,
    /// Published (unix seconds; 0 = unknown).
    pub date: i64,
    pub seen: i64,
    pub short: bool,
    /// "" new, "old" (there before you followed), "downloaded", "skipped", "failed", "waiting".
    pub state: String,
    pub note: String,
    /// The download's id in Haul.
    pub item: u64,
    pub tries: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Store {
    /// New uploads download on their own. (Channels are still checked while this is off.)
    pub enabled: bool,
    pub channels: Vec<Channel>,
    pub videos: Vec<Video>,
    pub next_id: u64,
}

impl Default for Store {
    fn default() -> Self {
        Self { enabled: true, channels: vec![], videos: vec![], next_id: 1 }
    }
}

impl Store {
    fn new_id(&mut self) -> u64 {
        let used = self.channels.iter().map(|c| c.id).max().unwrap_or(0);
        self.next_id = self.next_id.max(used + 1);
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    fn channel(&self, id: u64) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }
    fn channel_mut(&mut self, id: u64) -> Option<&mut Channel> {
        self.channels.iter_mut().find(|c| c.id == id)
    }
    fn video_mut(&mut self, channel: u64, id: &str) -> Option<&mut Video> {
        self.videos.iter_mut().find(|v| v.channel == channel && v.id == id)
    }
}

// ---------------------------------------------------------------- storage

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
/// One check (and its downloads) at a time.
static CHECKING: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn file() -> std::path::PathBuf {
    paths::get().data.join("youtube.json")
}

fn cell() -> &'static Mutex<Store> {
    STORE.get_or_init(|| Mutex::new(std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()))
}

fn with<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    f(&mut cell().lock())
}

fn update<R>(f: impl FnOnce(&mut Store) -> R) -> R {
    let (r, snapshot) = {
        let mut g = cell().lock();
        let r = f(&mut g);
        (r, g.clone())
    };
    if let Ok(b) = serde_json::to_vec_pretty(&snapshot) {
        let _ = paths::write_atomic(&file(), &b);
    }
    engine::emit("youtube", view_of(&snapshot));
    r
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

// ---------------------------------------------------------------- links

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Channel(String),
    Playlist(String),
}

impl Source {
    pub fn feed_url(&self) -> String {
        match self {
            Source::Channel(id) => format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}"),
            Source::Playlist(id) => format!("https://www.youtube.com/feeds/videos.xml?playlist_id={id}"),
        }
    }
    /// The page yt-dlp reads when the feed doesn't answer (a channel's Videos tab).
    pub fn page_url(&self) -> String {
        match self {
            Source::Channel(id) => format!("https://www.youtube.com/channel/{id}/videos"),
            Source::Playlist(id) => format!("https://www.youtube.com/playlist?list={id}"),
        }
    }
    fn of(c: &Channel) -> Source {
        if c.kind == "playlist" { Source::Playlist(c.source.clone()) } else { Source::Channel(c.source.clone()) }
    }
}

fn channel_id_ok(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn playlist_id_ok(id: &str) -> bool {
    (10..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What was pasted, as a YouTube address ("@name" alone works too). Err for anything else.
pub fn normalize_link(text: &str) -> Result<url::Url, String> {
    let t = text.trim();
    let t = if t.starts_with('@') && !t.contains('/') { format!("https://www.youtube.com/{t}") } else { t.to_string() };
    let t = if t.contains("://") { t } else { format!("https://{t}") };
    let u = url::Url::parse(&t).map_err(|_| "Paste the link of a YouTube channel or playlist".to_string())?;
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let host = host.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    if host != "youtube.com" && host != "youtu.be" {
        return Err("Channel watch works with YouTube channels and playlists. Paste a youtube.com link.".into());
    }
    Ok(u)
}

/// A channel or playlist that can be read straight from the link, without asking YouTube.
pub fn source_from_link(u: &url::Url) -> Option<Source> {
    let q = |name: &str| u.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if let Some(id) = q("channel_id").filter(|i| channel_id_ok(i)) {
        return Some(Source::Channel(id));
    }
    if let Some(id) = q("playlist_id").or_else(|| q("list")).filter(|i| playlist_id_ok(i)) {
        // Mixes (RD…) are made up for each viewer and have no feed.
        if !id.starts_with("RD") {
            return Some(Source::Playlist(id));
        }
    }
    let mut seg = u.path_segments()?;
    if seg.next() == Some("channel") {
        if let Some(id) = seg.next().filter(|i| channel_id_ok(i)) {
            return Some(Source::Channel(id.to_string()));
        }
    }
    None
}

/// The channel id in a YouTube page (a channel page, or a video's page for its channel).
pub fn channel_id_in_page(html: &str) -> Option<String> {
    let pats = [
        r#"<link rel="canonical" href="https://www\.youtube\.com/channel/(UC[\w-]{22})""#,
        r#"<meta itemprop="identifier" content="(UC[\w-]{22})""#,
        r#""externalId":"(UC[\w-]{22})""#,
        r#"<meta itemprop="channelId" content="(UC[\w-]{22})""#,
        r#""channelId":"(UC[\w-]{22})""#,
        r#"youtube\.com/channel/(UC[\w-]{22})"#,
    ];
    pats.iter().find_map(|p| regex::Regex::new(p).ok()?.captures(html).map(|c| c[1].to_string()))
}

/// Finds the channel or playlist behind a link: from the link itself, the page, or yt-dlp.
async fn resolve(text: &str) -> Result<Source, String> {
    let u = normalize_link(text)?;
    if let Some(s) = source_from_link(&u) {
        return Ok(s);
    }
    let page = crate::http::client()
        .get(u.as_str())
        .header("Accept-Language", "en-US,en;q=0.8")
        // Skips the cookie consent page YouTube shows in some countries.
        .header("Cookie", "SOCS=CAI; CONSENT=YES+")
        .timeout(Duration::from_secs(20))
        .send()
        .await;
    if let Ok(r) = page {
        if r.status().is_success() {
            if let Ok(b) = r.bytes().await {
                if let Some(id) = channel_id_in_page(&String::from_utf8_lossy(&b[..b.len().min(4 << 20)])) {
                    return Ok(Source::Channel(id));
                }
            }
        }
    }
    let info = crate::media::inspect_up_to(u.as_str(), 1).await.map_err(|e| format!("Couldn't find that channel ({e})"))?;
    let id = if channel_id_ok(&info.channel_id) { info.channel_id } else { info.id };
    if channel_id_ok(&id) {
        Ok(Source::Channel(id))
    } else {
        Err("Couldn't find a channel or playlist at that link".into())
    }
}

/// A YouTube video id from a feed entry's id ("yt:video:…") or its link.
pub fn video_id(key: &str, link: &str) -> String {
    if let Some(id) = key.strip_prefix("yt:video:") {
        return id.to_string();
    }
    if let Ok(u) = url::Url::parse(link) {
        if let Some(v) = u.query_pairs().find(|(k, _)| k == "v") {
            return v.1.into_owned();
        }
        if let Some(last) = u.path_segments().and_then(|mut s| s.next_back()) {
            if !last.is_empty() {
                return last.to_string();
            }
        }
    }
    key.to_string()
}

pub fn is_short_link(link: &str) -> bool {
    link.contains("/shorts/")
}

/// Asks YouTube whether a video is a Short: its /shorts/ address answers for a Short and
/// redirects to the normal player for anything else. None when it can't tell.
async fn is_short_online(id: &str) -> Option<bool> {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    let c = C.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(crate::http::default_user_agent())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .expect("http client")
    });
    let r = c.head(format!("https://www.youtube.com/shorts/{id}")).header("Cookie", "SOCS=CAI; CONSENT=YES+").send().await.ok()?;
    let st = r.status();
    if st.is_success() {
        Some(true)
    } else if st.is_redirection() {
        let to = r.headers().get("location").and_then(|l| l.to_str().ok()).unwrap_or("");
        Some(!to.contains("/watch") && to.contains("/shorts/"))
    } else {
        None
    }
}

// ---------------------------------------------------------------- reading a channel

pub struct Upload {
    pub id: String,
    pub title: String,
    pub url: String,
    pub date: i64,
    pub short: bool,
}

pub fn uploads_from_feed(items: Vec<rss::Parsed>) -> Vec<Upload> {
    items
        .into_iter()
        .map(|p| {
            let id = video_id(&p.key, &p.link);
            let short = is_short_link(&p.link);
            Upload { url: if p.link.starts_with("http") { p.link } else { format!("https://www.youtube.com/watch?v={id}") }, id, title: p.title, date: p.date, short }
        })
        .filter(|u| !u.id.is_empty())
        .collect()
}

/// Newest uploads and the channel's name.
async fn read(src: &Source) -> Result<(String, Vec<Upload>), String> {
    match rss::fetch_feed(&src.feed_url()).await {
        Ok(feed) => Ok((feed.title, uploads_from_feed(feed.items))),
        Err(feed_err) => {
            // YouTube's feeds sometimes don't answer for a while; yt-dlp reads the page itself.
            let info = crate::media::inspect_up_to(&src.page_url(), 15).await.map_err(|e| format!("{feed_err}; yt-dlp: {e}"))?;
            let name = info.title.trim_end_matches(" - Videos").to_string();
            let t = now();
            let ups = info
                .entries
                .into_iter()
                .filter(|e| !e.id.is_empty())
                .map(|e| Upload { url: format!("https://www.youtube.com/watch?v={}", e.id), short: is_short_link(&e.url), id: e.id, title: e.title, date: t })
                .collect();
            Ok((name, ups))
        }
    }
}

/// Merges a fresh read into the store. Returns how many videos were new.
pub fn merge(store: &mut Store, channel: u64, ups: Vec<Upload>, at: i64) -> usize {
    let primed = store.channel(channel).is_some_and(|c| c.primed);
    let current: HashSet<String> = ups.iter().map(|u| u.id.clone()).collect();
    let mut added = 0;
    for u in ups {
        if let Some(v) = store.video_mut(channel, &u.id) {
            v.title = u.title;
            if u.date > 0 {
                v.date = u.date;
            }
            v.short |= u.short;
            continue;
        }
        added += 1;
        store.videos.push(Video {
            channel,
            id: u.id,
            title: u.title,
            url: u.url,
            date: if u.date > 0 { u.date } else { at },
            seen: at,
            short: u.short,
            state: if primed { String::new() } else { "old".into() },
            ..Default::default()
        });
    }
    let mut mine: Vec<(i64, String)> = store.videos.iter().filter(|v| v.channel == channel && !current.contains(&v.id)).map(|v| (v.seen.max(v.date), v.id.clone())).collect();
    let room = KEEP_PER_CHANNEL.saturating_sub(current.len());
    if mine.len() > room {
        mine.sort_by(|a, b| b.cmp(a));
        let drop: HashSet<String> = mine.into_iter().skip(room).map(|(_, k)| k).collect();
        store.videos.retain(|v| v.channel != channel || !drop.contains(&v.id));
    }
    if let Some(c) = store.channel_mut(channel) {
        c.primed = true;
    }
    added
}

/// Marks the newest `n` videos that are there now as new, so they download ("Also get the latest").
pub fn backfill(store: &mut Store, channel: u64, n: usize) {
    let skip_shorts = store.channel(channel).is_none_or(|c| c.skip_shorts);
    let mut mine: Vec<(i64, String)> = store.videos.iter().filter(|v| v.channel == channel && v.state == "old" && !(skip_shorts && v.short)).map(|v| (v.date, v.id.clone())).collect();
    mine.sort_by(|a, b| b.cmp(a));
    for (_, id) in mine.into_iter().take(n.min(MAX_BACKFILL)) {
        if let Some(v) = store.video_mut(channel, &id) {
            v.state.clear();
        }
    }
}

/// Decides which videos to download now: new ones, failed ones with tries left, and
/// premieres / live streams still waiting. Shorts are skipped when the channel says so.
pub fn due(store: &mut Store, channel: u64, at: i64) -> Vec<String> {
    let Some(c) = store.channel(channel).cloned() else { return vec![] };
    let mut out: Vec<(i64, String)> = Vec::new();
    for v in store.videos.iter_mut().filter(|v| v.channel == channel) {
        match v.state.as_str() {
            "" if c.skip_shorts && v.short => {
                v.state = "skipped".into();
                v.note = "Short".into();
            }
            "" => out.push((v.date, v.id.clone())),
            "failed" if v.tries < MAX_TRIES && v.item == 0 => out.push((v.date, v.id.clone())),
            "waiting" if at - v.seen > MAX_WAIT_SECS => {
                v.state = "skipped".into();
                v.note = "The premiere or live stream didn't end in 3 days".into();
            }
            "waiting" => out.push((v.date, v.id.clone())),
            _ => {}
        }
    }
    // Oldest first, so the list fills in the order they came out.
    out.sort();
    out.into_iter().map(|(_, id)| id).collect()
}

pub fn options_for(c: &Channel, base: &MediaOptions) -> MediaOptions {
    let mut o = base.clone();
    match c.quality.as_str() {
        "audio" => o.mode = "audio".into(),
        "best" => {
            o.mode = "video".into();
            o.height = 0;
        }
        q => {
            if let Ok(h) = q.parse::<u32>() {
                o.mode = "video".into();
                o.height = h;
            }
        }
    }
    o
}

fn folder_for(c: &Channel, o: &MediaOptions) -> String {
    if !c.own_folder || c.name.trim().is_empty() {
        return String::new();
    }
    let s = settings::get();
    let cat = if o.audio() { "Music" } else { "Video" };
    crate::sorter::folder_for(&s, cat).join(model::sanitize(c.name.trim())).to_string_lossy().to_string()
}

enum Outcome {
    Added(u64, bool),
    Wait(String),
    Skip(String),
    Fail(String),
}

/// Looks the video up first (is it a premiere, a live stream, a Short?), then adds it.
async fn fetch_one(c: &Channel, v: &Video, manual: bool) -> Outcome {
    if let Some(id) = engine::duplicate_of(&v.url, "") {
        return Outcome::Added(id, true);
    }
    let info = match crate::media::inspect_up_to(&v.url, 1).await {
        Ok(i) => Some(i),
        Err(e) => {
            let l = e.to_ascii_lowercase();
            if l.contains("premiere") || l.contains("live event") || l.contains("will begin") || l.contains("is live") {
                return Outcome::Wait("Premiere or live stream: downloads once it has ended".into());
            }
            if l.contains("members") || l.contains("private") || l.contains("unavailable") || l.contains("removed") {
                return Outcome::Skip(e);
            }
            if l.contains("couldn't run yt-dlp") || l.contains("yt-dlp") && l.contains("download") {
                return Outcome::Fail(e);
            }
            // Adding it anyway lets the download itself say what's wrong (and retry).
            None
        }
    };
    let mut title = v.title.clone();
    if let Some(i) = &info {
        if matches!(i.live_status.as_str(), "is_upcoming" | "is_live" | "post_live") || i.is_live {
            return Outcome::Wait("Premiere or live stream: downloads once it has ended".into());
        }
        if !manual && c.skip_shorts && i.media_type == "short" {
            return Outcome::Skip("Short".into());
        }
    }
    if !manual && c.skip_shorts && is_short_online(&v.id).await == Some(true) {
        return Outcome::Skip("Short".into());
    }
    if let Some(i) = &info {
        if !i.title.is_empty() {
            title = i.title.clone();
        }
    }
    let options = options_for(c, &settings::with(|s| s.media_defaults.clone()));
    let folder = folder_for(c, &options);
    match engine::add_media(engine::MediaAdd { url: v.url.clone(), title, options, folder, ..Default::default() }) {
        Ok(id) => Outcome::Added(id, false),
        Err(e) => Outcome::Fail(e),
    }
}

async fn carry_out(channel: u64, ids: Vec<String>, manual: bool) -> Result<Option<u64>, String> {
    let mut last = None;
    for id in ids {
        let (c, v) = with(|s| (s.channel(channel).cloned(), s.videos.iter().find(|v| v.channel == channel && v.id == id).cloned()));
        let (Some(c), Some(v)) = (c, v) else { continue };
        let out = fetch_one(&c, &v, manual).await;
        let t = now();
        let mut err = None;
        update(|s| {
            let Some(vv) = s.video_mut(channel, &id) else { return };
            match &out {
                Outcome::Added(item, existing) => {
                    vv.state = "downloaded".into();
                    vv.item = *item;
                    vv.note = if *existing { "Already in Haul".into() } else { String::new() };
                }
                Outcome::Wait(n) => {
                    vv.state = "waiting".into();
                    vv.note = n.clone();
                }
                Outcome::Skip(n) => {
                    vv.state = "skipped".into();
                    vv.note = n.clone();
                }
                Outcome::Fail(e) => {
                    vv.tries += 1;
                    vv.state = "failed".into();
                    vv.note = e.clone();
                    err = Some(e.clone());
                }
            }
            if let Outcome::Added(_, false) = out {
                if let Some(cc) = s.channel_mut(channel) {
                    cc.downloaded += 1;
                    cc.last_download = t;
                }
            }
        });
        match out {
            Outcome::Added(item, false) => {
                paths::log(format!("youtube: {} added a video", c.name));
                engine::toast(format!("New from {}: {}", c.name, v.title), "info");
                if settings::with(|s| s.notify_complete) && !manual {
                    crate::notify::show(item, &format!("New from {}", c.name), &v.title, false);
                }
                last = Some(item);
            }
            Outcome::Added(item, true) => last = Some(item),
            Outcome::Fail(e) => paths::log(format!("youtube: {} failed: {e}", v.id)),
            _ => {}
        }
        if manual {
            if let Some(e) = err {
                return Err(e);
            }
        }
    }
    Ok(last)
}

/// Reads one channel now and downloads what's due.
async fn check(channel: u64) -> Result<(), String> {
    let _one = CHECKING.get_or_init(|| tokio::sync::Mutex::new(())).lock().await;
    let Some(c) = with(|s| s.channel(channel).cloned()) else { return Err("That channel is gone".into()) };
    let res = read(&Source::of(&c)).await;
    let t = now();
    let ids = update(|s| {
        let auto = s.enabled;
        let result = match res {
            Ok((name, ups)) => {
                let was_primed = s.channel(channel).is_some_and(|c| c.primed);
                merge(s, channel, ups, t);
                if let Some(c) = s.channel_mut(channel) {
                    if c.name.trim().is_empty() && !name.is_empty() {
                        c.name = name;
                    }
                    c.last_ok = t;
                    c.error.clear();
                }
                Ok(if auto && was_primed { due(s, channel, t) } else { vec![] })
            }
            Err(e) => {
                if let Some(c) = s.channel_mut(channel) {
                    c.error = e.clone();
                }
                Err(e)
            }
        };
        if let Some(c) = s.channel_mut(channel) {
            c.last_check = t;
        }
        result
    })?;
    carry_out(channel, ids, false).await.map(|_| ())
}

fn refresh_secs(c: &Channel) -> i64 {
    let mins = if c.refresh == 0 { DEFAULT_REFRESH } else { c.refresh.max(MIN_REFRESH) };
    let backoff = if c.error.is_empty() { 1 } else { 2 };
    (mins as i64 * 60 * backoff).min(4 * 3600)
}

/// Checks each channel when it's due. Runs for the life of the app.
pub async fn background() {
    tokio::time::sleep(Duration::from_secs(40)).await;
    loop {
        let due_now: Vec<u64> = with(|s| {
            let t = now();
            s.channels.iter().filter(|c| c.enabled && t - c.last_check >= refresh_secs(c)).map(|c| c.id).collect()
        });
        for id in due_now {
            if let Err(e) = check(id).await {
                paths::log(format!("youtube: channel {id}: {e}"));
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

// ---------------------------------------------------------------- UI

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    #[serde(flatten)]
    pub channel: Channel,
    /// Its page on YouTube.
    pub page: String,
    /// Videos waiting for a premiere or live stream to end.
    pub waiting: usize,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub enabled: bool,
    pub channels: Vec<ChannelView>,
    /// Newest first.
    pub videos: Vec<Video>,
}

fn view_of(s: &Store) -> View {
    let channels = s
        .channels
        .iter()
        .map(|c| ChannelView {
            page: match c.kind.as_str() {
                "playlist" => format!("https://www.youtube.com/playlist?list={}", c.source),
                _ => format!("https://www.youtube.com/channel/{}", c.source),
            },
            waiting: s.videos.iter().filter(|v| v.channel == c.id && v.state == "waiting").count(),
            channel: c.clone(),
        })
        .collect();
    let mut videos = s.videos.clone();
    videos.sort_by(|a, b| b.date.cmp(&a.date).then(b.seen.cmp(&a.seen)));
    videos.truncate(1000);
    View { enabled: s.enabled, channels, videos }
}

type R<T> = Result<T, String>;

#[tauri::command]
pub fn yt_get() -> View {
    with(|s| view_of(s))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Follow {
    pub url: String,
    /// Also download the latest this many (0 = only new uploads).
    pub latest: u32,
    pub quality: String,
    pub skip_shorts: Option<bool>,
    pub own_folder: Option<bool>,
}

#[tauri::command]
pub async fn yt_follow(follow: Follow) -> R<View> {
    let src = resolve(&follow.url).await?;
    let (kind, source) = match &src {
        Source::Channel(id) => ("channel", id.clone()),
        Source::Playlist(id) => ("playlist", id.clone()),
    };
    if with(|s| s.channels.iter().any(|c| c.source == source)) {
        return Err("You already follow that one".into());
    }
    let (name, ups) = read(&src).await.map_err(|e| format!("Found it, but couldn't read its videos: {e}"))?;
    let t = now();
    let (id, ids) = update(|s| {
        let id = s.new_id();
        s.channels.push(Channel {
            id,
            name: if name.is_empty() { source.clone() } else { name.clone() },
            kind: kind.into(),
            source: source.clone(),
            skip_shorts: follow.skip_shorts.unwrap_or(true),
            own_folder: follow.own_folder.unwrap_or(true),
            quality: if follow.quality.is_empty() { "settings".into() } else { follow.quality.clone() },
            last_check: t,
            last_ok: t,
            ..Default::default()
        });
        merge(s, id, ups, t);
        backfill(s, id, follow.latest as usize);
        let ids = if s.enabled || follow.latest > 0 { due(s, id, t) } else { vec![] };
        (id, ids)
    });
    paths::log(format!("youtube: followed {kind} {id}"));
    if !ids.is_empty() {
        tauri::async_runtime::spawn(async move {
            let _one = CHECKING.get_or_init(|| tokio::sync::Mutex::new(())).lock().await;
            let _ = carry_out(id, ids, false).await;
        });
    }
    Ok(yt_get())
}

#[tauri::command]
pub fn yt_edit(channel: Channel) -> R<View> {
    update(|s| {
        let Some(c) = s.channel_mut(channel.id) else { return Err("That channel is gone".to_string()) };
        c.name = channel.name.trim().to_string();
        c.enabled = channel.enabled;
        c.skip_shorts = channel.skip_shorts;
        c.quality = channel.quality;
        c.own_folder = channel.own_folder;
        c.refresh = if channel.refresh == 0 { 0 } else { channel.refresh.max(MIN_REFRESH) };
        Ok(())
    })?;
    Ok(yt_get())
}

#[tauri::command]
pub fn yt_remove(id: u64) -> View {
    update(|s| {
        s.channels.retain(|c| c.id != id);
        s.videos.retain(|v| v.channel != id);
    });
    yt_get()
}

#[tauri::command]
pub async fn yt_check(id: Option<u64>) -> R<View> {
    let ids: Vec<u64> = match id {
        Some(i) => vec![i],
        None => with(|s| s.channels.iter().filter(|c| c.enabled).map(|c| c.id).collect()),
    };
    let mut last_err = None;
    for i in ids {
        if let Err(e) = check(i).await {
            last_err = Some(e);
        }
    }
    match (id, last_err) {
        (Some(_), Some(e)) => Err(e),
        _ => Ok(yt_get()),
    }
}

/// Downloads one listed video now (a Short or an older one too).
#[tauri::command]
pub async fn yt_download(channel: u64, video: String) -> R<u64> {
    update(|s| {
        if let Some(v) = s.video_mut(channel, &video) {
            v.state.clear();
            v.tries = 0;
        }
    });
    let _one = CHECKING.get_or_init(|| tokio::sync::Mutex::new(())).lock().await;
    let got = carry_out(channel, vec![video.clone()], true).await?;
    got.ok_or_else(|| {
        with(|s| s.videos.iter().find(|v| v.channel == channel && v.id == video).map(|v| v.note.clone()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Couldn't add it".into())
    })
}

#[tauri::command]
pub fn yt_set_enabled(enabled: bool) -> View {
    update(|s| s.enabled = enabled);
    yt_get()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
 <link rel="self" href="http://www.youtube.com/feeds/videos.xml?channel_id=UCabcdefghijklmnopqrstuv"/>
 <id>yt:channel:abcdefghijklmnopqrstuv</id>
 <yt:channelId>abcdefghijklmnopqrstuv</yt:channelId>
 <title>Example Channel</title>
 <link rel="alternate" href="https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"/>
 <author><name>Example Channel</name><uri>https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv</uri></author>
 <published>2019-01-01T00:00:00+00:00</published>
 <entry>
  <id>yt:video:AAAAAAAAAAA</id>
  <yt:videoId>AAAAAAAAAAA</yt:videoId>
  <yt:channelId>UCabcdefghijklmnopqrstuv</yt:channelId>
  <title>Newest long video</title>
  <link rel="alternate" href="https://www.youtube.com/watch?v=AAAAAAAAAAA"/>
  <author><name>Example Channel</name></author>
  <published>2027-01-01T18:00:00+00:00</published>
  <updated>2027-01-01T19:00:00+00:00</updated>
  <media:group><media:title>Newest long video</media:title><media:thumbnail url="https://i1.ytimg.com/vi/AAAAAAAAAAA/hqdefault.jpg" width="480" height="360"/></media:group>
 </entry>
 <entry>
  <id>yt:video:BBBBBBBBBBB</id>
  <yt:videoId>BBBBBBBBBBB</yt:videoId>
  <title>A short one</title>
  <link rel="alternate" href="https://www.youtube.com/shorts/BBBBBBBBBBB"/>
  <published>2026-12-31T12:00:00+00:00</published>
 </entry>
 <entry>
  <id>yt:video:CCCCCCCCCCC</id>
  <yt:videoId>CCCCCCCCCCC</yt:videoId>
  <title>Older video</title>
  <link rel="alternate" href="https://www.youtube.com/watch?v=CCCCCCCCCCC"/>
  <published>2026-12-20T12:00:00+00:00</published>
 </entry>
</feed>"#;

    fn ups(xml: &str) -> Vec<Upload> {
        uploads_from_feed(rss::parse_feed(xml).unwrap().items)
    }

    #[test]
    fn reads_a_youtube_feed() {
        let f = rss::parse_feed(FEED).unwrap();
        assert_eq!(f.title, "Example Channel");
        let u = ups(FEED);
        assert_eq!(u.len(), 3);
        assert_eq!(u[0].id, "AAAAAAAAAAA");
        assert_eq!(u[0].url, "https://www.youtube.com/watch?v=AAAAAAAAAAA");
        assert!(!u[0].short);
        assert!(u[1].short);
        assert!(u[0].date > u[2].date && u[2].date > 0);
    }

    #[test]
    fn links() {
        let src = |t: &str| source_from_link(&normalize_link(t).unwrap());
        assert_eq!(src("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"), Some(Source::Channel("UCabcdefghijklmnopqrstuv".into())));
        assert_eq!(src("youtube.com/channel/UCabcdefghijklmnopqrstuv/videos"), Some(Source::Channel("UCabcdefghijklmnopqrstuv".into())));
        assert_eq!(src("https://www.youtube.com/playlist?list=PLx0sYbCqOb8TBPRdmBHs5Iftvv9TPboYG"), Some(Source::Playlist("PLx0sYbCqOb8TBPRdmBHs5Iftvv9TPboYG".into())));
        assert_eq!(src("https://m.youtube.com/watch?v=abc&list=PLx0sYbCqOb8TBPRdmBHs5Iftvv9TPboYG"), Some(Source::Playlist("PLx0sYbCqOb8TBPRdmBHs5Iftvv9TPboYG".into())));
        assert_eq!(src("https://www.youtube.com/feeds/videos.xml?channel_id=UCabcdefghijklmnopqrstuv"), Some(Source::Channel("UCabcdefghijklmnopqrstuv".into())));
        // Handles and video links need a look at the page.
        assert_eq!(src("https://www.youtube.com/@SomeCreator"), None);
        assert_eq!(src("@SomeCreator"), None);
        assert_eq!(normalize_link("@SomeCreator").unwrap().as_str(), "https://www.youtube.com/@SomeCreator");
        assert_eq!(src("https://www.youtube.com/watch?v=abc&list=RDabcdefghijk"), None);
        assert!(normalize_link("https://vimeo.com/channels/staffpicks").is_err());
        assert!(normalize_link("https://evil.example/youtube.com/channel/UCabcdefghijklmnopqrstuv").is_err());
        assert_eq!(Source::Channel("UCx".into()).feed_url(), "https://www.youtube.com/feeds/videos.xml?channel_id=UCx");
        assert_eq!(Source::Playlist("PLx".into()).feed_url(), "https://www.youtube.com/feeds/videos.xml?playlist_id=PLx");
    }

    #[test]
    fn finds_the_channel_in_a_page() {
        let page = r#"<html><head><link rel="canonical" href="https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"></head></html>"#;
        assert_eq!(channel_id_in_page(page).as_deref(), Some("UCabcdefghijklmnopqrstuv"));
        let watch = r#"var ytInitialPlayerResponse = {"videoDetails":{"videoId":"x","channelId":"UCzyxwvutsrqponmlkjihgfe"}}"#;
        assert_eq!(channel_id_in_page(watch).as_deref(), Some("UCzyxwvutsrqponmlkjihgfe"));
        let handle = r#"..."metadata":{"channelMetadataRenderer":{"title":"X","externalId":"UC0123456789abcdefghij-_"}}"#;
        assert_eq!(channel_id_in_page(handle).as_deref(), Some("UC0123456789abcdefghij-_"));
        assert_eq!(channel_id_in_page("<html>nothing</html>"), None);
    }

    #[test]
    fn video_ids() {
        assert_eq!(video_id("yt:video:AAAAAAAAAAA", ""), "AAAAAAAAAAA");
        assert_eq!(video_id("x", "https://www.youtube.com/watch?v=BBB&t=1"), "BBB");
        assert_eq!(video_id("x", "https://www.youtube.com/shorts/CCC"), "CCC");
    }

    fn store_with_channel(skip_shorts: bool) -> Store {
        let mut s = Store::default();
        let id = s.new_id();
        s.channels.push(Channel { id, name: "Example".into(), source: "UCabcdefghijklmnopqrstuv".into(), skip_shorts, ..Default::default() });
        s
    }

    #[test]
    fn only_new_uploads_download() {
        let mut s = store_with_channel(true);
        // First look: everything there is old.
        assert_eq!(merge(&mut s, 1, ups(FEED), 1000), 3);
        assert!(s.videos.iter().all(|v| v.state == "old"));
        assert!(due(&mut s, 1, 1000).is_empty());
        // Next look: one new upload and one new Short.
        let newer = FEED.replace("AAAAAAAAAAA", "DDDDDDDDDDD").replace("BBBBBBBBBBB", "EEEEEEEEEEE").replace("2027-01-01T18", "2027-01-02T18");
        assert_eq!(merge(&mut s, 1, ups(&newer), 2000), 2);
        let d = due(&mut s, 1, 2000);
        assert_eq!(d, vec!["DDDDDDDDDDD".to_string()]);
        let short = s.videos.iter().find(|v| v.id == "EEEEEEEEEEE").unwrap();
        assert_eq!((short.state.as_str(), short.note.as_str()), ("skipped", "Short"));
        // Seen again: nothing more.
        assert_eq!(merge(&mut s, 1, ups(&newer), 3000), 0);
    }

    #[test]
    fn shorts_when_asked() {
        let mut s = store_with_channel(false);
        merge(&mut s, 1, vec![], 1);
        merge(&mut s, 1, ups(FEED), 1000);
        assert_eq!(due(&mut s, 1, 1000).len(), 3);
    }

    #[test]
    fn latest_few_when_following() {
        let mut s = store_with_channel(true);
        merge(&mut s, 1, ups(FEED), 1000);
        backfill(&mut s, 1, 1);
        // The newest that isn't a Short.
        assert_eq!(due(&mut s, 1, 1000), vec!["AAAAAAAAAAA".to_string()]);
        let mut s = store_with_channel(true);
        merge(&mut s, 1, ups(FEED), 1000);
        backfill(&mut s, 1, 5);
        // Oldest first.
        assert_eq!(due(&mut s, 1, 1000), vec!["CCCCCCCCCCC".to_string(), "AAAAAAAAAAA".to_string()]);
    }

    #[test]
    fn retries_and_waiting() {
        let mut s = store_with_channel(true);
        merge(&mut s, 1, ups(FEED), 1000);
        let v = s.video_mut(1, "AAAAAAAAAAA").unwrap();
        v.state = "failed".into();
        v.tries = 1;
        let v = s.video_mut(1, "CCCCCCCCCCC").unwrap();
        v.state = "waiting".into();
        assert_eq!(due(&mut s, 1, 1000).len(), 2);
        s.video_mut(1, "AAAAAAAAAAA").unwrap().tries = MAX_TRIES;
        assert_eq!(due(&mut s, 1, 1000), vec!["CCCCCCCCCCC".to_string()]);
        // A premiere that never ends is given up on.
        assert!(due(&mut s, 1, 1000 + MAX_WAIT_SECS + 1).is_empty());
        assert_eq!(s.video_mut(1, "CCCCCCCCCCC").unwrap().state, "skipped");
    }

    #[test]
    fn keeps_the_list_short() {
        let mut s = store_with_channel(true);
        for i in 0..(KEEP_PER_CHANNEL + 30) {
            let u = Upload { id: format!("v{i}"), title: format!("Video {i}"), url: format!("https://www.youtube.com/watch?v=v{i}"), date: i as i64, short: false };
            merge(&mut s, 1, vec![u], i as i64);
        }
        assert_eq!(s.videos.len(), KEEP_PER_CHANNEL);
        assert!(s.videos.iter().any(|v| v.id == format!("v{}", KEEP_PER_CHANNEL + 29)));
        assert!(!s.videos.iter().any(|v| v.id == "v0"));
    }

    #[test]
    fn quality() {
        let base = MediaOptions { height: 1080, ..Default::default() };
        let c = |q: &str| Channel { quality: q.into(), ..Default::default() };
        assert_eq!(options_for(&c("settings"), &base).height, 1080);
        assert_eq!(options_for(&c("best"), &base).height, 0);
        assert_eq!(options_for(&c("720"), &base).height, 720);
        assert!(options_for(&c("audio"), &base).audio());
        assert!(!options_for(&c("2160"), &MediaOptions { mode: "audio".into(), ..Default::default() }).audio());
    }
}
