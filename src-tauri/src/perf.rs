//! Performance measurements (not run with the normal tests).
//!
//! Run with: `cargo test --release --lib perf:: -- --ignored --nocapture --test-threads=1`
//! (Linux: CPU time and memory are read from /proc.) Each run uses its own data folder.

#![cfg(test)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::model::{self, Item, Kind, Segment, Status};
use crate::{engine, settings, torrent};

/// CPU time used by this process so far (user + system), in milliseconds.
fn cpu_ms() -> f64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = s.rsplit_once(')').map(|x| x.1).unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let tick = 100.0; // USER_HZ
    let ut: f64 = f.get(11).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let st: f64 = f.get(12).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    (ut + st) * 1000.0 / tick
}

/// Resident memory, MB.
fn rss_mb() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines().find_map(|l| l.strip_prefix("VmRSS:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
}

fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i.wrapping_mul(2654435761)) >> 13) as u8).collect()
}

/// A list like a heavy user's: mostly finished downloads, some paused or failed.
fn synthetic(n: usize) -> Vec<Item> {
    let cats = ["Movies", "Shows", "Games", "Music", "Programs", "Documents", "Other"];
    (0..n)
        .map(|i| {
            let id = i as u64 + 1;
            let torrent = i % 4 == 1;
            let status = match i % 20 {
                0 => Status::Paused,
                7 => Status::Error,
                _ => Status::Completed,
            };
            let size = 50_000_000 + (i as u64 * 7919) % 4_000_000_000;
            let report = crate::safety::Report {
                score: 92,
                grade: "A".into(),
                stage: "file".into(),
                defender: "clean".into(),
                verdict: "clean".into(),
                findings: vec![
                    crate::safety::f("good", 0, "Windows Defender found nothing"),
                    crate::safety::f("info", 3, "Downloaded from a site Haul hasn't seen before"),
                ],
                files: (0..3)
                    .map(|k| crate::deepscan::FileResult { path: format!("Folder {i}/setup part {k}.exe"), size: 1_000_000, sha256: "ab".repeat(32), kind: "program".into(), verdict: "clean".into(), ..Default::default() })
                    .collect(),
                files_total: 40,
                files_checked: 40,
                sha256: "cd".repeat(32),
                ..Default::default()
            };
            Item {
                id,
                kind: if torrent { Kind::Torrent } else { Kind::Http },
                name: format!("Some.Long.Download.Name.{i}.2026.1080p.WEB-DL.x265-GROUP"),
                source: if torrent { format!("magnet:?xt=urn:btih:{:040x}&dn=Some.Name.{i}", i) } else { format!("https://downloads.example.com/files/{i}/some-long-file-name-{i}.zip?token=abcdef{i}") },
                save_dir: format!("D:\\Downloads\\{}", cats[i % cats.len()]),
                file_name: if torrent { String::new() } else { format!("some-long-file-name-{i}.zip") },
                category: cats[i % cats.len()].into(),
                size,
                done: if status == Status::Completed { size } else { size / 3 },
                added: 1_760_000_000 + i as i64 * 60,
                finished_at: if status == Status::Completed { 1_760_000_000 + i as i64 * 60 + 600 } else { 0 },
                paused: status == Status::Paused,
                status,
                error: if status == Status::Error { "The server said the file isn't there (404)".into() } else { String::new() },
                resumable: true,
                retries: if status == Status::Error { u32::MAX / 2 } else { 0 },
                segments: if torrent { vec![] } else { (0..8).map(|k| Segment { start: k * size / 8, end: (k + 1) * size / 8, done: size / 8 }).collect() },
                // Hashes no engine has: these finished torrents aren't seeding.
                info_hash: if torrent { format!("{:040x}", 0xfeed_0000_0000u64 + i as u64) } else { String::new() },
                file_prio: if torrent { vec![1; 12] } else { vec![] },
                ratio_limit: -1.0,
                seed_time_limit: -1,
                safety: Some(report),
                extract_state: String::new(),
                notified: true,
                ..Default::default()
            }
        })
        .collect()
}

/// An HTTP server with Range support that sends as fast as it can.
async fn fast_server(data: Arc<Vec<u8>>) -> u16 {
    let len = data.len() as u64;
    fast_server_len(data, len).await
}

/// Like `fast_server`, but the file is `len` bytes long (the data repeats).
async fn fast_server_len(data: Arc<Vec<u8>>, len: u64) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { break };
            let data = data.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let range = req.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(|r| r.to_string()));
                let (start, end) = range
                    .map(|r| {
                        let (a, b) = r.split_once('-').unwrap();
                        let a: u64 = a.parse().unwrap();
                        let b: u64 = if b.is_empty() { len - 1 } else { b.parse().unwrap() };
                        (a, b.min(len - 1) + 1)
                    })
                    .unwrap_or((0, len));
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nContent-Disposition: attachment; filename=\"big.bin\"\r\nConnection: close\r\n\r\n",
                    end - start,
                    start,
                    end - 1,
                    len
                );
                if s.write_all(head.as_bytes()).await.is_err() {
                    return;
                }
                let mut pos = start;
                while pos < end {
                    let at = (pos % data.len() as u64) as usize;
                    let n = (256 * 1024).min(end - pos).min((data.len() - at) as u64) as usize;
                    if s.write_all(&data[at..at + n]).await.is_err() {
                        return;
                    }
                    pos += n as u64;
                }
            });
        }
    });
    port
}

/// The app's regular save; true if it wrote items.json.
fn app_save(path: &std::path::Path, counters_due: bool) -> bool {
    let keep = std::fs::read(path).unwrap_or_default();
    std::fs::write(path, b"x").unwrap();
    model::save_periodic(counters_due);
    let wrote = std::fs::read(path).map(|b| b.first() == Some(&b'[')).unwrap_or(false);
    if !wrote {
        std::fs::write(path, keep).unwrap();
    }
    wrote
}

fn setup(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("haul-perf-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("LOCALAPPDATA", &dir);
    dir
}

fn line(name: &str, value: String) {
    println!("PERF {name}: {value}");
}

/// Everything, in one process (the list, the engine and the data folder are global).
#[test]
#[ignore]
fn perf_report() {
    let n: usize = std::env::var("HAUL_PERF_ITEMS").ok().and_then(|v| v.parse().ok()).unwrap_or(5000);
    let dir = setup("all");
    let data_dir = dir.join("Haul");
    std::fs::create_dir_all(&data_dir).unwrap();
    let rss0 = rss_mb();

    // ---- start-up: reading a big list
    let items = synthetic(n);
    std::fs::write(data_dir.join("items.json"), serde_json::to_vec(&items).unwrap()).unwrap();
    let file_mb = std::fs::metadata(data_dir.join("items.json")).unwrap().len() as f64 / 1e6;
    drop(items);
    settings::update(|s| {
        s.dht = false;
        s.upnp = false;
        s.natpmp = false;
        s.watch_clipboard = false;
        s.safety_scan = false;
        s.max_active = 0;
    });
    let t = Instant::now();
    let c = cpu_ms();
    let count = model::with(|s| s.items.len());
    crate::autosort::relabel_once();
    line("startup_load_list_ms", format!("{:.1} (items {count}, items.json {file_mb:.1} MB, cpu {:.0} ms)", t.elapsed().as_secs_f64() * 1000.0, cpu_ms() - c));
    line("memory_list_mb", format!("{:.1}", rss_mb() - rss0));

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    runtime.block_on(async {
        let t = Instant::now();
        torrent::start().await.expect("engine");
        line("startup_engine_ms", format!("{:.1}", t.elapsed().as_secs_f64() * 1000.0));

        // Idle with nothing seeding: does the list get written at all?
        {
            let items_json = crate::paths::get().items();
            model::save_if_dirty();
            let mut writes = 0;
            for i in 0..30 {
                engine::tick(1.0).await;
                if i % 3 == 2 && app_save(&items_json, i == 29) {
                    writes += 1;
                }
            }
            line("idle_no_seeds_list_saves_in_30s", format!("{writes} of 10 chances"));
        }

        // 100 real finished torrents, seeding (no peers).
        let seeds_dir = dir.join("seeds");
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(2);
        let seed = std::process::id();
        for k in 0..100u32 {
            let d = seeds_dir.join(format!("Seed {k}"));
            std::fs::create_dir_all(&d).unwrap();
            let bytes: Vec<u8> = (0..65536u32).map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed ^ k.wrapping_mul(97)) >> 13) as u8).collect();
            std::fs::write(d.join("file.bin"), bytes).unwrap();
            let made = librqbit::create_torrent(&d, librqbit::CreateTorrentOptions { name: Some(&format!("Seed {k}")), trackers: vec![], piece_length: Some(16384) }, &spawner).await.unwrap();
            let meta = torrent::fetch_meta(&made.as_bytes().unwrap()).await.unwrap();
            model::with(|st| {
                st.insert(Item {
                    kind: Kind::Torrent,
                    name: format!("Seed {k}"),
                    info_hash: meta.hash.clone(),
                    save_dir: d.to_string_lossy().to_string(),
                    file_prio: vec![1; meta.files.len()],
                    status: Status::Queued,
                    size: 65536,
                    ratio_limit: -1.0,
                    seed_time_limit: -1,
                    ..Default::default()
                })
            });
        }
        // Let them check and start seeding.
        for _ in 0..40 {
            engine::tick(0.25).await;
            let left = model::with(|st| st.items.iter().filter(|i| i.name.starts_with("Seed ") && i.status != Status::Seeding).count());
            if left == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let seeding = model::with(|st| st.items.iter().filter(|i| i.status == Status::Seeding).count());
        let seed_states = model::with(|st| st.items.iter().filter(|i| i.name.starts_with("Seed ")).map(|i| format!("{:?}:{}", i.status, i.error)).take(3).collect::<Vec<_>>().join(" | "));
        line("seed_states", seed_states);
        model::save_if_dirty();
        line("list", format!("{} items, {seeding} seeding", model::with(|s| s.items.len())));
        line("memory_list_and_seeds_mb", format!("{:.1}", rss_mb() - rss0));

        // ---- idle: the once-a-second update with nothing downloading
        let items_json = crate::paths::get().items();
        let (mut tick_ms, mut writes) = (Vec::new(), 0);
        let c = cpu_ms();
        let wall = Instant::now();
        for i in 0..30 {
            let t = Instant::now();
            engine::tick(1.0).await;
            tick_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            if i % 3 == 2 {
                // As the app's loop saves: every 3 s (counters every 30 s).
                if app_save(&items_json, i == 29) {
                    writes += 1;
                }
            }
        }
        let cpu = cpu_ms() - c;
        tick_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        line("idle_tick_ms", format!("median {:.2}, max {:.2}", tick_ms[tick_ms.len() / 2], tick_ms[tick_ms.len() - 1]));
        line("idle_cpu_ms_per_tick", format!("{:.2}", cpu / 30.0));
        line("idle_list_saves_in_30s", format!("{writes} of 10 chances (wall {:.0} ms)", wall.elapsed().as_secs_f64() * 1000.0));

        // ---- the items.json save itself
        let t = Instant::now();
        for _ in 0..5 {
            model::mark_dirty();
            model::save_if_dirty();
        }
        {
            let t = Instant::now();
            let copy = model::with(|s| s.items.clone());
            let clone_ms = t.elapsed().as_secs_f64() * 1000.0;
            let t = Instant::now();
            let b = model::with(|s| serde_json::to_vec(&s.items).unwrap());
            let ser_ms = t.elapsed().as_secs_f64() * 1000.0;
            drop((copy, b));
            line("list_lock_held_ms", format!("copy {clone_ms:.1}, or JSON under the lock {ser_ms:.1}"));
        }
        line("list_save_ms", format!("{:.1} ({:.1} MB)", t.elapsed().as_secs_f64() * 1000.0 / 5.0, std::fs::metadata(&items_json).map(|m| m.len()).unwrap_or(0) as f64 / 1e6));

        // ---- the full refresh the window gets (every view, serialized)
        let t = Instant::now();
        // What the window asks for when it opens (as Tauri sends it).
        let payload = serde_json::to_string(&crate::commands::get_state()).unwrap();
        line("full_list_payload", format!("{:.1} ms, {:.2} MB", t.elapsed().as_secs_f64() * 1000.0, payload.len() as f64 / 1e6));

        // ---- 20 downloads running at once (each held to 2 MB/s), the list still big
        let data = Arc::new(pattern(8 << 20));
        let port = fast_server_len(data.clone(), 4 << 30).await;
        let out = dir.join("busy");
        let ids: Vec<u64> = (0..20)
            .map(|k| {
                model::with(|st| {
                    st.insert(Item {
                        source: format!("http://127.0.0.1:{port}/busy/{k}"),
                        name: format!("busy {k}"),
                        save_dir: out.join(k.to_string()).to_string_lossy().to_string(),
                        connections: 4,
                        limit_down: 2048,
                        status: Status::Queued,
                        ..Default::default()
                    })
                })
            })
            .collect();
        // Started by the queue; the second update sets their speed limits.
        engine::tick(1.0).await;
        engine::tick(1.0).await;
        tokio::time::sleep(Duration::from_millis(2000)).await;
        engine::tick(1.0).await;
        let mut tick_ms = Vec::new();
        let c = cpu_ms();
        let wall = Instant::now();
        let mut saves = 0.0;
        for i in 0..15 {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let t = Instant::now();
            engine::tick(1.0).await;
            tick_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            if i % 3 == 2 {
                let t = Instant::now();
                app_save(&items_json, false);
                saves += t.elapsed().as_secs_f64() * 1000.0;
            }
        }
        let cpu = cpu_ms() - c;
        let secs = wall.elapsed().as_secs_f64();
        let active = model::with(|st| ids.iter().filter(|id| st.get(**id).is_some_and(|i| i.status == Status::Downloading)).count());
        line("busy_states", model::with(|st| ids.iter().take(20).map(|id| st.get(*id).map(|i| format!("{:?}{}", i.status, i.error)).unwrap_or_default()).collect::<Vec<_>>().join(",")));
        tick_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        line("busy_tick_ms", format!("median {:.2}, max {:.2} ({active} downloading)", tick_ms[tick_ms.len() / 2], tick_ms[tick_ms.len() - 1]));
        line("busy_cpu_pct_of_one_core", format!("{:.1}", cpu / (secs * 1000.0) * 100.0));
        line("busy_list_save_ms_each", format!("{:.1}", saves / 5.0));
        engine::pause(ids.clone()).await;
        engine::remove(ids, true).await;
        line("memory_after_busy_mb", format!("{:.1}", rss_mb() - rss0));
    });
    runtime.shutdown_timeout(Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(&dir);
}

/// One big direct download from a local server: throughput and CPU per GB.
#[test]
#[ignore]
fn perf_http_throughput() {
    let dir = setup("http");
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    runtime.block_on(async {
        let size = 1usize << 30;
        let data = Arc::new(pattern(size));
        let port = fast_server(data.clone()).await;
        for conns in [1u32, 8] {
            let out = dir.join(format!("out{conns}"));
            let id = model::with(|s| {
                s.insert(Item { source: format!("http://127.0.0.1:{port}/big/{conns}"), save_dir: out.to_string_lossy().to_string(), connections: conns, paused: true, ..Default::default() })
            });
            let ctl = crate::http::Control::new();
            let c = cpu_ms();
            let t = Instant::now();
            crate::http::run(id, ctl).await.unwrap();
            let secs = t.elapsed().as_secs_f64();
            let cpu = cpu_ms() - c;
            let file = model::with(|s| s.get(id).unwrap().file_path());
            let len = std::fs::metadata(&file).unwrap().len();
            assert_eq!(len, size as u64);
            line(&format!("http_{conns}conn"), format!("{:.0} MB/s, CPU {:.0} ms per GB (server included)", size as f64 / 1e6 / secs, cpu / (size as f64 / 1e9)));
            let _ = std::fs::remove_dir_all(&out);
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// A torrent downloaded from a seeder on this machine through Haul's engine.
#[test]
#[ignore]
fn perf_torrent_throughput() {
    let dir = setup("torrent");
    settings::update(|s| {
        s.dht = false;
        s.upnp = false;
        s.natpmp = false;
        if let Ok(m) = std::env::var("HAUL_PERF_ENCRYPTION") {
            s.encryption = m;
        }
    });
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    runtime.block_on(async {
        let src = dir.join("src").join("Big");
        std::fs::create_dir_all(&src).unwrap();
        let size = 1usize << 30;
        std::fs::write(src.join("big.bin"), pattern(size)).unwrap();
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(2);
        let made = librqbit::create_torrent(&src, librqbit::CreateTorrentOptions { name: Some("Big"), trackers: vec![], piece_length: Some(1 << 20) }, &spawner).await.unwrap();
        let bytes = made.as_bytes().unwrap();

        // The seeder: a plain librqbit session.
        let seeder = librqbit::Session::new_with_opts(
            dir.join("src"),
            librqbit::SessionOptions {
                listen: Some(librqbit::ListenerOptions { mode: librqbit::ListenerMode::TcpOnly, listen_addr: "127.0.0.1:0".parse().unwrap(), ..Default::default() }),
                disable_local_service_discovery: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        seeder
            .add_torrent(librqbit::AddTorrent::from_bytes(bytes.clone()), Some(librqbit::AddTorrentOptions { output_folder: Some(src.to_string_lossy().to_string()), overwrite: true, ..Default::default() }))
            .await
            .unwrap();
        let seed_port = seeder.listen_addr().unwrap().port();
        tokio::time::sleep(Duration::from_secs(2)).await;

        torrent::start().await.expect("engine");
        let meta = torrent::fetch_meta(&bytes).await.unwrap();
        let out = dir.join("dl");
        let id = model::with(|st| {
            st.insert(Item { kind: Kind::Torrent, name: "Big".into(), info_hash: meta.hash.clone(), save_dir: out.to_string_lossy().to_string(), file_prio: vec![1], status: Status::Queued, ratio_limit: -1.0, seed_time_limit: -1, ..Default::default() })
        });
        let sess = torrent::session().unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let c = cpu_ms();
        let t = Instant::now();
        sess.add_torrent(
            librqbit::AddTorrent::from_bytes(bytes),
            Some(librqbit::AddTorrentOptions { output_folder: Some(out.to_string_lossy().to_string()), overwrite: true, initial_peers: Some(vec![format!("127.0.0.1:{seed_port}").parse().unwrap()]), ..Default::default() }),
        )
        .await
        .unwrap();
        let ticks = Arc::new(AtomicU64::new(0));
        let mut last_tick = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            // Haul's once-a-second update runs alongside, as in the app.
            if last_tick.elapsed() >= Duration::from_secs(1) {
                last_tick = Instant::now();
                engine::tick(1.0).await;
                ticks.fetch_add(1, Ordering::Relaxed);
                if std::env::var("HAUL_PERF_DEBUG").is_ok() {
                    if let Some(st) = torrent::stats(&meta.hash) {
                        println!("dbg state {} done {} peers {} down {} lim {:?}", st.state, st.done, st.peers, st.down, torrent::session().unwrap().ratelimits.get_download_bps());
                    }
                }
            }
            let done = torrent::stats(&meta.hash).is_some_and(|s| s.finished);
            if done || t.elapsed() > Duration::from_secs(120) {
                break;
            }
        }
        engine::tick(1.0).await;
        let secs = t.elapsed().as_secs_f64();
        let cpu = cpu_ms() - c;
        let finished = model::with(|st| st.get(id).is_some_and(|i| i.is_finished()));
        line("torrent_local", format!("{} in {:.1} s = {:.0} MB/s, CPU {:.0} ms per GB (seeder included)", if finished { "finished" } else { "NOT finished" }, secs, size as f64 / 1e6 / secs, cpu / (size as f64 / 1e9)));
        torrent::shutdown().await;
        seeder.stop().await;
    });
    runtime.shutdown_timeout(Duration::from_secs(5));
    let _ = std::fs::remove_dir_all(&dir);
}
