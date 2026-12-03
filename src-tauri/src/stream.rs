//! Watch while downloading: a small web server on this PC only (127.0.0.1, with a random
//! token in every address) that hands a video player the file as it downloads. When the
//! player asks for a part that isn't there yet, the request waits while Haul fetches that
//! part first: torrents through librqbit's streaming (which prioritizes the pieces being
//! read), direct and debrid downloads through extra connections at the player's position.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::model::{self, Kind, Status};

const MEDIA: &[&str] = &["mp4", "m4v", "mkv", "webm", "avi", "mov", "ts", "m2ts", "wmv", "flv", "mpg", "mpeg", "mp3", "flac", "m4a", "aac", "ogg", "opus", "wav"];
/// How long a request waits for missing data before giving up.
const WAIT_MAX: Duration = Duration::from_secs(300);

pub fn is_media(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.rsplit_once('.').is_some_and(|(_, e)| MEDIA.contains(&e))
}

fn mime(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("avi") => "video/x-msvideo",
        Some("mov") => "video/quicktime",
        Some("ts" | "m2ts") => "video/mp2t",
        Some("wmv") => "video/x-ms-wmv",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("m4a" | "aac") => "audio/mp4",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

static SERVER: OnceLock<(u16, String)> = OnceLock::new();

async fn server() -> Result<(u16, String), String> {
    if let Some(s) = SERVER.get() {
        return Ok(s.clone());
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| format!("Couldn't start the player link: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    // A token nobody else on the PC can guess, so only the players Haul starts get in.
    let token: String = {
        use sha2::{Digest, Sha256};
        let seed = format!("{:?}{}{:p}{}", std::time::SystemTime::now(), std::process::id(), &listener, port);
        hex::encode(Sha256::digest(seed.as_bytes()))[..32].to_string()
    };
    if SERVER.set((port, token.clone())).is_err() {
        return Ok(SERVER.get().cloned().unwrap_or_default());
    }
    tauri::async_runtime::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { continue };
            tokio::spawn(async move {
                let _ = handle(sock).await;
            });
        }
    });
    Ok((port, token))
}

/// What a player opens for one file of a download.
pub async fn url(id: u64, file: usize, name: &str) -> Result<String, String> {
    let (port, token) = server().await?;
    let safe: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    Ok(format!("http://127.0.0.1:{port}/{token}/{id}/{file}/{safe}"))
}

/// The file to play in a download: the item itself, or a torrent's biggest selected video.
pub fn pick(it: &model::Item) -> Option<(usize, String, u64)> {
    match it.kind {
        Kind::Http => is_media(&it.file_name).then(|| (0, it.file_name.clone(), it.size)),
        Kind::Torrent => crate::torrent::files(&it.info_hash)
            .iter()
            .enumerate()
            .filter(|(i, (p, _))| it.file_prio.get(*i).copied().unwrap_or(1) > 0 && is_media(p))
            .max_by_key(|(_, (_, size))| *size)
            .map(|(i, (p, size))| (i, p.replace('\\', "/"), *size)),
        _ => None,
    }
}

/// Parses "bytes=a-b" / "bytes=a-" / "bytes=-n" against a length: (start, end exclusive).
pub fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let r = h.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = r.split_once('-')?;
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len)
    } else {
        let s: u64 = a.parse().ok()?;
        let e = if b.is_empty() { len } else { b.parse::<u64>().ok()?.saturating_add(1).min(len) };
        (s, e)
    };
    (start < end && start < len).then_some((start, end))
}

async fn handle(mut sock: TcpStream) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tokio::time::timeout(Duration::from_secs(15), sock.read(&mut chunk)).await.map_err(|_| std::io::ErrorKind::TimedOut)??;
        if n == 0 || buf.len() > 16 << 10 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let range = lines.find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("range")).map(|(_, v)| v.trim().to_string()));
    let bits: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let token_ok = SERVER.get().is_some_and(|(_, t)| bits.first() == Some(&t.as_str()));
    let (Some(id), Some(file)) = (bits.get(1).and_then(|s| s.parse::<u64>().ok()), bits.get(2).and_then(|s| s.parse::<usize>().ok())) else {
        return reply(&mut sock, "404 Not Found").await;
    };
    if !token_ok || !(method == "GET" || method == "HEAD") {
        return reply(&mut sock, "404 Not Found").await;
    }
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return reply(&mut sock, "404 Not Found").await };
    let Some((_, name, len)) = pick(&it).filter(|p| it.kind != Kind::Torrent || p.0 == file) else { return reply(&mut sock, "404 Not Found").await };
    if len == 0 {
        return reply(&mut sock, "404 Not Found").await;
    }
    let (start, end) = match &range {
        Some(r) => match parse_range(r, len) {
            Some(x) => x,
            None => {
                let h = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                return sock.write_all(h.as_bytes()).await;
            }
        },
        None => (0, len),
    };
    let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
    let mut h = format!("HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n", mime(&name), end - start);
    if range.is_some() {
        h += &format!("Content-Range: bytes {start}-{}/{len}\r\n", end - 1);
    }
    h += "\r\n";
    sock.write_all(h.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }
    match it.kind {
        Kind::Torrent => send_torrent(&mut sock, &it.info_hash, file, start, end).await,
        _ => send_http(&mut sock, id, start, end).await,
    }
}

async fn reply(sock: &mut TcpStream, status: &str) -> std::io::Result<()> {
    sock.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await
}

async fn send_torrent(sock: &mut TcpStream, hash: &str, file: usize, start: u64, end: u64) -> std::io::Result<()> {
    let Some(h) = crate::torrent::handle(hash) else { return Ok(()) };
    let mut f = h.stream(file).await.map_err(std::io::Error::other)?;
    f.seek(std::io::SeekFrom::Start(start)).await?;
    let mut left = end - start;
    let mut buf = vec![0u8; 256 << 10];
    while left > 0 {
        let want = (left as usize).min(buf.len());
        let n = tokio::time::timeout(WAIT_MAX, f.read(&mut buf[..want])).await.map_err(|_| std::io::ErrorKind::TimedOut)??;
        if n == 0 {
            break;
        }
        sock.write_all(&buf[..n]).await?;
        left -= n as u64;
    }
    Ok(())
}

/// Where a direct download's bytes are right now, and how many are readable from `pos`.
fn http_state(id: u64, pos: u64) -> Option<(PathBuf, u64, bool)> {
    let it = model::with(|st| st.get(id).cloned())?;
    let finished = it.status == Status::Completed || (it.done >= it.size && it.size > 0 && it.segments.is_empty());
    let final_path = it.file_path();
    if finished && final_path.exists() {
        return Some((final_path, it.size.saturating_sub(pos), true));
    }
    let segs = crate::engine::http_segments(id).unwrap_or(it.segments);
    Some((crate::http::part_path(&final_path), crate::http::available(&segs, pos), false))
}

async fn send_http(sock: &mut TcpStream, id: u64, start: u64, end: u64) -> std::io::Result<()> {
    let mut pos = start;
    let mut buf = vec![0u8; 256 << 10];
    let mut open: Option<(PathBuf, tokio::fs::File)> = None;
    let result = async {
        while pos < end {
            let waited = Instant::now();
            let (path, avail) = loop {
                let Some((path, avail, _)) = http_state(id, pos) else { return Ok(()) };
                if avail > 0 {
                    break (path, avail);
                }
                // Not there yet: ask for it first, then wait.
                crate::engine::http_focus(id, pos);
                if waited.elapsed() > WAIT_MAX {
                    return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            };
            if open.as_ref().map(|(p, _)| p != &path).unwrap_or(true) {
                open = Some((path.clone(), tokio::fs::File::open(&path).await?));
            }
            let f = &mut open.as_mut().unwrap().1;
            f.seek(std::io::SeekFrom::Start(pos)).await?;
            let want = (end - pos).min(avail).min(buf.len() as u64) as usize;
            let n = f.read(&mut buf[..want]).await?;
            if n == 0 {
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            }
            sock.write_all(&buf[..n]).await?;
            pos += n as u64;
            // Keep the download a little ahead of the player.
            crate::engine::http_focus(id, pos + (8 << 20));
        }
        Ok(())
    }
    .await;
    crate::engine::http_focus(id, u64::MAX);
    result
}

/// Players Haul can hand a link to, best first. None found: the default browser plays it
/// (fine for MP4 and WebM; MKV needs a player like VLC).
pub fn find_player() -> Option<(String, PathBuf)> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut tries: Vec<(&str, PathBuf)> = Vec::new();
    for base in [env("ProgramFiles"), env("ProgramFiles(x86)"), env("LOCALAPPDATA").map(|p| p.join("Programs"))].into_iter().flatten() {
        tries.push(("VLC", base.join("VideoLAN/VLC/vlc.exe")));
        tries.push(("mpv", base.join("mpv/mpv.exe")));
        tries.push(("PotPlayer", base.join("DAUM/PotPlayer/PotPlayerMini64.exe")));
        tries.push(("PotPlayer", base.join("PotPlayer/PotPlayerMini64.exe")));
        tries.push(("MPC-HC", base.join("MPC-HC/mpc-hc64.exe")));
        tries.push(("MPC-BE", base.join("MPC-BE x64/mpc-be64.exe")));
    }
    if let Some(home) = env("USERPROFILE") {
        tries.push(("mpv", home.join("scoop/apps/mpv/current/mpv.exe")));
    }
    tries.into_iter().find(|(_, p)| p.is_file()).map(|(n, p)| (n.to_string(), p))
}

/// Opens a player on the stream. Returns the player's name ("your browser" if none found).
pub fn launch(url: &str, title: &str) -> Result<String, String> {
    if let Some((name, exe)) = find_player() {
        let mut cmd = std::process::Command::new(&exe);
        if name == "VLC" {
            cmd.arg(format!("--meta-title={title}"));
        }
        cmd.arg(url);
        cmd.spawn().map_err(|e| format!("Couldn't open {name}: {e}"))?;
        return Ok(name);
    }
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| e.to_string())?;
    Ok("your browser".into())
}

#[allow(dead_code)]
pub fn exists(p: &Path) -> bool {
    p.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Some((0, 100)));
        assert_eq!(parse_range("bytes=10-19", 100), Some((10, 20)));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 100)));
        assert_eq!(parse_range("bytes=50-500", 100), Some((50, 100)));
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("items=0-1", 100), None);
        assert!(is_media("Movie.2026.2160p.MKV") && !is_media("setup.exe"));
        assert_eq!(mime("a.mp4"), "video/mp4");
    }

    #[test]
    fn serves_a_file_as_it_downloads() {
        // A direct download in progress: first 1000 bytes done, the rest arrives later.
        let dir = std::env::temp_dir().join(format!("haul-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0..4000u32).map(|i| (i % 251) as u8).collect();
        let final_path = dir.join("clip.mp4");
        let part = crate::http::part_path(&final_path);
        let mut partial = data.clone();
        partial[1000..].fill(0);
        std::fs::write(&part, &partial).unwrap();
        let id = model::with(|st| {
            st.insert(model::Item {
                kind: Kind::Http,
                name: "clip.mp4".into(),
                file_name: "clip.mp4".into(),
                save_dir: dir.to_string_lossy().to_string(),
                size: 4000,
                done: 1000,
                status: Status::Downloading,
                segments: vec![model::Segment { start: 0, end: 4000, done: 1000 }],
                ..Default::default()
            })
        });
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let link = url(id, 0, "clip.mp4").await.unwrap();
            let (port, token) = SERVER.get().cloned().unwrap();
            // The rest "downloads" in 300 ms; the request waits for it.
            let full = data.clone();
            let p2 = part.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                std::fs::write(&p2, &full).unwrap();
                model::with(|st| st.get_mut(id).map(|i| i.segments = vec![model::Segment { start: 0, end: 4000, done: 4000 }]));
            });
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET /{token}/{id}/0/clip.mp4 HTTP/1.1\r\nHost: x\r\nRange: bytes=500-2499\r\n\r\n").as_bytes()).await.unwrap();
            let mut got = Vec::new();
            s.read_to_end(&mut got).await.unwrap();
            let split = got.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let head = String::from_utf8_lossy(&got[..split]).to_string();
            assert!(head.starts_with("HTTP/1.1 206"), "{head}");
            assert!(head.contains("Content-Range: bytes 500-2499/4000"), "{head}");
            assert_eq!(&got[split + 4..], &data[500..2500]);
            // Wrong token: nothing.
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET /nope/{id}/0/clip.mp4 HTTP/1.1\r\n\r\n").as_bytes()).await.unwrap();
            let mut got = Vec::new();
            s.read_to_end(&mut got).await.unwrap();
            assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 404"));
            assert!(link.contains(&token));
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
