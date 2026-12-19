//! Haul on Isle (github.com/larosa023/Isle), the Dynamic Island for Windows, while it's running:
//! a live card for what's downloading (progress, speed, time left, Pause / Resume), and finished
//! downloads with Open / Show in folder instead of a Windows notification. Everything stays on
//! this PC (127.0.0.1). Button presses come back through a tiny listener on a random local port.

use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::model::{self, Status};
use crate::{engine, paths, settings};

/// Isle answered the last check.
static CONNECTED: AtomicBool = AtomicBool::new(false);
static CALLBACK_PORT: AtomicU16 = AtomicU16::new(0);
static NOTE: AtomicU64 = AtomicU64::new(0);
static SECRET: OnceLock<String> = OnceLock::new();
/// Paused from Isle: the card keeps showing them (with Resume) until they're resumed.
static PAUSED_HERE: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

const ACTIVE_ID: &str = "downloads";

fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(800))
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_default()
    })
}

/// Isle's API port, from Isle's own settings (47820 unless changed).
fn base() -> String {
    let mut port = 47820u16;
    if let Ok(appdata) = std::env::var("APPDATA") {
        let file = std::path::Path::new(&appdata).join("Isle").join("settings.json");
        if let Some(Value::Object(m)) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            if let Some(p) = m.iter().find(|(k, _)| k.eq_ignore_ascii_case("ApiPort")).and_then(|(_, v)| v.as_u64()) {
                if (1025..65536).contains(&p) {
                    port = p as u16;
                }
            }
        }
    }
    format!("http://127.0.0.1:{port}")
}

fn wanted() -> bool {
    settings::with(|s| s.show_on_isle)
}

/// Isle is running and the setting is on.
pub fn active() -> bool {
    wanted() && CONNECTED.load(Ordering::Relaxed)
}

/// Starts the button listener and the card loop. Call once at startup.
pub fn start() {
    let _ = SECRET.set(make_secret());
    std::thread::spawn(listen);
    tauri::async_runtime::spawn(run());
}

fn make_secret() -> String {
    use std::hash::BuildHasher;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let a = std::collections::hash_map::RandomState::new().hash_one(t);
    let b = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    format!("{a:016x}{b:016x}")
}

async fn send(method: reqwest::Method, path: &str, body: Option<&Value>) -> bool {
    let mut req = client().request(method, format!("{}{path}", base()));
    if let Some(b) = body {
        req = req.json(b);
    }
    match req.send().await {
        Ok(r) => r.status().is_success(),
        Err(_) => false,
    }
}

async fn probe() -> bool {
    let ok = send(reqwest::Method::GET, "/v1/status", None).await;
    CONNECTED.store(ok, Ordering::Relaxed);
    ok
}

async fn run() {
    let mut last_probe: Option<Instant> = None;
    let mut shown = false;
    let mut last_body = String::new();
    let mut last_sent = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if !wanted() {
            if shown && CONNECTED.load(Ordering::Relaxed) {
                send(reqwest::Method::DELETE, &format!("/v1/activities/Haul/{ACTIVE_ID}"), None).await;
            }
            shown = false;
            continue;
        }
        if !CONNECTED.load(Ordering::Relaxed) || last_probe.map_or(true, |t| t.elapsed() > Duration::from_secs(10)) {
            last_probe = Some(Instant::now());
            if !probe().await {
                shown = false;
                continue;
            }
        }

        match card() {
            Some(body) => {
                let text = body.to_string();
                // Unchanged cards are re-sent now and then so they don't time out on Isle.
                if text != last_body || last_sent.elapsed() > Duration::from_secs(20) || !shown {
                    let ok = send(reqwest::Method::POST, "/v1/activities", Some(&body)).await;
                    CONNECTED.store(ok, Ordering::Relaxed);
                    shown = ok;
                    last_body = text;
                    last_sent = Instant::now();
                }
            }
            None if shown => {
                send(reqwest::Method::DELETE, &format!("/v1/activities/Haul/{ACTIVE_ID}"), None).await;
                shown = false;
                last_body.clear();
            }
            None => {}
        }
    }
}

struct Live {
    id: u64,
    name: String,
    status: Status,
    paused: bool,
    size: u64,
    done: u64,
    speed: u64,
    eta: i64,
}

/// The card for what's downloading now, or None when nothing is.
fn card() -> Option<Value> {
    let mine = PAUSED_HERE.lock().clone().unwrap_or_default();
    let live: Vec<Live> = model::with(|s| {
        s.items
            .iter()
            .filter(|i| matches!(i.status, Status::Downloading | Status::Metadata | Status::Checking) || (i.paused && mine.contains(&i.id)))
            .map(|i| Live { id: i.id, name: i.name.clone(), status: i.status, paused: i.paused, size: i.size, done: i.done, speed: i.speed_down, eta: i.eta })
            .collect()
    });
    // Resumed elsewhere, finished or removed: stop holding them.
    if let Some(set) = PAUSED_HERE.lock().as_mut() {
        set.retain(|id| live.iter().any(|l| l.id == *id && l.paused));
    }
    if live.is_empty() {
        return None;
    }

    let all_paused = live.iter().all(|l| l.paused);
    let size: u64 = live.iter().map(|l| l.size).sum();
    let done: u64 = live.iter().map(|l| l.done.min(l.size.max(l.done))).sum();
    let speed: u64 = live.iter().filter(|l| !l.paused).map(|l| l.speed).sum();
    let progress = if size > 0 { Some((done as f64 / size as f64).clamp(0.0, 1.0)) } else { None };
    let pct = progress.map(|p| format!("{}%", (p * 100.0).floor() as u32));
    let eta = live.iter().filter(|l| !l.paused && l.eta > 0).map(|l| l.eta).max();

    let (title, subtitle) = if live.len() == 1 {
        let l = &live[0];
        let sub = if l.paused {
            format!("Paused \u{00B7} {}", of(l.done, l.size))
        } else {
            match l.status {
                Status::Metadata => "Finding the torrent's files\u{2026}".to_string(),
                Status::Checking => "Checking what's already on disk\u{2026}".to_string(),
                _ => format!("{} \u{00B7} {}/s", of(l.done, l.size), bytes(l.speed)),
            }
        };
        (l.name.clone(), sub)
    } else {
        let sub = if all_paused {
            "All paused".to_string()
        } else {
            format!("{}/s{}", bytes(speed), eta.map(|e| format!(" \u{00B7} {} left", left(e))).unwrap_or_default())
        };
        (format!("{} downloads", live.len()), sub)
    };

    let ids: Vec<u64> = live.iter().map(|l| l.id).collect();
    let (pause_action, pause_label, pause_glyph) = if all_paused {
        (if live.len() == 1 { format!("resume/{}", ids[0]) } else { "resumeall/0".into() }, "Resume", "E768")
    } else {
        (if live.len() == 1 { format!("pause/{}", ids[0]) } else { "pauseall/0".into() }, if live.len() == 1 { "Pause" } else { "Pause all" }, "E769")
    };

    let trailing = if all_paused {
        "Paused".to_string()
    } else {
        eta.map(left).or(pct.clone()).unwrap_or_default()
    };

    let mut body = json!({
        "app": "Haul",
        "id": ACTIVE_ID,
        "title": title,
        "subtitle": subtitle,
        "glyph": "download",
        "accent": "#4F7CFF",
        "live": !all_paused,
        "priority": 66,
        "ttl": 60,
        "trailing": trailing,
        "badge": pct.clone().unwrap_or_default(),
        "openCallback": callback("show/0"),
        "actions": [
            { "label": pause_label, "glyph": pause_glyph, "callback": callback(&pause_action), "primary": true },
            { "label": "Haul", "glyph": "open", "callback": callback("show/0") },
        ],
    });
    if let Some(p) = progress {
        body["progress"] = json!(p);
        body["progressLeft"] = json!(bytes(done));
        body["progressRight"] = json!(bytes(size));
    }
    if let Some(icon) = icon() {
        body["image"] = json!(icon);
    }
    Some(body)
}

/// Haul's icon (written next to its data by notify::register).
fn icon() -> Option<String> {
    let p = paths::get().data.join("haul-icon.png");
    p.exists().then(|| p.to_string_lossy().to_string())
}

/// A Haul notification on Isle. Returns false when Isle isn't showing it (show a toast instead).
/// `actions`: Open and Show in folder for item `id`.
pub fn notify(id: u64, title: &str, body: &str, actions: bool) -> bool {
    if !active() {
        return false;
    }
    let n = NOTE.fetch_add(1, Ordering::Relaxed);
    let good = actions;
    let mut payload = json!({
        "app": "Haul",
        "id": format!("note-{id}-{n}"),
        "title": title,
        "subtitle": body,
        "glyph": if good { "check" } else { "warning" },
        "accent": if good { "#30D158" } else { "#FF9F0A" },
        "priority": if good { 82 } else { 86 },
        "ttl": if good { 10 } else { 14 },
        "peek": true,
        "openCallback": if actions { callback(&format!("open/{id}")) } else { callback("show/0") },
        "actions": if actions {
            json!([
                { "label": "Open", "glyph": "open", "callback": callback(&format!("open/{id}")), "primary": true, "dismiss": true },
                { "label": "Show in folder", "glyph": "folder", "callback": callback(&format!("folder/{id}")), "dismiss": true },
            ])
        } else {
            json!([{ "label": "Open Haul", "glyph": "open", "callback": callback("show/0"), "primary": true, "dismiss": true }])
        },
    });
    if let Some(icon) = icon() {
        payload["image"] = json!(icon);
    }
    let (t, b) = (title.to_string(), body.to_string());
    tauri::async_runtime::spawn(async move {
        if !send(reqwest::Method::POST, "/v1/activities", Some(&payload)).await {
            CONNECTED.store(false, Ordering::Relaxed);
            crate::notify::toast(id, &t, &b, actions);
        }
    });
    true
}

fn callback(action: &str) -> Option<String> {
    let port = CALLBACK_PORT.load(Ordering::Relaxed);
    let secret = SECRET.get()?;
    (port != 0).then(|| format!("http://127.0.0.1:{port}/isle/{secret}/{action}"))
}

// ───────────────────────────── button presses from Isle ─────────────────────────────

fn listen() {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else { return };
    if let Ok(addr) = listener.local_addr() {
        CALLBACK_PORT.store(addr.port(), Ordering::Relaxed);
    }
    for stream in listener.incoming().flatten() {
        std::thread::spawn(move || handle(stream));
    }
}

fn handle(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]).to_string();
    let first = head.lines().next().unwrap_or("");
    let mut parts = first.split(' ');
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    // Only POSTs without a browser Origin, i.e. from Isle itself, with this run's secret.
    let from_page = head.lines().any(|l| l.to_ascii_lowercase().starts_with("origin:"));
    let prefix = format!("/isle/{}/", SECRET.get().map(String::as_str).unwrap_or("-"));
    let ok = method == "POST" && !from_page && path.starts_with(&prefix);
    let status = if ok { "204 No Content" } else { "404 Not Found" };
    let _ = stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
    if !ok {
        return;
    }
    let rest = &path[prefix.len()..];
    let (action, id) = rest.split_once('/').unwrap_or((rest, "0"));
    let id: u64 = id.parse().unwrap_or(0);
    act(action, id);
}

fn act(action: &str, id: u64) {
    let paused_here = || {
        let mut g = PAUSED_HERE.lock();
        g.get_or_insert_with(HashSet::new).clone()
    };
    match action {
        "pause" if id != 0 => {
            PAUSED_HERE.lock().get_or_insert_with(HashSet::new).insert(id);
            tauri::async_runtime::spawn(engine::pause(vec![id]));
        }
        "resume" if id != 0 => {
            PAUSED_HERE.lock().get_or_insert_with(HashSet::new).remove(&id);
            engine::resume(vec![id]);
        }
        "pauseall" => {
            let ids: Vec<u64> = model::with(|s| {
                s.items.iter().filter(|i| matches!(i.status, Status::Downloading | Status::Metadata | Status::Checking)).map(|i| i.id).collect()
            });
            PAUSED_HERE.lock().get_or_insert_with(HashSet::new).extend(ids.iter().copied());
            tauri::async_runtime::spawn(engine::pause(ids));
        }
        "resumeall" => {
            let ids: Vec<u64> = paused_here().into_iter().collect();
            PAUSED_HERE.lock().get_or_insert_with(HashSet::new).clear();
            engine::resume(ids);
        }
        "open" if id != 0 => crate::commands::open_item_path(id),
        "folder" if id != 0 => crate::commands::reveal_item(id),
        "show" => crate::show_main_window(),
        _ => {}
    }
}

// ───────────────────────────── text ─────────────────────────────

fn bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", U[i])
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn of(done: u64, size: u64) -> String {
    if size > 0 { format!("{} of {}", bytes(done.min(size)), bytes(size)) } else { bytes(done) }
}

fn left(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", (s + 30) / 60)
    } else {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    }
}
