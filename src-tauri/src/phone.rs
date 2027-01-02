//! Send links from your phone: a small web page Haul serves on your home network.
//!
//! Off until you turn it on in Settings › Phone. Then Haul listens on your network (port 17772
//! by default) and shows a QR code. Scanning it opens a page on the phone where you paste a
//! link and tap Send; an iPhone Shortcut can also send from the Share menu.
//!
//! Safety:
//! - Every request needs the pairing key that's in the QR code (random, 144 bits, compared in
//!   constant time). "New code" makes a new key, and old phone links stop working.
//! - Only devices on your own network are answered (private, link-local, VPN ranges); anything
//!   from the internet is dropped, even if a router forwards the port.
//! - Wrong keys are counted per device: after 10 in 10 minutes that device is ignored for a while.
//! - Only http(s) and magnet links are accepted, and they go through the same checks as any
//!   other download (the safety scan included).

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::{engine, model, paths, settings};

pub const DEFAULT_PORT: u16 = 17772;
const PAGE: &str = include_str!("phone.html");
const ICON: &[u8] = include_bytes!("../icons/128x128@2x.png");
const MAX_BODY: usize = 64 * 1024;
const MAX_FAILS: u32 = 10;
const FAIL_WINDOW: Duration = Duration::from_secs(600);
const KEEP_RECENT: usize = 20;

// ---------------------------------------------------------------- pairing key

/// A new random pairing key: 18 bytes as 24 URL-safe characters.
pub fn new_key() -> String {
    use base64::Engine;
    let mut b = [0u8; 18];
    if getrandom::getrandom(&mut b).is_err() {
        // Practically never; still unguessable enough from outside the PC.
        use sha2::{Digest, Sha256};
        let seed = format!("{:?}{}{:?}", std::time::SystemTime::now(), std::process::id(), Instant::now());
        b.copy_from_slice(&Sha256::digest(seed.as_bytes())[..18]);
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// The current key, made on first use.
pub fn key() -> String {
    let k = settings::with(|s| s.phone_key.clone());
    if !k.is_empty() {
        return k;
    }
    settings::update(|s| {
        if s.phone_key.is_empty() {
            s.phone_key = new_key();
        }
    })
    .phone_key
}

/// Compares in constant time, so the key can't be guessed one letter at a time.
pub fn key_ok(given: &str, expected: &str) -> bool {
    if expected.len() < 16 || given.len() != expected.len() {
        return false;
    }
    given.bytes().zip(expected.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

// ---------------------------------------------------------------- who may connect

/// Devices on your own network: this PC, private and link-local addresses, and the 100.64/10
/// range VPNs like Tailscale use. Public internet addresses are refused.
pub fn peer_ok(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_ok(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4_ok(v4);
            }
            let s = v6.segments();
            v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

fn v4_ok(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64)
}

static FAILS: OnceLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = OnceLock::new();

fn fails() -> &'static Mutex<HashMap<IpAddr, (u32, Instant)>> {
    FAILS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn locked_out(ip: IpAddr) -> bool {
    let mut m = fails().lock();
    match m.get(&ip) {
        Some((n, since)) if since.elapsed() < FAIL_WINDOW => *n >= MAX_FAILS,
        Some(_) => {
            m.remove(&ip);
            false
        }
        None => false,
    }
}

fn note_fail(ip: IpAddr) {
    let mut m = fails().lock();
    let e = m.entry(ip).or_insert((0, Instant::now()));
    if e.1.elapsed() >= FAIL_WINDOW {
        *e = (0, Instant::now());
    }
    e.0 += 1;
    if e.0 == MAX_FAILS {
        paths::log(format!("phone: {ip} sent {MAX_FAILS} wrong pairing keys; ignoring it for a while"));
    }
}

// ---------------------------------------------------------------- what the phone sent

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sent {
    pub at: i64,
    pub url: String,
    pub name: String,
    /// The download in Haul (0 = none).
    pub item: u64,
    pub error: String,
}

static RECENT: OnceLock<Mutex<VecDeque<Sent>>> = OnceLock::new();

fn recent() -> &'static Mutex<VecDeque<Sent>> {
    RECENT.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn remember(s: Sent) {
    let mut r = recent().lock();
    r.push_front(s);
    r.truncate(KEEP_RECENT);
}

/// The first link in what was shared: the Share menu often sends "Title https://…".
pub fn first_link(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() > 16 * 1024 {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let start = ["https://", "http://", "magnet:?"].iter().filter_map(|p| lower.find(p)).min()?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || c == '"' || c == '<' || c == '>').unwrap_or(rest.len());
    let link = rest[..end].trim_end_matches([')', ']', ',', '.', '!', '?', '\'']);
    if link.starts_with("magnet:") {
        return Some(link.to_string());
    }
    let u = url::Url::parse(link).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(|h| h.is_empty()) {
        return None;
    }
    Some(link.to_string())
}

/// What Haul does with a link from the phone.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Route {
    Torrent,
    Video,
    File,
}

pub fn route(link: &str) -> Route {
    let l = link.to_ascii_lowercase();
    let path = l.split(['?', '#']).next().unwrap_or("");
    if l.starts_with("magnet:") || path.ends_with(".torrent") {
        Route::Torrent
    } else if crate::media::is_media_site(link) || crate::media::is_stream(link) {
        Route::Video
    } else {
        Route::File
    }
}

/// Starts the download. Nobody may be at the PC, so no window asks anything: it uses your
/// usual settings (video quality from Settings › Video & music, torrents as Settings say).
pub async fn add(text: &str) -> Result<Sent, String> {
    let link = first_link(text).ok_or("That doesn't look like a link. Send one that starts with https:// or magnet:")?;
    let at = chrono::Utc::now().timestamp();
    let res: Result<(u64, String), String> = async {
        match route(&link) {
            Route::Torrent => {
                let r = crate::commands::add_torrent(engine::TorrentAdd { source: link.clone(), direct: true, ..Default::default() }).await?;
                let name = model::with(|st| st.get(r.id).map(|i| i.name.clone())).unwrap_or_else(|| "Torrent".into());
                if r.existing {
                    return Err(format!("Already in Haul: {name}"));
                }
                Ok((r.id, name))
            }
            Route::Video => {
                let options = settings::with(|s| s.media_defaults.clone());
                let id = engine::add_media(engine::MediaAdd { url: link.clone(), options, ..Default::default() })?;
                let name = model::with(|st| st.get(id).map(|i| i.name.clone())).unwrap_or_else(|| "Video".into());
                Ok((id, name))
            }
            Route::File => {
                if let Some(id) = engine::duplicate_of(&link, "") {
                    let name = model::with(|st| st.get(id).map(|i| i.name.clone())).unwrap_or_default();
                    return Err(format!("Already in Haul: {name}"));
                }
                let id = crate::commands::add_http(engine::HttpAdd { url: link.clone(), ..Default::default() }).await?;
                let name = model::with(|st| st.get(id).map(|i| i.name.clone())).unwrap_or_else(|| "File".into());
                Ok((id, name))
            }
        }
    }
    .await;
    match res {
        Ok((id, name)) => {
            paths::log(format!("phone: added {}", crate::sorter::site(&link)));
            engine::toast(format!("From your phone: {name}"), "info");
            engine::emit("select", id);
            if settings::with(|s| s.notify_complete) {
                crate::notify::show(id, "From your phone", &name, false);
            }
            let s = Sent { at, url: link, name, item: id, error: String::new() };
            remember(s.clone());
            Ok(s)
        }
        Err(e) => {
            remember(Sent { at, url: link.clone(), name: String::new(), item: 0, error: e.clone() });
            Err(e)
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RecentView {
    at: i64,
    url: String,
    name: String,
    /// "queued", "downloading", "done", "paused", "failed", "removed"
    state: String,
    percent: u32,
    error: String,
}

fn recent_view() -> Vec<RecentView> {
    let list: Vec<Sent> = recent().lock().iter().cloned().collect();
    list.into_iter()
        .map(|s| {
            let live = (s.item != 0)
                .then(|| model::with(|st| st.get(s.item).map(|i| (i.name.clone(), i.status, i.done, i.size, i.error.clone()))))
                .flatten();
            let (name, state, percent, error) = match live {
                Some((name, status, done, size, err)) => {
                    use model::Status::*;
                    let state = match status {
                        Queued | Metadata | Checking => "queued",
                        Downloading => "downloading",
                        Seeding | Completed => "done",
                        Paused => "paused",
                        Error => "failed",
                    };
                    let pct = if state == "done" { 100 } else { (done.min(size) * 100).checked_div(size).unwrap_or(0) as u32 };
                    (name, state.to_string(), pct, err)
                }
                None if s.item != 0 => (s.name.clone(), "removed".into(), 0, String::new()),
                None => (s.name.clone(), "failed".into(), 0, s.error.clone()),
            };
            RecentView { at: s.at, url: s.url, name, state, percent, error }
        })
        .collect()
}

// ---------------------------------------------------------------- addresses and the QR code

/// This PC's addresses a phone on the same network can use, the likeliest first.
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    if let Ok(i) = netdev::get_default_interface() {
        for n in &i.ipv4 {
            let a = n.addr();
            if v4_ok(a) && !a.is_loopback() && !a.is_link_local() {
                out.push(a);
            }
        }
    }
    for i in netdev::get_interfaces() {
        if i.is_loopback() || !i.is_up() {
            continue;
        }
        for n in &i.ipv4 {
            let a = n.addr();
            if v4_ok(a) && !a.is_loopback() && !a.is_link_local() && !out.contains(&a) {
                out.push(a);
            }
        }
    }
    out
}

/// A QR code as an SVG (black on white with a quiet zone, so any camera reads it).
pub fn qr_svg(text: &str) -> Result<String, String> {
    let code = qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::M).map_err(|e| e.to_string())?;
    let w = code.width();
    let colors = code.to_colors();
    let q = 4; // quiet zone
    let size = w + 2 * q;
    let mut path = String::new();
    for y in 0..w {
        for x in 0..w {
            if colors[y * w + x] == qrcode::Color::Dark {
                path.push_str(&format!("M{},{}h1v1h-1z", x + q, y + q));
            }
        }
    }
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" shape-rendering="crispEdges"><rect width="{size}" height="{size}" fill="#fff"/><path d="{path}" fill="#000"/></svg>"##
    ))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub enabled: bool,
    /// The address to open on the phone (what the QR code holds). Empty when no network.
    pub url: String,
    /// Other addresses of this PC, if the first doesn't work.
    pub others: Vec<String>,
    pub qr: String,
    pub port: u16,
    /// Listening right now.
    pub listening: bool,
    /// Why it isn't listening.
    pub error: String,
}

static STATE: OnceLock<Mutex<(bool, String)>> = OnceLock::new();

fn state() -> &'static Mutex<(bool, String)> {
    STATE.get_or_init(|| Mutex::new((false, String::new())))
}

fn page_url(ip: Ipv4Addr, port: u16, key: &str) -> String {
    format!("http://{ip}:{port}/?k={key}")
}

#[tauri::command]
pub fn phone_info() -> Info {
    let (enabled, port) = settings::with(|s| (s.phone_enabled, s.phone_port));
    let (listening, error) = state().lock().clone();
    if !enabled {
        return Info { enabled, url: String::new(), others: vec![], qr: String::new(), port, listening: false, error: String::new() };
    }
    let key = key();
    let addrs = lan_addresses();
    let url = addrs.first().map(|a| page_url(*a, port, &key)).unwrap_or_default();
    let qr = if url.is_empty() { String::new() } else { qr_svg(&url).unwrap_or_default() };
    let others = addrs.iter().skip(1).map(|a| page_url(*a, port, &key)).collect();
    Info { enabled, url, others, qr, port, listening, error }
}

/// Makes a new pairing key: phones with the old link have to scan again.
#[tauri::command]
pub fn phone_new_key() -> Info {
    let k = new_key();
    settings::update(move |s| s.phone_key = k);
    paths::log("phone: made a new pairing key");
    phone_info()
}

#[tauri::command]
pub fn phone_recent() -> Vec<Sent> {
    recent().lock().iter().cloned().collect()
}

// ---------------------------------------------------------------- the server

pub async fn serve() {
    let mut bound_port = 0u16;
    let mut listener: Option<TcpListener> = None;
    loop {
        let (enabled, port) = settings::with(|s| (s.phone_enabled, s.phone_port));
        if !enabled {
            if listener.take().is_some() {
                paths::log("phone: stopped listening");
            }
            bound_port = 0;
            *state().lock() = (false, String::new());
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        if listener.is_none() || bound_port != port {
            listener = None;
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await {
                Ok(l) => {
                    listener = Some(l);
                    bound_port = port;
                    let _ = key();
                    *state().lock() = (true, String::new());
                    paths::log(format!("phone: listening on port {port}"));
                }
                Err(e) => {
                    *state().lock() = (false, format!("Port {port} is in use or blocked ({e}). Pick another port."));
                    paths::log(format!("phone: can't listen on {port}: {e}"));
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
            }
        }
        let l = listener.as_ref().unwrap();
        if let Ok(Ok((sock, addr))) = tokio::time::timeout(Duration::from_secs(2), l.accept()).await {
            let ip = addr.ip();
            if !peer_ok(ip) || locked_out(ip) {
                drop(sock);
                continue;
            }
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(30), handle(sock, ip)).await;
            });
        }
    }
}

/// One parsed request (only what Haul needs).
#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub content_type: String,
    pub header_key: String,
    pub body: Vec<u8>,
}

impl Request {
    /// A query value, percent-decoded.
    pub fn param(&self, name: &str) -> Option<String> {
        url::form_urlencoded::parse(self.query.as_bytes()).find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
    }

    /// The key from the header, the address (k=…), or a form / JSON body.
    pub fn key(&self) -> String {
        if !self.header_key.is_empty() {
            return self.header_key.clone();
        }
        if let Some(k) = self.param("k") {
            return k;
        }
        self.body_field("k").unwrap_or_default()
    }

    /// `url=` in the address: everything after it, so a link that has its own `&…` (a Shortcut
    /// pastes it in as it is) comes through whole.
    pub fn url_param(&self) -> Option<String> {
        let q = &self.query;
        let i = if q.starts_with("url=") { Some(0) } else { q.find("&url=").map(|i| i + 1) }?;
        let raw = &q[i + 4..];
        let decoded = percent_encoding::percent_decode_str(&raw.replace('+', "%2B")).decode_utf8_lossy().to_string();
        // Encoded once (a browser form): decode; pasted raw: keep as is.
        Some(if raw.contains("%3A") || raw.contains("%3a") || raw.contains("%2F") || raw.contains("%2f") { decoded } else { raw.to_string() })
    }

    /// A field of a JSON, form or multipart body (or the whole body for plain text "url").
    pub fn body_field(&self, name: &str) -> Option<String> {
        if self.body.is_empty() {
            return None;
        }
        let ct = self.content_type.to_ascii_lowercase();
        if ct.contains("json") {
            let v: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
            let alt = if name == "k" { "key" } else { "text" };
            return v.get(name).or_else(|| v.get(alt)).and_then(|x| x.as_str()).map(str::to_string);
        }
        if ct.contains("x-www-form-urlencoded") {
            return url::form_urlencoded::parse(&self.body).find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
        }
        if ct.contains("multipart/form-data") {
            let text = String::from_utf8_lossy(&self.body);
            let marker = format!("name=\"{name}\"");
            let at = text.find(&marker)?;
            let rest = &text[at..];
            let start = rest.find("\r\n\r\n")? + 4;
            let end = rest[start..].find("\r\n--").map(|e| start + e).unwrap_or(rest.len());
            return Some(rest[start..end].to_string());
        }
        (name == "url").then(|| String::from_utf8_lossy(&self.body).to_string())
    }
}

pub async fn read_request<R: tokio::io::AsyncRead + Unpin>(rd: R) -> std::io::Result<Request> {
    let mut rd = BufReader::new(rd);
    let mut line = String::new();
    rd.read_line(&mut line).await?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let mut req = Request { method, path, query, ..Default::default() };
    let mut len = 0usize;
    let mut total = 0;
    loop {
        let mut h = String::new();
        let n = rd.read_line(&mut h).await?;
        total += n;
        if n == 0 || h == "\r\n" || h == "\n" || total > 32_768 {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let v = v.trim().to_string();
            match k.trim().to_ascii_lowercase().as_str() {
                "content-type" => req.content_type = v,
                "content-length" => len = v.parse().unwrap_or(0),
                "x-haul-key" => req.header_key = v,
                _ => {}
            }
        }
    }
    if len > 0 && len <= MAX_BODY {
        let mut body = vec![0u8; len];
        rd.read_exact(&mut body).await?;
        req.body = body;
    }
    Ok(req)
}

async fn handle(sock: TcpStream, ip: IpAddr) -> std::io::Result<()> {
    let (rd, mut wr) = sock.into_split();
    let req = read_request(rd).await?;
    let expected = key();
    let authed = key_ok(&req.key(), &expected);
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/icon.png") => respond(&mut wr, "200 OK", "image/png", ICON).await,
        ("GET", "/") | ("GET", "/index.html") => {
            if !authed && req.param("k").is_some() {
                note_fail(ip);
            }
            // Without the key the page only says to scan the code again.
            respond(&mut wr, "200 OK", "text/html; charset=utf-8", PAGE.as_bytes()).await
        }
        ("GET", "/manifest.webmanifest") if authed => {
            let m = serde_json::json!({
                "name": "Send to Haul",
                "short_name": "Haul",
                "start_url": format!("/?k={expected}"),
                "display": "standalone",
                "background_color": "#101217",
                "theme_color": "#101217",
                "icons": [{ "src": "/icon.png", "sizes": "256x256", "type": "image/png" }],
            });
            respond(&mut wr, "200 OK", "application/manifest+json", m.to_string().as_bytes()).await
        }
        (_, "/ping") if authed => {
            let v = serde_json::json!({ "app": "haul", "version": env!("CARGO_PKG_VERSION"), "pc": pc_name() });
            respond(&mut wr, "200 OK", "application/json", v.to_string().as_bytes()).await
        }
        (_, "/recent") if authed => {
            let v = serde_json::to_vec(&recent_view()).unwrap_or_default();
            respond(&mut wr, "200 OK", "application/json", &v).await
        }
        ("GET" | "POST", "/send") if authed => {
            let text = req.body_field("url").or_else(|| req.url_param()).unwrap_or_default();
            let res = add(&text).await;
            let wants_json = req.content_type.to_ascii_lowercase().contains("json");
            if wants_json {
                let v = match &res {
                    Ok(s) => serde_json::json!({ "ok": true, "name": s.name }),
                    Err(e) => serde_json::json!({ "ok": false, "error": e }),
                };
                respond(&mut wr, if res.is_ok() { "200 OK" } else { "400 Bad Request" }, "application/json", v.to_string().as_bytes()).await
            } else {
                // A Shortcut shows this text as it is.
                let t = match &res {
                    Ok(s) => format!("Sent to Haul: {}", s.name),
                    Err(e) => format!("Haul couldn't add that: {e}"),
                };
                respond(&mut wr, "200 OK", "text/plain; charset=utf-8", t.as_bytes()).await
            }
        }
        (_, "/send" | "/recent" | "/ping" | "/manifest.webmanifest") => {
            note_fail(ip);
            respond(&mut wr, "403 Forbidden", "text/plain; charset=utf-8", b"This phone isn't paired. Scan the code in Haul's Settings > Phone again.").await
        }
        _ => respond(&mut wr, "404 Not Found", "text/plain; charset=utf-8", b"Not found").await,
    }
}

fn pc_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "your PC".into())
}

async fn respond(wr: &mut tokio::net::tcp::OwnedWriteHalf, status: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\n\
         Content-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'\r\n\r\n",
        body.len()
    );
    wr.write_all(head.as_bytes()).await?;
    wr.write_all(body).await?;
    wr.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let a = new_key();
        let b = new_key();
        assert_eq!(a.len(), 24);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert!(key_ok(&a, &a));
        assert!(!key_ok(&b, &a));
        assert!(!key_ok("", &a));
        assert!(!key_ok(&a[..23], &a));
        // An empty or too short stored key never matches, even itself.
        assert!(!key_ok("", ""));
        assert!(!key_ok("short", "short"));
    }

    #[test]
    fn only_home_network() {
        for ok in ["127.0.0.1", "192.168.1.23", "10.0.0.5", "172.16.4.2", "172.31.255.1", "169.254.3.3", "100.101.102.103", "::1", "fd12:3456::1", "fe80::1", "::ffff:192.168.1.9"] {
            assert!(peer_ok(ok.parse().unwrap()), "{ok}");
        }
        for bad in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "1.1.1.1", "2606:4700::1111", "::ffff:8.8.8.8", "203.0.113.5"] {
            assert!(!peer_ok(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn lockout_after_wrong_keys() {
        let ip: IpAddr = "192.168.77.77".parse().unwrap();
        for _ in 0..MAX_FAILS - 1 {
            note_fail(ip);
        }
        assert!(!locked_out(ip));
        note_fail(ip);
        assert!(locked_out(ip));
        assert!(!locked_out("192.168.77.78".parse().unwrap()));
    }

    #[test]
    fn links_from_shared_text() {
        assert_eq!(first_link("https://youtu.be/abc?si=x").as_deref(), Some("https://youtu.be/abc?si=x"));
        assert_eq!(first_link("Great clip! https://www.youtube.com/watch?v=abc&t=10 via app").as_deref(), Some("https://www.youtube.com/watch?v=abc&t=10"));
        assert_eq!(first_link("  (see https://example.com/file.zip).").as_deref(), Some("https://example.com/file.zip"));
        assert_eq!(first_link("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x").as_deref(), Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=x"));
        assert_eq!(first_link("HTTPS://EXAMPLE.COM/A.ISO").as_deref(), Some("HTTPS://EXAMPLE.COM/A.ISO"));
        assert_eq!(first_link("no link here"), None);
        assert_eq!(first_link("javascript:alert(1)"), None);
        assert_eq!(first_link("file:///C:/Windows/win.ini"), None);
        assert_eq!(first_link("https://"), None);
    }

    #[test]
    fn routes() {
        assert_eq!(route("magnet:?xt=urn:btih:abc"), Route::Torrent);
        assert_eq!(route("https://site.example/files/linux.torrent?x=1"), Route::Torrent);
        assert_eq!(route("https://www.youtube.com/watch?v=abc"), Route::Video);
        assert_eq!(route("https://youtu.be/abc"), Route::Video);
        assert_eq!(route("https://cdn.example/live/index.m3u8"), Route::Video);
        assert_eq!(route("https://example.com/setup.exe"), Route::File);
    }

    async fn parse(raw: &str) -> Request {
        read_request(raw.as_bytes()).await.unwrap()
    }

    #[tokio::test]
    async fn requests() {
        // The Shortcut: the shared link pasted into the address as it is.
        let r = parse("GET /send?k=KEY123&url=https://www.youtube.com/watch?v=abc&t=5 HTTP/1.1\r\nHost: x\r\n\r\n").await;
        assert_eq!(r.path, "/send");
        assert_eq!(r.key(), "KEY123");
        assert_eq!(r.url_param().as_deref(), Some("https://www.youtube.com/watch?v=abc&t=5"));
        // Encoded once.
        let r = parse("GET /send?k=K&url=https%3A%2F%2Fexample.com%2Fa%20b.zip%3Fx%3D1 HTTP/1.1\r\n\r\n").await;
        assert_eq!(r.url_param().as_deref(), Some("https://example.com/a b.zip?x=1"));
        // The page: JSON with the key in a header.
        let body = r#"{"url":"magnet:?xt=urn:btih:abc"}"#;
        let r = parse(&format!("POST /send HTTP/1.1\r\nContent-Type: application/json\r\nX-Haul-Key: KK\r\nContent-Length: {}\r\n\r\n{body}", body.len())).await;
        assert_eq!(r.key(), "KK");
        assert_eq!(r.body_field("url").as_deref(), Some("magnet:?xt=urn:btih:abc"));
        // A form.
        let body = "k=FK&url=https%3A%2F%2Fa.example%2Fx.iso";
        let r = parse(&format!("POST /send HTTP/1.1\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}", body.len())).await;
        assert_eq!(r.key(), "FK");
        assert_eq!(r.body_field("url").as_deref(), Some("https://a.example/x.iso"));
        // Multipart (Shortcuts' "Form" body).
        let body = "--XY\r\nContent-Disposition: form-data; name=\"k\"\r\n\r\nMK\r\n--XY\r\nContent-Disposition: form-data; name=\"url\"\r\n\r\nhttps://b.example/y.zip\r\n--XY--\r\n";
        let r = parse(&format!("POST /send HTTP/1.1\r\nContent-Type: multipart/form-data; boundary=XY\r\nContent-Length: {}\r\n\r\n{body}", body.len())).await;
        assert_eq!(r.key(), "MK");
        assert_eq!(r.body_field("url").as_deref(), Some("https://b.example/y.zip"));
        // A body that's too big isn't read.
        let r = parse(&format!("POST /send HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1)).await;
        assert!(r.body.is_empty());
    }

    #[test]
    fn qr_code() {
        let svg = qr_svg("http://192.168.1.20:17772/?k=abcdefghijklmnopqrstuvwx").unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("<path d=\"M"));
        // A small code (version 3 or 4) plus the quiet zone, so phones read it from a few feet away.
        assert!(svg.contains("viewBox=\"0 0 37 37\"") || svg.contains("viewBox=\"0 0 41 41\""), "{}", &svg[..100]);
    }

    #[test]
    fn page_has_no_outside_links() {
        // The key is in the page's address; nothing on the page may load from elsewhere.
        assert!(!PAGE.contains("https://") && !PAGE.contains("http://"));
    }

    /// The whole thing over a real socket: wrong key refused, right key answered, page served.
    #[tokio::test]
    async fn server_end_to_end() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        settings::update(|s| {
            s.phone_enabled = true;
            s.phone_port = port;
            s.phone_key = "0123456789abcdefABCDEF__".into();
        });
        let task = tokio::spawn(serve());
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://127.0.0.1:{port}");
        let mut up = false;
        for _ in 0..50 {
            if client.get(format!("{base}/icon.png")).send().await.is_ok() {
                up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(up, "server didn't start");
        let r = client.get(format!("{base}/ping?k=wrong")).send().await.unwrap();
        assert_eq!(r.status(), 403);
        let r = client.get(format!("{base}/ping?k=0123456789abcdefABCDEF__")).send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert!(r.text().await.unwrap().contains("\"app\":\"haul\""));
        let r = client.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(r.headers().get("referrer-policy").unwrap(), "no-referrer");
        assert!(r.text().await.unwrap().contains("Send to Haul"));
        let r = client.post(format!("{base}/send")).header("X-Haul-Key", "0123456789abcdefABCDEF__").json(&serde_json::json!({ "url": "not a link" })).send().await.unwrap();
        assert_eq!(r.status(), 400);
        assert!(r.text().await.unwrap().contains("doesn't look like a link"));
        let r = client.get(format!("{base}/recent?k=0123456789abcdefABCDEF__")).send().await.unwrap();
        let v: serde_json::Value = r.json().await.unwrap();
        assert!(v.is_array());
        settings::update(|s| s.phone_enabled = false);
        task.abort();
    }
}
