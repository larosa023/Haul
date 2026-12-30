//! Runs the list: starts and stops downloads to honour the queue, limits and schedule, keeps
//! progress up to date, handles finished downloads (checksum, extract, notify) and tells the UI.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::http::{self, Control, Fail};
use crate::model::{self, Item, Kind, Status};
use crate::{debrid, extract, notify, paths, settings, sorter, torrent};

static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn app() -> Option<&'static AppHandle> {
    APP.get()
}

pub fn emit<S: Serialize + Clone>(event: &str, payload: S) {
    if let Some(a) = APP.get() {
        let _ = a.emit(event, payload);
    }
}

pub fn toast(text: impl Into<String>, kind: &str) {
    emit("toast", serde_json::json!({ "text": text.into(), "kind": kind }));
}

struct HttpTask {
    ctl: Arc<Control>,
    handle: tokio::task::JoinHandle<Result<(), Fail>>,
    last_bytes: u64,
}

#[derive(Default)]
struct Runtime {
    http: HashMap<u64, HttpTask>,
    /// Magnet / .torrent metadata lookups in progress.
    meta: HashMap<u64, tokio::task::JoinHandle<()>>,
    /// Torrents waiting for the user to pick files in the Add dialog.
    awaiting: HashSet<u64>,
    /// Their file lists, once known (shown one dialog at a time).
    pending: Vec<TorrentMetaView>,
    /// Per torrent: which live session we've configured and the upload count before it.
    live: HashMap<u64, (usize, u64)>,
    /// Smoothed speeds.
    speed: HashMap<u64, f64>,
    /// When an errored download may retry.
    retry_at: HashMap<u64, Instant>,
    /// Finished items whose after-steps (hash, extract, notify) are running.
    finishing: HashSet<u64>,
    /// Torrents in a Force Recheck: the queue leaves them alone until the check is done.
    rechecking: HashSet<u64>,
    /// What the UI last got, to only send changes.
    sent: HashMap<u64, u64>,
    /// Ticks so far (settled downloads are compared only every few ticks).
    ticks: u64,
    /// Source bytes for torrents added from a file, until their metadata is read.
    sources: HashMap<u64, Vec<u8>>,
    /// Real-Debrid torrents being followed.
    debrid_jobs: HashMap<u64, tokio::task::JoinHandle<()>>,
    /// Real-Debrid file ids, in the order the file picker showed them.
    rd_files: HashMap<u64, Vec<u64>>,
    /// Where torrents added by a feed rule go, until their metadata is read.
    targets: HashMap<u64, Target>,
}

/// A category / folder / paused choice made when a torrent was added (feed rules).
#[derive(Clone, Default)]
struct Target {
    category: String,
    folder: String,
    paused: bool,
}

static RT: OnceLock<Mutex<Runtime>> = OnceLock::new();

fn rt() -> parking_lot::MutexGuard<'static, Runtime> {
    RT.get_or_init(|| Mutex::new(Runtime::default())).lock()
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub down: u64,
    pub up: u64,
    pub downloading: usize,
    pub seeding: usize,
    pub alt: bool,
    pub engine: torrent::EngineStatus,
}

static TOTALS: Mutex<Option<Totals>> = Mutex::new(None);

pub fn totals() -> Totals {
    TOTALS.lock().clone().unwrap_or_default()
}

/// Called once at startup.
pub fn init(app: AppHandle) {
    let _ = APP.set(app);
    // Whatever was running when Haul closed picks up again; transient states reset.
    model::with(|s| {
        for it in &mut s.items {
            match it.status {
                Status::Downloading | Status::Checking => it.status = Status::Queued,
                Status::Seeding if it.kind == Kind::Http => it.status = Status::Completed,
                _ => {}
            }
            it.note.clear();
            // Haul closed mid-extraction: what's finished is still there for Continue.
            if it.extract_state == "running" {
                it.extract_state = "stopped".into();
            }
        }
    });
    model::mark_dirty();
    crate::autosort::relabel_once();
    tauri::async_runtime::spawn(watch_premium());
    tauri::async_runtime::spawn(async {
        if let Err(e) = torrent::start().await {
            paths::log(format!("torrent engine: {e:#}"));
        }
        restore_torrents().await;
        loop_forever().await;
    });
    tauri::async_runtime::spawn(torrent::watch_adapter());
}

/// Puts torrents back into the session if its own state lost them (e.g. its folder was cleared).
async fn restore_torrents() {
    let known: HashSet<String> = torrent::all_hashes().into_iter().collect();
    let missing: Vec<Item> = model::with(|s| {
        s.items
            .iter()
            .filter(|i| i.kind == Kind::Torrent && !i.info_hash.is_empty() && !i.file_prio.is_empty() && !known.contains(&i.info_hash))
            .cloned()
            .collect()
    });
    for it in missing {
        if torrent::torrent_file_path(&it.info_hash).exists() {
            let only = selected_files(&it.file_prio);
            if let Err(e) = torrent::add(&it.info_hash, &it.save_dir, Some(only), true).await {
                paths::log(format!("restore {}: {e:#}", it.name));
            }
        }
    }
    // Torrents librqbit has that Haul doesn't list anymore (removed while it was stopping).
    let listed: HashSet<String> = model::with(|s| s.items.iter().map(|i| i.info_hash.clone()).collect());
    for h in torrent::all_hashes() {
        if !listed.contains(&h) {
            torrent::remove(&h, false).await;
        }
    }
}

pub fn selected_files(prio: &[u8]) -> Vec<usize> {
    prio.iter().enumerate().filter(|(_, p)| **p > 0).map(|(i, _)| i).collect()
}

async fn loop_forever() {
    let mut last_save = Instant::now();
    let mut last_counters = Instant::now();
    let mut last = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let dt = last.elapsed().as_secs_f64().max(0.2);
        last = Instant::now();
        tick(dt).await;
        if last_save.elapsed() > Duration::from_secs(3) {
            last_save = Instant::now();
            // Real changes within 3 seconds; counters that only tick along (seeding time,
            // torrent progress) every 30. Saved off the update loop, so the disk never holds it up.
            let counters = last_counters.elapsed() >= model::COUNTERS_EVERY;
            if counters {
                last_counters = Instant::now();
            }
            let _ = tauri::async_runtime::spawn_blocking(move || model::save_periodic(counters)).await;
        }
    }
}

/// Splits the global limit between direct downloads and torrents by what each is using.
fn split_limit(limit: u64, http_speed: u64, torrent_speed: u64) -> (u64, u64) {
    if limit == 0 {
        return (0, 0);
    }
    let half = limit / 2;
    let http = limit - torrent_speed.min(half);
    let tor = limit - http_speed.min(half);
    (http.max(1024), tor.max(1024))
}

pub(crate) async fn tick(dt: f64) {
    let s = settings::get();
    let (down_limit, up_limit) = settings::effective_limits(&s);
    let alt = settings::alt_active(&s);

    // ---- collect progress from running downloads
    let mut finished_http: Vec<(u64, Result<(), Fail>)> = Vec::new();
    let mut http_speed_total = 0u64;
    {
        let mut r = rt();
        let ids: Vec<u64> = r.http.keys().copied().collect();
        for id in ids {
            let (bytes, done_flag) = {
                let t = r.http.get(&id).unwrap();
                (t.ctl.downloaded.load(Ordering::Relaxed), t.handle.is_finished())
            };
            let delta = {
                let t = r.http.get_mut(&id).unwrap();
                let d = bytes.saturating_sub(t.last_bytes);
                t.last_bytes = bytes;
                d
            };
            let inst = delta as f64 / dt;
            let sp = r.speed.entry(id).or_insert(inst);
            *sp = *sp * 0.6 + inst * 0.4;
            let speed = *sp as u64;
            http_speed_total += speed;
            let t = r.http.get(&id).unwrap();
            let segs = t.ctl.segments.lock().clone();
            let conns = t.ctl.connections.load(Ordering::Relaxed);
            let limit = model::with(|st| st.get(id).map(|i| i.limit_down)).unwrap_or(0);
            t.ctl.limiter.set_rate(limit as u64 * 1024);
            model::with(|st| {
                if let Some(it) = st.get_mut_quiet(id) {
                    if !segs.is_empty() && segs != it.segments {
                        it.done = segs.iter().map(|x| x.done).sum();
                        it.segments = segs;
                        model::mark_dirty();
                    }
                    it.speed_down = speed;
                    it.eta = if speed > 0 && it.size > 0 { (it.size.saturating_sub(it.done) / speed) as i64 } else { -1 };
                    if it.kind == Kind::Http && !it.note.starts_with("The file changed") {
                        it.note = if conns > 1 { format!("{conns} connections") } else { String::new() };
                    }
                }
            });
            if done_flag {
                let t = r.http.remove(&id).unwrap();
                r.speed.remove(&id);
                let stopped = t.ctl.stopped();
                let res = match t.handle.now_or_never_result() {
                    Some(r) => r,
                    None => Ok(()),
                };
                if !stopped || res.is_err() {
                    finished_http.push((id, res));
                }
            }
        }
    }
    for (id, res) in finished_http {
        match res {
            Ok(()) => mark_finished(id),
            Err(f) => {
                http::log_fail(id, &f);
                let permanent = matches!(f, Fail::Permanent(_));
                // A Real-Debrid link that stopped working: get a fresh one once and carry on.
                let renew = permanent
                    && model::with(|st| {
                        st.get_mut(id)
                            .filter(|it| !it.debrid_link.is_empty() && !it.debrid_renewed && !debrid::is_service_error(f.text()))
                            .map(|it| {
                                it.debrid_renewed = true;
                                it.source.clear();
                                it.status = Status::Queued;
                            })
                            .is_some()
                    });
                if renew {
                    continue;
                }
                model::with(|st| {
                    if let Some(it) = st.get_mut(id) {
                        it.status = Status::Error;
                        it.error = f.text().to_string();
                        it.speed_down = 0;
                        if permanent {
                            it.retries = u32::MAX / 2;
                        }
                    }
                });
                if !permanent {
                    let n = model::with(|st| st.get(id).map(|i| i.retries)).unwrap_or(0);
                    rt().retry_at.insert(id, Instant::now() + Duration::from_secs(10 * (n as u64 + 1)));
                }
            }
        }
    }

    // ---- torrents
    let torrent_items: Vec<(u64, String, bool, u32, u32, u64)> = model::with(|st| {
        st.items
            .iter()
            .filter(|i| i.kind == Kind::Torrent && !i.info_hash.is_empty() && !i.file_prio.is_empty())
            .map(|i| (i.id, i.info_hash.clone(), i.sequential, i.limit_down, i.limit_up, i.uploaded))
            .collect()
    });
    let mut tor_down = 0u64;
    let mut tor_up = 0u64;
    let engine_running = torrent::session().is_some();
    for (id, hash, seq, ld, lu, uploaded) in torrent_items {
        let Some(stv) = torrent::stats(&hash) else { continue };
        tor_down += stv.down;
        tor_up += stv.up;
        // Per-torrent settings live in the running torrent, so reapply when it (re)starts.
        let (base, restarted) = {
            let mut r = rt();
            let entry = r.live.entry(id).or_insert((0, uploaded));
            let restarted = stv.live_id != 0 && entry.0 != stv.live_id;
            if restarted {
                *entry = (stv.live_id, uploaded);
            }
            (entry.1, restarted)
        };
        if restarted {
            let prio = model::with(|st| st.get(id).map(|i| i.file_prio.clone())).unwrap_or_default();
            torrent::apply_live(&hash, &prio, seq, ld, lu);
        }
        let recheck_ended = stv.state != "checking" && rt().rechecking.remove(&id);
        let just_finished = model::with(|st| {
            let Some(it) = st.get_mut_quiet(id) else { return false };
            let counters = (it.size, it.done, it.uploaded, it.seeding_secs);
            let kept = (it.status, it.finished_at, it.notified);
            let error = it.error.clone(); // usually empty: no copy
            let r = update_torrent(it, &stv, dt, base, recheck_ended);
            // Only what's kept on disk counts as a change; speeds and peers are live values.
            if (it.status, it.finished_at, it.notified) != kept || it.error != error {
                model::mark_dirty();
            } else if (it.size, it.done, it.uploaded, it.seeding_secs) != counters {
                model::mark_counters_dirty();
            }
            r
        });
        if just_finished {
            mark_finished(id);
        }
        // Paused while its recheck ran, but the check went on to start it: pause it now.
        if recheck_ended && stv.state == "live" && model::with(|st| st.get(id).is_some_and(|i| i.paused)) {
            torrent::pause(&hash).await;
            model::with(|st| {
                if let Some(i) = st.get_mut(id) {
                    if !i.is_finished() {
                        i.status = Status::Paused;
                    }
                    i.speed_down = 0;
                    i.speed_up = 0;
                }
            });
        }
    }

    // ---- limits
    let (http_lim, tor_lim) = split_limit(down_limit, http_speed_total, tor_down);
    http::global_limiter().set_rate(http_lim);
    torrent::set_global_limits(tor_lim, up_limit);

    // ---- seeding rules
    let seed_stop: Vec<u64> = model::with(|st| {
        st.items
            .iter()
            .filter(|i| i.kind == Kind::Torrent && i.status == Status::Seeding)
            .filter(|i| {
                let ratio = if i.ratio_limit < 0.0 { s.ratio_limit } else { i.ratio_limit };
                let mins = if i.seed_time_limit < 0 { s.seed_time_limit as i64 } else { i.seed_time_limit };
                (ratio > 0.0 && i.ratio() >= ratio) || (mins > 0 && i.seeding_secs >= mins as u64 * 60)
            })
            .map(|i| i.id)
            .collect()
    });
    for id in seed_stop {
        let hash = model::with(|st| {
            st.get_mut(id).map(|i| {
                i.status = Status::Completed;
                i.paused = true;
                i.note = "Seeding goal reached".into();
                i.info_hash.clone()
            })
        });
        if let Some(h) = hash {
            torrent::pause(&h).await;
        }
    }

    // ---- automatic retries
    let due: Vec<u64> = {
        let r = rt();
        r.retry_at.iter().filter(|(_, t)| Instant::now() >= **t).map(|(id, _)| *id).collect()
    };
    for id in due {
        rt().retry_at.remove(&id);
        model::with(|st| {
            if let Some(it) = st.get_mut(id) {
                if it.status == Status::Error && it.retries < s.max_retries {
                    it.retries += 1;
                    it.status = Status::Queued;
                    it.note = format!("Retry {} of {}", it.retries, s.max_retries);
                }
            }
        });
    }

    // ---- queue
    schedule(&s, engine_running).await;

    // ---- metadata lookups that need (re)starting
    if engine_running {
        let waiting: Vec<u64> = model::with(|st| {
            st.items.iter().filter(|i| i.kind == Kind::Torrent && i.status == Status::Metadata && i.file_prio.is_empty()).map(|i| i.id).collect()
        });
        for id in waiting {
            let running = rt().meta.contains_key(&id);
            if !running {
                start_meta(id);
            }
        }
    }

    // ---- Real-Debrid torrents (followed until they become direct downloads)
    let jobs: Vec<u64> = model::with(|st| {
        st.items.iter().filter(|i| i.kind == Kind::Debrid && !i.paused && i.status != Status::Error && !(i.cloud_only && i.status == Status::Completed)).map(|i| i.id).collect()
    });
    for id in jobs {
        let running = rt().debrid_jobs.get(&id).map(|h| !h.is_finished()).unwrap_or(false);
        if !running {
            start_debrid(id);
        }
    }

    // ---- tell the UI
    let mut changed = Vec::new();
    let mut downloading = 0;
    let mut seeding = 0;
    {
        let mut r = rt();
        r.ticks += 1;
        if r.ticks % 60 == 2 {
            use chrono::Timelike;
            let hour = chrono::Local::now().hour();
            tauri::async_runtime::spawn(async move { start_tonight(hour) });
        }
        // Finished, paused and failed downloads rarely change, and what changes them tells the
        // UI itself: they're compared every 5th tick (a safety net), not every second. With
        // thousands in the list this keeps the tick light.
        let full = r.ticks % 5 == 1;
        // Downloads being verified, extracted or scanned (asked once, not per download).
        let busy: HashSet<u64> = crate::verify::running_ids().into_iter().chain(crate::extract::running_ids()).chain(crate::deepscan::running_ids()).collect();
        model::with(|st| {
            for it in &st.items {
                match it.status {
                    Status::Downloading | Status::Metadata | Status::Checking => downloading += 1,
                    Status::Seeding => seeding += 1,
                    _ => {}
                }
                let settled = matches!(it.status, Status::Completed | Status::Paused | Status::Error)
                    && it.speed_down == 0
                    && it.speed_up == 0
                    && r.sent.contains_key(&it.id)
                    && !busy.contains(&it.id);
                if settled && !full {
                    continue;
                }
                // A fingerprint of what the window shows; the view itself is only built for the
                // ones that changed.
                let h = it.view_hash();
                if r.sent.get(&it.id) != Some(&h) {
                    r.sent.insert(it.id, h);
                    changed.push(it.view());
                }
            }
        });
    }
    if !changed.is_empty() {
        emit("items", changed);
    }
    let totals = Totals {
        down: http_speed_total + tor_down,
        up: tor_up,
        downloading,
        seeding,
        alt,
        engine: torrent::status(),
    };
    *TOTALS.lock() = Some(totals.clone());
    crate::tray::update_tooltip(&totals);
    emit("totals", totals);
    crate::updater::maybe_apply_when_idle(downloading == 0);
}

/// Copies a torrent's live stats onto its item. True if it just finished.
fn update_torrent(it: &mut Item, stv: &torrent::Stats, dt: f64, base: u64, recheck_ended: bool) -> bool {
    it.size = stv.total;
    it.done = stv.done;
    it.speed_down = stv.down;
    it.speed_up = stv.up;
    it.peers = stv.peers;
    if stv.state == "live" {
        it.uploaded = base + stv.uploaded_live;
    }
    it.eta = stv.total.saturating_sub(stv.done).checked_div(stv.down).map(|s| s as i64).unwrap_or(-1);
    let was_finished = it.is_finished();
    // A Force Recheck that just ended: if pieces turned out missing, the download isn't
    // done any more (it finishes, and is checked and announced, again later).
    if stv.state != "checking" && recheck_ended && !stv.finished && it.finished_at > 0 {
        it.finished_at = 0;
        it.notified = false;
        if it.is_finished() {
            it.status = if it.paused { Status::Paused } else { Status::Queued };
        }
    }
    match stv.state {
        "error" => {
            it.status = Status::Error;
            it.error = stv.error.clone();
        }
        "checking" => it.status = Status::Checking,
        "live" if stv.finished => {
            it.status = Status::Seeding;
            it.seeding_secs += dt.round() as u64;
        }
        "live" => it.status = Status::Downloading,
        _ => {
            // paused: decided by the queue below
            if stv.finished && it.status == Status::Seeding {
                it.status = Status::Completed;
            }
            // A check that ended paused: show what it is now.
            if it.status == Status::Checking {
                it.status = if stv.finished { Status::Completed } else if it.paused { Status::Paused } else { Status::Queued };
            }
        }
    }
    if stv.finished && it.finished_at == 0 {
        it.finished_at = chrono::Utc::now().timestamp();
    }
    stv.finished && !was_finished && it.finished_at > 0 && !it.notified
}

trait NowOrNever<T> {
    fn now_or_never_result(self) -> Option<T>;
}

impl<T> NowOrNever<T> for tokio::task::JoinHandle<T> {
    fn now_or_never_result(self) -> Option<T> {
        use futures_util::FutureExt;
        match self.now_or_never() {
            Some(Ok(v)) => Some(v),
            _ => None,
        }
    }
}

/// Decides what runs: up to `max_active` downloads in queue order, seeds within their limit.
async fn schedule(s: &settings::Settings, engine_running: bool) {
    // Queue order: priority, then position in the list.
    let mut wanted: Vec<(i8, usize, u64, Kind)> = model::with(|st| {
        st.items
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.paused && !i.is_finished() && i.status != Status::Error && i.status != Status::Metadata)
            .filter(|(_, i)| matches!(i.kind, Kind::Http | Kind::Media) || (i.kind == Kind::Torrent && !i.file_prio.is_empty()))
            .map(|(pos, i)| (i.priority, pos, i.id, i.kind))
            .collect()
    });
    wanted.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let max = if s.max_active == 0 { usize::MAX } else { s.max_active as usize };
    let run: HashSet<u64> = wanted.iter().take(max).map(|w| w.2).collect();

    // Running non-resumable downloads are never interrupted by the queue.
    let keep: HashSet<u64> = {
        let r = rt();
        model::with(|st| r.http.keys().filter(|id| st.get(**id).map(|i| !i.resumable).unwrap_or(false)).copied().collect())
    };

    for (_, _, id, kind) in &wanted {
        let should = run.contains(id) || keep.contains(id);
        match kind {
            Kind::Http | Kind::Media => {
                let running = rt().http.contains_key(id);
                if should && !running && no_room(*id) {
                    continue;
                }
                if should && !running {
                    start_http(*id);
                } else if !should && running {
                    stop_http(*id);
                }
                if !should {
                    set_status(*id, Status::Queued);
                }
            }
            // Followed by its own job (it's downloading on Real-Debrid's side).
            Kind::Debrid => {}
            Kind::Torrent => {
                // Its Force Recheck decides whether it runs afterwards.
                if rt().rechecking.contains(id) {
                    continue;
                }
                let hash = model::with(|st| st.get(*id).map(|i| i.info_hash.clone())).unwrap_or_default();
                if !engine_running {
                    model::with(|st| {
                        if let Some(it) = st.get_mut_quiet(*id) {
                            if it.status != Status::Queued {
                                model::mark_dirty();
                            }
                            it.status = Status::Queued;
                            it.speed_down = 0;
                            it.speed_up = 0;
                            it.note = "Torrents are stopped".into();
                        }
                    });
                    continue;
                }
                if should && torrent::handle(&hash).is_none() && no_room(*id) {
                    continue;
                }
                if should {
                    if torrent::handle(&hash).is_none() {
                        let (dir, prio) = model::with(|st| st.get(*id).map(|i| (i.save_dir.clone(), i.file_prio.clone()))).unwrap_or_default();
                        if let Err(e) = torrent::add(&hash, &dir, Some(selected_files(&prio)), false).await {
                            set_error(*id, &format!("{e:#}"));
                        }
                    } else if let Err(e) = torrent::unpause(&hash).await {
                        set_error(*id, &format!("{e:#}"));
                    }
                } else {
                    torrent::pause(&hash).await;
                    set_status(*id, Status::Queued);
                }
            }
        }
    }

    // Finished torrents: seed (within the active-seeds limit) unless paused.
    let seeds: Vec<(u64, String, bool)> = model::with(|st| {
        st.items
            .iter()
            .filter(|i| i.kind == Kind::Torrent && i.is_finished() && !i.info_hash.is_empty())
            .map(|i| (i.id, i.info_hash.clone(), i.paused))
            .collect()
    });
    let max_seeds = if s.max_active_seeds == 0 { usize::MAX } else { s.max_active_seeds as usize };
    let mut active_seeds = 0;
    for (id, hash, paused) in seeds {
        if !engine_running {
            break;
        }
        if rt().rechecking.contains(&id) {
            continue;
        }
        if paused || active_seeds >= max_seeds {
            torrent::pause(&hash).await;
            model::with(|st| {
                if let Some(it) = st.get_mut_quiet(id) {
                    if it.status == Status::Seeding {
                        it.status = Status::Completed;
                        model::mark_dirty();
                    }
                    it.speed_up = 0;
                }
            });
        } else {
            active_seeds += 1;
            let _ = torrent::unpause(&hash).await;
        }
    }

    // Paused items show as Paused.
    model::with(|st| {
        for it in st.items.iter_mut() {
            if it.paused && !it.is_finished() && !matches!(it.status, Status::Error | Status::Paused | Status::Checking) {
                it.status = Status::Paused;
                it.speed_down = 0;
                it.speed_up = 0;
                model::mark_dirty();
            }
        }
    });
}

fn set_status(id: u64, status: Status) {
    model::with(|st| {
        if let Some(it) = st.get_mut_quiet(id) {
            if it.status != status {
                it.status = status;
                it.speed_down = 0;
                it.speed_up = 0;
                model::mark_dirty();
            }
        }
    });
}

fn set_error(id: u64, err: &str) {
    model::with(|st| {
        if let Some(it) = st.get_mut(id) {
            it.status = Status::Error;
            it.error = err.to_string();
        }
    });
}

/// Pauses a download that won't fit on its drive, saying how much room it needs.
fn no_room(id: u64) -> bool {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return false };
    if it.save_dir.is_empty() || it.size == 0 {
        return false;
    }
    // A torrent counts only the files that are selected.
    let size = if it.kind == Kind::Torrent {
        let files = torrent::files(&it.info_hash);
        if files.is_empty() { it.size } else { files.iter().enumerate().filter(|(i, _)| it.file_prio.get(*i).copied().unwrap_or(1) > 0).map(|(_, (_, s))| *s).sum() }
    } else {
        it.size
    };
    let Some(msg) = crate::space::problem(std::path::Path::new(&paths::expand_env(&it.save_dir)), size.saturating_sub(it.done)) else { return false };
    model::with(|st| {
        st.get_mut(id).map(|i| {
            i.paused = true;
            i.status = Status::Paused;
            i.note = msg.clone();
        })
    });
    notify::show(id, "Not enough space", &format!("{}: {msg}. Free some up, then resume it.", it.name), false);
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    true
}

fn start_http(id: u64) {
    let ctl = Control::new();
    model::with(|st| {
        if let Some(it) = st.get_mut(id) {
            it.status = Status::Downloading;
            it.error.clear();
            *ctl.segments.lock() = it.segments.clone();
        }
    });
    let c2 = ctl.clone();
    let media = model::with(|st| st.get(id).map(|i| i.kind == Kind::Media)).unwrap_or(false);
    let handle = tauri::async_runtime::spawn(async move { if media { crate::media::run(id, c2).await } else { http::run(id, c2).await } });
    let tauri::async_runtime::JoinHandle::Tokio(handle) = handle;
    rt().http.insert(id, HttpTask { ctl, handle, last_bytes: 0 });
}

/// A running direct download's ranges (what's been fetched so far).
pub fn http_segments(id: u64) -> Option<Vec<model::Segment>> {
    rt().http.get(&id).map(|t| t.ctl.segments.lock().clone())
}

/// Tells a running direct download where a player is reading (u64::MAX: nobody).
pub fn http_focus(id: u64, pos: u64) {
    if let Some(t) = rt().http.get(&id) {
        t.ctl.focus.store(pos, Ordering::Relaxed);
    }
}

/// Opens a player on a download, while it downloads or after. Returns the player's name.
pub async fn play(id: u64) -> Result<String, String> {
    let it = model::with(|st| st.get(id).cloned()).ok_or("That download is gone")?;
    if it.held {
        emit("review", id);
        return Err("This download is held for review: review it first".into());
    }
    let Some((file, name, size)) = crate::stream::pick(&it) else {
        return Err(if it.kind == Kind::Debrid { "It can be played once the debrid service has it and Haul starts fetching it".into() } else { "There's no video or audio file in this download to play".into() });
    };
    // Finished: just open the file.
    let path = match it.kind {
        Kind::Torrent => std::path::Path::new(&it.save_dir).join(&name),
        _ => it.file_path(),
    };
    let complete = it.status == Status::Completed || it.status == Status::Seeding;
    let _ = size;
    if complete && path.exists() {
        tauri_plugin_opener::open_path(path.to_string_lossy().to_string(), None::<&str>).map_err(|e| e.to_string())?;
        return Ok("your default player".into());
    }
    if it.kind == Kind::Http && (!it.resumable || it.size == 0) && it.status == Status::Downloading {
        return Err("This server doesn't allow jumping around in the file, so it can only be played once it finishes".into());
    }
    // Start it now if it's waiting, first in line.
    if it.paused || matches!(it.status, Status::Queued | Status::Paused) {
        model::with(|st| st.get_mut(id).map(|i| i.priority = i.priority.max(1)));
        resume(vec![id]);
    }
    let url = crate::stream::url(id, file, &name).await?;
    let title = std::path::Path::new(&name).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(name);
    crate::stream::launch(&url, &title)
}

fn stop_http(id: u64) {
    if let Some(t) = rt().http.get(&id) {
        t.ctl.stop.store(true, Ordering::Relaxed);
    }
}

/// Waits (briefly) for a direct download to stop and save its progress.
async fn stop_http_wait(id: u64) {
    stop_http(id);
    for _ in 0..50 {
        let finished = rt().http.get(&id).map(|t| t.handle.is_finished()).unwrap_or(true);
        if finished {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    rt().http.remove(&id);
}

// ---------------------------------------------------------------- finishing

fn mark_finished(id: u64) {
    let kind = model::with(|st| {
        st.get_mut(id).map(|it| {
            if it.kind == Kind::Http {
                it.status = Status::Completed;
                it.speed_down = 0;
                it.eta = -1;
                it.note.clear();
            }
            if it.finished_at == 0 {
                it.finished_at = chrono::Utc::now().timestamp();
            }
            it.kind
        })
    });
    if kind.is_none() || !rt().finishing.insert(id) {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        after_finish(id);
        rt().finishing.remove(&id);
    });
}

/// The path to check for a download: its file, or a torrent's folder (or single file).
fn scan_path(it: &Item) -> Option<std::path::PathBuf> {
    match it.kind {
        Kind::Torrent => {
            let files = torrent::files(&it.info_hash);
            let first = files.first()?.0.clone();
            let root = std::path::Path::new(&first).components().next()?.as_os_str().to_owned();
            Some(std::path::Path::new(&it.save_dir).join(root))
        }
        _ if !it.file_name.is_empty() => Some(it.file_path()),
        _ => None,
    }
}

/// An existing download of the same link (or the same file name), newest first.
pub fn duplicate_of(url: &str, name: &str) -> Option<u64> {
    let norm = |u: &str| u.trim().trim_end_matches('/').to_ascii_lowercase();
    let u = norm(url);
    let n = model::sanitize(name.trim()).to_ascii_lowercase();
    model::with(|st| {
        st.items
            .iter()
            .rev()
            .find(|it| {
                (!u.is_empty() && (norm(&it.source) == u || norm(&it.final_url) == u || norm(&it.debrid_link) == u))
                    || (!n.is_empty() && it.kind != Kind::Torrent && it.file_name.to_ascii_lowercase() == n)
            })
            .map(|it| it.id)
    })
}

/// Runs the safety check on a download and stores the result. Blocking; shows progress and
/// can be stopped with `deepscan::cancel(id)`.
pub fn scan_item(id: u64) -> Option<crate::safety::Report> {
    let it = model::with(|st| st.get(id).cloned())?;
    let path = scan_path(&it).filter(|p| p.exists())?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let source = if it.kind == Kind::Torrent { String::new() } else { it.source.clone() };
    let ctl = crate::deepscan::begin(id);
    let ticker = progress_ticker(id, ctl.clone());
    let mut r = crate::safety::scan_with(&path, &name, &source, &it.final_url, &ctl);
    // An earlier scan of the extracted files still counts.
    if let Some(old) = it.safety.as_ref().filter(|o| o.extracted) {
        if let Some(extra) = extracted_part(old) {
            r = crate::deepscan::merge_extracted(&r, &extra);
        }
    }
    crate::deepscan::end(id);
    let _ = ticker.join();
    store_report(id, &r);
    Some(r)
}

/// The extracted-files part of an earlier report, to carry over on a rescan.
fn extracted_part(old: &crate::safety::Report) -> Option<crate::safety::Report> {
    let files: Vec<_> = old.files.iter().filter(|f| f.path.starts_with("Extracted/")).map(|f| crate::deepscan::FileResult { path: f.path.trim_start_matches("Extracted/").to_string(), ..f.clone() }).collect();
    if files.is_empty() {
        return None;
    }
    let findings = old.findings.iter().filter_map(|x| x.text.strip_prefix("After extracting: ").map(|t| crate::safety::Finding { text: t.to_string(), ..x.clone() })).collect();
    let mut r = crate::safety::Report::build("file", findings, None);
    r.verdict = if files.iter().any(|f| f.verdict == "malicious") { "malicious".into() } else if files.iter().any(|f| f.verdict == "suspicious") { "suspicious".into() } else { "clean".into() };
    r.files = files;
    Some(r)
}

fn store_report(id: u64, r: &crate::safety::Report) {
    model::with(|st| st.get_mut(id).map(|i| i.safety = Some(r.clone())));
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
}

/// Sends the item every half second while it's being scanned, so the progress shows.
fn progress_ticker(id: u64, _ctl: std::sync::Arc<crate::deepscan::Ctl>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if crate::deepscan::running(id).is_none() {
            break;
        }
        if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
            emit("items", vec![v]);
        }
    })
}

/// Scans what was extracted from a download and adds it to the download's report.
fn scan_extracted(id: u64, dir: &std::path::Path) -> Option<crate::safety::Report> {
    let main = model::with(|st| st.get(id).and_then(|i| i.safety.clone()))?;
    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let ctl = crate::deepscan::begin(id);
    let ticker = progress_ticker(id, ctl.clone());
    let extra = crate::deepscan::scan(dir, &name, Vec::new(), &crate::deepscan::Options::from_settings(), &ctl);
    crate::deepscan::end(id);
    let _ = ticker.join();
    let r = crate::deepscan::merge_extracted(&main, &extra);
    store_report(id, &r);
    Some(r)
}

/// Pauses a flagged download until the user reviews it: nothing is extracted, opened or seeded.
fn hold(id: u64, r: &crate::safety::Report) {
    let it = model::with(|st| {
        st.get_mut(id).map(|i| {
            i.held = true;
            i.note = "Held for review".into();
            if i.kind == Kind::Torrent {
                i.paused = true;
                if i.status == Status::Seeding {
                    i.status = Status::Completed;
                }
            }
            i.clone()
        })
    });
    let Some(it) = it else { return };
    if it.kind == Kind::Torrent {
        let h = it.info_hash.clone();
        tauri::async_runtime::block_on(async move { torrent::pause(&h).await });
    }
    let what = crate::deepscan::verdict_label(&r.verdict);
    let why = r.findings.iter().find(|f| f.level == "bad").or(r.findings.first()).map(|f| f.text.clone()).unwrap_or_default();
    notify::show(id, &format!("{what}: held for your review"), &format!("{}: {why}", it.name), false);
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    emit("review", id);
}

fn flagged(r: &crate::safety::Report) -> bool {
    matches!(r.verdict.as_str(), "malicious" | "suspicious")
}

/// The user reviewed a held download and chose to continue: carry on where Haul stopped
/// (extracting, then notifying), and resume seeding a torrent.
pub fn release(id: u64) {
    let it = model::with(|st| {
        st.get_mut(id).filter(|i| i.held).map(|i| {
            i.held = false;
            i.note.clear();
            i.clone()
        })
    });
    let Some(it) = it else { return };
    if it.kind == Kind::Torrent {
        resume(vec![id]);
    }
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    tauri::async_runtime::spawn_blocking(move || {
        if rt().finishing.insert(id) {
            finish_rest(id, true);
            rt().finishing.remove(&id);
        }
    });
}

pub fn is_held(id: u64) -> bool {
    model::with(|st| st.get(id).is_some_and(|i| i.held))
}

fn after_finish(id: u64) {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return };
    let s = settings::get();
    // Checksum
    if it.kind == Kind::Http && !it.sha256.trim().is_empty() {
        model::with(|st| st.get_mut(id).map(|i| i.hash_state = "checking".into()));
        let state = match http::sha256_file(&it.file_path()) {
            Ok(h) if h.eq_ignore_ascii_case(it.sha256.trim()) => "ok",
            Ok(_) => "mismatch",
            Err(_) => "mismatch",
        };
        model::with(|st| {
            if let Some(i) = st.get_mut(id) {
                i.hash_state = state.into();
                if state == "mismatch" {
                    i.status = Status::Error;
                    i.error = "SHA-256 doesn't match: the file may be damaged or changed".into();
                }
            }
        });
        if state == "mismatch" {
            notify::show(id, "Checksum mismatch", &it.name, false);
            return;
        }
    }
    // Hugging Face small files: their git blob hash.
    if it.kind == Kind::Http && !it.git_sha1.is_empty() && it.sha256.is_empty() {
        model::with(|st| st.get_mut(id).map(|i| i.hash_state = "checking".into()));
        let ok = crate::hf::git_blob_sha1(&it.file_path()).map(|h| h.eq_ignore_ascii_case(&it.git_sha1)).unwrap_or(false);
        model::with(|st| {
            if let Some(i) = st.get_mut(id) {
                i.hash_state = if ok { "ok".into() } else { "mismatch".into() };
                if !ok {
                    i.status = Status::Error;
                    i.error = "The file doesn't match its checksum: it may be damaged".into();
                }
            }
        });
        if !ok {
            notify::show(id, "Checksum mismatch", &it.name, false);
            return;
        }
    }
    // Mark it as from the internet, then check it.
    if s.safety_motw && matches!(it.kind, Kind::Http | Kind::Media) {
        crate::safety::mark_of_the_web(&it.file_path(), &it.source, &it.referrer);
    }
    let mut threat = false;
    if s.safety_scan && it.safety.as_ref().is_none_or(|r| r.stage != "file") {
        model::with(|st| st.get_mut(id).map(|i| i.note = "Checking safety…".into()));
        if let Some(r) = scan_item(id) {
            model::with(|st| {
                st.get_mut(id).map(|i| {
                    if i.note == "Checking safety…" {
                        i.note.clear();
                    }
                })
            });
            if s.safety_hold && flagged(&r) {
                hold(id, &r);
                return;
            }
            threat = r.verdict == "malicious" || r.grade == "F";
            if threat {
                let why = r.findings.first().map(|f| f.text.clone()).unwrap_or_default();
                notify::show(id, "This download may be unsafe", &format!("{}: {why}", it.name), false);
            }
        }
        model::with(|st| {
            st.get_mut(id).map(|i| {
                if i.note == "Checking safety…" {
                    i.note.clear();
                }
            })
        });
    }
    if !threat {
        finish_rest(id, false);
    } else {
        notify_done(id);
    }
}

/// After the safety check: extract (then check what came out), then say it's done.
/// `reviewed`: the user already looked at the scan and chose to continue.
fn finish_rest(id: u64, reviewed: bool) {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return };
    let s = settings::get();
    if s.auto_extract && !it.extracted && matches!(extract_all(id, None, reviewed), Flow::Held) {
        return;
    }
    notify_done(id);
}

enum Flow {
    Done,
    Held,
    Stopped,
}

/// The archives a download brings: its file, or a torrent's (wanted) archive files. Only the
/// first part of a set counts; a later part stands in for its first part when that one is
/// there (so finishing the last part of a set starts the extraction).
fn archives_of(it: &Item) -> Vec<std::path::PathBuf> {
    let files: Vec<std::path::PathBuf> = if it.kind == Kind::Torrent {
        torrent::files(&it.info_hash)
            .iter()
            .enumerate()
            .filter(|(i, _)| it.file_prio.get(*i).copied().unwrap_or(1) > 0)
            .map(|(_, (p, _))| std::path::Path::new(&it.save_dir).join(p))
            .collect()
    } else if it.file_name.is_empty() {
        Vec::new()
    } else {
        vec![it.file_path()]
    };
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for f in files {
        let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !extract::is_archive(&name) && !extract::is_secondary_part(&name) {
            continue;
        }
        let a = if extract::is_secondary_part(&name) {
            match extract::first_part(&f) {
                Some(p) => p,
                None => continue,
            }
        } else {
            f
        };
        if !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

fn part_key(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn set_extract(id: u64, state: &str, note: String) {
    model::with(|st| {
        st.get_mut(id).map(|i| {
            i.extract_state = state.into();
            i.note = note;
        })
    });
    model::mark_dirty();
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
}

/// Extracts the download's archives that aren't out yet, then checks what came out (and holds
/// the download if that looks unsafe, unless `reviewed`).
fn extract_all(id: u64, password: Option<String>, reviewed: bool) -> Flow {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return Flow::Stopped };
    let s = settings::get();
    // Torrents keep their archives so they can still seed.
    let delete = s.delete_archive_after_extract && it.kind == Kind::Http;
    let todo: Vec<_> = archives_of(&it).into_iter().filter(|a| !it.extracted_parts.contains(&part_key(a))).collect();
    if todo.is_empty() {
        return Flow::Done;
    }
    let Some(ctl) = extract::begin(id) else { return Flow::Stopped };
    let mut outs = Vec::new();
    let mut flow = Flow::Done;
    for a in &todo {
        let name = part_key(a);
        set_extract(id, "running", "Extracting…".into());
        let r = extract::run(a, &extract::Opts { delete_after: delete, password: password.clone() }, &ctl);
        match r {
            Ok(done) => {
                let out_name = done.out.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let files = if done.files == 1 { "1 file".to_string() } else { format!("{} files", done.files) };
                let mut note = format!("Extracted {files} to {out_name}");
                if done.skipped > 0 {
                    note.push_str(&format!(" ({} left out: links or unsafe names)", done.skipped));
                }
                let out_path = done.out.to_string_lossy().to_string();
                model::with(|st| {
                    st.get_mut(id).map(|i| {
                        i.extracted_parts.push(name.clone());
                        if !i.extracted_to.contains(&out_path) {
                            i.extracted_to.push(out_path);
                        }
                    })
                });
                set_extract(id, "running", note);
                // What came out keeps the "from the internet" mark.
                if s.safety_motw && matches!(it.kind, Kind::Http | Kind::Media) {
                    crate::safety::mark_tree(&done.out, &it.source, &it.referrer);
                }
                outs.push(done.out);
            }
            Err(e) => {
                use extract::Error as E;
                let (state, note) = match &e {
                    E::Stopped => ("stopped", "Extracting stopped: Continue picks up where it left off".to_string()),
                    E::Password { wrong: false } => ("password", format!("{name} needs a password to extract")),
                    E::Password { wrong: true } => ("password", format!("Wrong password for {name} (or it's damaged)")),
                    E::NoSpace { .. } => ("nospace", e.to_string()),
                    E::Waiting(m) => ("waiting", m.clone()),
                    _ => ("error", format!("Couldn't extract: {e}")),
                };
                set_extract(id, state, note);
                match &e {
                    E::Password { wrong } => {
                        emit("extract-password", serde_json::json!({ "id": id, "wrong": wrong, "name": name }));
                        notify::show(id, "Needs a password to extract", &it.name, false);
                    }
                    E::NoSpace { .. } => notify::show(id, "Not enough room to extract", &it.name, false),
                    E::Damaged(_) | E::Failed(_) => notify::show(id, "Couldn't extract", &it.name, false),
                    _ => {}
                }
                flow = Flow::Stopped;
                break;
            }
        }
    }
    extract::end(id);
    if matches!(flow, Flow::Done) {
        model::with(|st| {
            st.get_mut(id).map(|i| {
                i.extracted = true;
                i.extract_state = "done".into();
            })
        });
        model::mark_dirty();
        if s.safety_scan && s.safety_thorough {
            for out in &outs {
                let note = model::with(|st| st.get_mut(id).map(|i| std::mem::replace(&mut i.note, "Checking extracted files…".into()))).unwrap_or_default();
                let r = scan_extracted(id, out);
                model::with(|st| st.get_mut(id).map(|i| i.note = note));
                if let Some(r) = r {
                    if s.safety_hold && !reviewed && flagged(&r) && r.files.iter().any(|f| f.path.starts_with("Extracted/") && matches!(f.verdict.as_str(), "malicious" | "suspicious")) {
                        hold(id, &r);
                        return Flow::Held;
                    }
                }
            }
        }
    }
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    flow
}

/// Extract (or Continue extracting) a finished download now, with a password if it needs one.
pub fn extract_now(id: u64, password: Option<String>) -> Result<(), String> {
    let it = model::with(|st| st.get(id).cloned()).ok_or("That download isn't there any more")?;
    if !it.is_finished() {
        return Err("Only finished downloads can be extracted".into());
    }
    if it.held {
        return Err("This download is held for review".into());
    }
    if extract::running(id).is_some() {
        return Err("It's already extracting".into());
    }
    let archives = archives_of(&it);
    if archives.is_empty() {
        return Err("There's no archive in this download".into());
    }
    if archives.iter().all(|a| it.extracted_parts.contains(&part_key(a))) {
        return Err("There's nothing left to extract".into());
    }
    std::thread::spawn(move || {
        if matches!(extract_all(id, password, false), Flow::Done) {
            if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
                emit("items", vec![v]);
            }
            notify::show(id, "Extracted", &it.name, true);
        }
    });
    Ok(())
}

/// Stops extracting (what's finished is kept for Continue).
pub fn extract_stop(id: u64) {
    extract::stop(id);
}

/// Waits (briefly) for an extraction to let go of its files.
async fn wait_extract(ids: &[u64]) {
    for _ in 0..100 {
        if !ids.iter().any(|id| extract::running(*id).is_some()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn notify_done(id: u64) {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return };
    if !it.notified {
        model::with(|st| st.get_mut(id).map(|i| i.notified = true));
        if settings::get().notify_complete {
            notify::show(id, "Download complete", &it.name, true);
        }
    }
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
}

// ---------------------------------------------------------------- adding

#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct HttpAdd {
    pub url: String,
    pub name: String,
    pub folder: String,
    pub category: String,
    pub sha256: String,
    pub referrer: String,
    pub cookies: String,
    pub user_agent: String,
    pub connections: u32,
    pub paused: bool,
    pub priority: i8,
    /// Get the file through Real-Debrid (decided by the caller).
    pub debrid: bool,
    /// Hugging Face: git blob SHA-1 for small files, and whether to send the token.
    pub git_sha1: String,
    pub hf_auth: bool,
}

pub fn add_http(a: HttpAdd) -> Result<u64, String> {
    let url = a.url.trim().to_string();
    let parsed = url::Url::parse(&url).map_err(|_| "That doesn't look like a link".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https" | "ftp" | "ftps" | "ftpes") {
        return Err("Only http, https and ftp links can be downloaded directly".into());
    }
    let sha = a.sha256.trim().to_ascii_lowercase();
    if !sha.is_empty() && (sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit())) {
        return Err("A SHA-256 is 64 hexadecimal characters".into());
    }
    let name = model::sanitize(a.name.trim());
    let id = model::with(|st| {
        st.insert(Item {
            kind: Kind::Http,
            name: if a.name.trim().is_empty() { http::url_name(&url).unwrap_or_else(|| url.clone()) } else { name.clone() },
            file_name: if a.name.trim().is_empty() { String::new() } else { name.clone() },
            // Real-Debrid links get their direct link when they start (see http::run).
            source: if a.debrid { String::new() } else { url.clone() },
            debrid_link: if a.debrid { url.clone() } else { String::new() },
            referrer: a.referrer,
            cookies: a.cookies,
            user_agent: a.user_agent,
            save_dir: a.folder.trim().to_string(),
            category: a.category,
            sha256: sha,
            connections: a.connections,
            git_sha1: a.git_sha1,
            hf_auth: a.hf_auth,
            safety: Some(crate::safety::link_report(&url, "", &if a.name.trim().is_empty() { http::url_name(&url).unwrap_or_default() } else { name.clone() }, "", 0)),
            paused: a.paused,
            priority: a.priority,
            status: if a.paused { Status::Paused } else { Status::Queued },
            ratio_limit: -1.0,
            seed_time_limit: -1,
            eta: -1,
            ..Default::default()
        })
    });
    Ok(id)
}

/// A video / music download (one per video; playlists add one each).
#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaAdd {
    pub url: String,
    pub title: String,
    pub options: crate::media::MediaOptions,
    /// "" = by the sorting rules (Video / Music).
    pub folder: String,
    pub referrer: String,
    pub paused: bool,
}

pub fn add_media(a: MediaAdd) -> Result<u64, String> {
    let url = a.url.trim().to_string();
    if url::Url::parse(&url).is_err() {
        return Err("That doesn't look like a link".into());
    }
    let title = if a.title.trim().is_empty() { http::url_name(&url).unwrap_or_else(|| url.clone()) } else { a.title.trim().to_string() };
    Ok(model::with(|st| {
        st.insert(Item {
            kind: Kind::Media,
            name: title,
            source: url,
            referrer: a.referrer,
            save_dir: paths::expand_env(a.folder.trim()),
            category: if a.options.audio() { "Music".into() } else { "Video".into() },
            media: Some(a.options),
            paused: a.paused,
            status: if a.paused { Status::Paused } else { Status::Queued },
            ratio_limit: -1.0,
            seed_time_limit: -1,
            eta: -1,
            ..Default::default()
        })
    }))
}

#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct TorrentAdd {
    /// A magnet link, or a path to a .torrent file.
    pub source: String,
    /// Raw .torrent bytes (from a dropped/opened file in the UI).
    pub bytes: Option<Vec<u8>>,
    /// Skip the file-picking dialog.
    pub direct: bool,
    /// Download through Real-Debrid (None = Settings decide).
    pub debrid: Option<bool>,
    /// Haul category to file it under ("" = sort it as usual).
    pub category: String,
    /// Save here ("" = the category's folder).
    pub folder: String,
    /// Add it paused.
    pub paused: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AddResult {
    pub id: u64,
    pub existing: bool,
}

pub fn add_torrent(a: TorrentAdd) -> Result<AddResult, String> {
    let via_debrid = a.debrid.unwrap_or_else(|| settings::with(|s| s.debrid_torrents == "always")) && debrid::active();
    let src = a.source.trim().to_string();
    let bytes: Vec<u8> = if let Some(b) = a.bytes {
        b
    } else if src.starts_with("magnet:") {
        src.clone().into_bytes()
    } else if src.starts_with("http://") || src.starts_with("https://") {
        return Err("download-torrent-url".into());
    } else {
        let path = src.trim_matches('"');
        std::fs::read(path).map_err(|e| format!("Couldn't open {path}: {e}"))?
    };
    let hash = torrent::quick_hash(&bytes).ok_or("That isn't a valid magnet link or .torrent file")?;
    if let Some(existing) = model::with(|st| st.by_hash(&hash).map(|i| i.id)) {
        return Ok(AddResult { id: existing, existing: true });
    }
    let is_magnet = bytes.starts_with(b"magnet:");
    let name = if is_magnet {
        torrent::magnet_name(&src).unwrap_or_else(|| hash.clone())
    } else {
        librqbit::torrent_from_bytes(&bytes)
            .ok()
            .and_then(|t| t.info.data.name.as_ref().map(|n| String::from_utf8_lossy(n.as_ref()).to_string()))
            .unwrap_or_else(|| hash.clone())
    };
    let show_dialog = settings::with(|s| s.show_add_dialog) && !a.direct;
    if via_debrid && !is_magnet {
        std::fs::create_dir_all(paths::get().torrents()).ok();
        let _ = std::fs::write(torrent::torrent_file_path(&hash), &bytes);
    }
    let target = Target { category: a.category.trim().to_string(), folder: a.folder.trim().to_string(), paused: a.paused };
    let chosen = (!target.category.is_empty() || !target.folder.is_empty()).then(|| target_dir(&target));
    let id = model::with(|st| {
        st.insert(Item {
            kind: if via_debrid { Kind::Debrid } else { Kind::Torrent },
            // Real-Debrid reads these when its files come down.
            category: if via_debrid { chosen.as_ref().map(|c| c.0.clone()).unwrap_or_default() } else { String::new() },
            save_dir: if via_debrid { chosen.as_ref().map(|c| c.1.clone()).unwrap_or_default() } else { String::new() },
            cloud_only: via_debrid && settings::with(|s| s.debrid_cloud_only),
            debrid_keep: via_debrid && settings::with(|s| s.debrid_cloud_only),
            name,
            source: if is_magnet { src.clone() } else { format!("magnet:?xt=urn:btih:{hash}") },
            info_hash: hash.clone(),
            status: Status::Metadata,
            ratio_limit: -1.0,
            seed_time_limit: -1,
            eta: -1,
            ..Default::default()
        })
    });
    {
        let mut r = rt();
        // Only Real-Debrid lets you pick files before it starts; the others fetch it all.
        if show_dialog && (!via_debrid || debrid::picks_files()) {
            r.awaiting.insert(id);
        }
        r.sources.insert(id, bytes);
        if !via_debrid && (chosen.is_some() || target.paused) {
            r.targets.insert(id, target);
        }
    }
    if via_debrid {
        start_debrid(id);
    } else {
        start_meta(id);
    }
    Ok(AddResult { id, existing: false })
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TorrentMetaView {
    pub id: u64,
    pub name: String,
    pub hash: String,
    pub files: Vec<(String, u64)>,
    pub folder: String,
    pub category: String,
    pub size: u64,
    /// Files are picked for Real-Debrid (no per-file priority).
    pub debrid: bool,
}

fn start_meta(id: u64) {
    if torrent::session().is_none() {
        return; // retried by the tick once the engine runs
    }
    let source = {
        let r = rt();
        r.sources.get(&id).cloned()
    }
    .or_else(|| {
        model::with(|st| st.get(id).map(|i| {
            let file = torrent::torrent_file_path(&i.info_hash);
            std::fs::read(file).unwrap_or_else(|_| i.source.clone().into_bytes())
        }))
    });
    let Some(source) = source else { return };
    let h = tauri::async_runtime::spawn(async move {
        let res = torrent::fetch_meta(&source).await;
        rt().meta.remove(&id);
        match res {
            Ok(meta) => on_meta(id, meta).await,
            Err(e) => {
                // The engine restarting cancels lookups; the tick starts them again.
                if torrent::session().is_some() {
                    set_error(id, &format!("Couldn't get the torrent's file list: {e:#}"));
                }
            }
        }
    });
    let tauri::async_runtime::JoinHandle::Tokio(h) = h;
    rt().meta.insert(id, h);
}

fn suggest_folder(name: &str, files: &[(String, u64)], source: &str) -> (String, String) {
    let s = settings::get();
    let category = sorter::categorize_torrent(&s.rules, name, files, source);
    let base = sorter::folder_for(&s, &category);
    (category, base.to_string_lossy().to_string())
}

/// A rule's category and folder as (category, folder). A folder alone keeps the usual
/// category; a category alone uses that category's folder.
fn target_dir(t: &Target) -> (String, String) {
    let s = settings::get();
    let category = t.category.clone();
    let folder = if t.folder.is_empty() { sorter::folder_for(&s, &category).to_string_lossy().to_string() } else { paths::expand_env(&t.folder) };
    (category, folder)
}

/// Where a torrent's files go: multi-file torrents get their own folder.
pub fn torrent_dir(base: &str, name: &str, file_count: usize) -> String {
    if file_count > 1 {
        std::path::Path::new(base).join(model::sanitize(name)).to_string_lossy().to_string()
    } else {
        base.to_string()
    }
}

async fn on_meta(id: u64, meta: torrent::Meta) {
    let total: u64 = meta.files.iter().map(|f| f.1).sum();
    let source = model::with(|st| st.get(id).map(|i| i.source.clone())).unwrap_or_default();
    let (mut category, mut base) = suggest_folder(&meta.name, &meta.files, &source);
    let target = rt().targets.remove(&id).unwrap_or_default();
    if !target.category.is_empty() || !target.folder.is_empty() {
        let (c, f) = target_dir(&target);
        if !c.is_empty() {
            category = c;
        }
        base = f;
    }
    let awaiting = rt().awaiting.contains(&id);
    rt().sources.remove(&id);
    model::with(|st| {
        if let Some(it) = st.get_mut(id) {
            it.name = meta.name.clone();
            it.size = total;
            it.category = category.clone();
            it.note = if awaiting { "Choose files to start".into() } else { String::new() };
        }
    });
    if awaiting {
        let view = TorrentMetaView { id, name: meta.name.clone(), hash: meta.hash.clone(), files: meta.files.clone(), folder: base, category, size: total, debrid: false };
        rt().pending.push(view.clone());
        emit("torrent-meta", view);
        crate::show_main_window();
    } else {
        let prio = vec![2u8; meta.files.len()];
        let _ = confirm_torrent(TorrentConfirm { id, folder: base, priorities: prio, paused: target.paused, sequential: false, cloud_only: None, category }).await;
    }
}

#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct TorrentConfirm {
    pub id: u64,
    pub folder: String,
    /// One per file: 0 skip, 1 low, 2 normal, 3 high.
    pub priorities: Vec<u8>,
    pub paused: bool,
    pub sequential: bool,
    pub category: String,
    /// Debrid torrents: keep it in the cloud only (None: as it was added).
    #[serde(default)]
    pub cloud_only: Option<bool>,
}

/// Torrents whose file list is waiting for the user (the UI shows them one at a time).
pub fn pending_meta() -> Vec<TorrentMetaView> {
    rt().pending.clone()
}

pub async fn confirm_torrent(c: TorrentConfirm) -> Result<(), String> {
    {
        let mut r = rt();
        r.awaiting.remove(&c.id);
        r.pending.retain(|p| p.id != c.id);
    }
    let Some(it) = model::with(|st| st.get(c.id).cloned()) else { return Err("gone".into()) };
    if it.kind == Kind::Debrid {
        // Real-Debrid: remember the choice; the job tells Real-Debrid.
        let ids = rt().rd_files.get(&c.id).cloned().unwrap_or_default();
        let picked: Vec<u64> = ids.iter().zip(c.priorities.iter().chain(std::iter::repeat(&2))).filter(|(_, p)| **p > 0).map(|(id, _)| *id).collect();
        if picked.is_empty() {
            return Err("Pick at least one file".into());
        }
        model::with(|st| {
            if let Some(i) = st.get_mut(c.id) {
                i.debrid_files = if picked.len() == ids.len() { vec![] } else { picked.clone() };
                i.save_dir = paths::expand_env(&c.folder);
                if !c.category.is_empty() {
                    i.category = c.category.clone();
                }
                i.paused = c.paused;
                i.note.clear();
                if let Some(v) = c.cloud_only {
                    i.cloud_only = v;
                    // Removing a cloud-only download from Haul leaves it in the account.
                    i.debrid_keep = v;
                }
            }
        });
        return Ok(());
    }
    let files = torrent::files(&it.info_hash);
    let mut prio = c.priorities.clone();
    prio.resize(files.len(), 2);
    if prio.iter().all(|p| *p == 0) {
        return Err("Pick at least one file".into());
    }
    let dir = torrent_dir(&paths::expand_env(&c.folder), &it.name, files.len());
    let size: u64 = files.iter().zip(&prio).filter(|(_, p)| **p > 0).map(|(f, _)| f.1).sum();
    model::with(|st| {
        if let Some(i) = st.get_mut(c.id) {
            i.save_dir = dir.clone();
            i.file_prio = prio.clone();
            i.sequential = c.sequential;
            i.paused = c.paused;
            i.size = size;
            i.note.clear();
            if !c.category.is_empty() {
                i.category = c.category.clone();
            }
            i.status = if c.paused { Status::Paused } else { Status::Queued };
        }
    });
    // Added paused; the queue starts it when there's a slot.
    if let Err(e) = torrent::add(&it.info_hash, &dir, Some(selected_files(&prio)), true).await {
        set_error(c.id, &format!("{e:#}"));
        return Err(format!("{e:#}"));
    }
    rt().live.remove(&c.id);
    Ok(())
}

/// The user closed the file dialog without adding.
pub async fn cancel_torrent(id: u64) {
    {
        let mut r = rt();
        r.awaiting.remove(&id);
        r.pending.retain(|p| p.id != id);
    }
    remove(vec![id], false).await;
}

// ---------------------------------------------------------------- Real-Debrid torrents

/// Force Recheck: re-verifies a torrent's files on disk against its piece hashes (the engine's
/// own check, with the saved piece record thrown away). Valid pieces are kept; missing or
/// corrupted ones are downloaded again. A torrent the user paused stays paused afterwards;
/// an active one carries on and fetches what's missing.
pub async fn force_recheck(id: u64) -> Result<(), String> {
    let it = model::with(|st| st.get(id).cloned()).ok_or("That torrent is gone")?;
    if it.kind != Kind::Torrent || it.info_hash.is_empty() {
        return Err("Only torrents can be rechecked".into());
    }
    if it.status == Status::Metadata || it.file_prio.is_empty() {
        return Err("Haul is still getting this torrent's file list; recheck it once that's done".into());
    }
    if it.status == Status::Checking || rt().rechecking.contains(&id) {
        return Err("This torrent is already being checked".into());
    }
    torrent::session().ok_or("Torrents are stopped (Settings › Torrents), so it can't be checked now")?;
    // Paused by the user (or held for review, or waiting for a free slot): stays paused after.
    let keep_paused = it.paused || it.held || it.status == Status::Queued;
    rt().rechecking.insert(id);
    model::with(|st| {
        st.get_mut(id).map(|i| {
            i.status = Status::Checking;
            i.error.clear();
            i.speed_down = 0;
            i.speed_up = 0;
            i.note.clear();
        })
    });
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    let result = async {
        // Not loaded in the engine yet: load it paused (it runs its usual start-up check),
        // wait for that, then recheck.
        if torrent::handle(&it.info_hash).is_none() {
            torrent::add(&it.info_hash, &it.save_dir, Some(selected_files(&it.file_prio)), true).await.map_err(|e| format!("{e:#}"))?;
            let started = Instant::now();
            while torrent::stats(&it.info_hash).is_some_and(|s| s.state == "checking") {
                if started.elapsed() > Duration::from_secs(3600) {
                    return Err("The torrent's start-up check didn't finish".to_string());
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
        torrent::force_recheck(&it.info_hash, keep_paused).await.map_err(|e| format!("{e:#}"))
    }
    .await;
    if let Err(e) = &result {
        rt().rechecking.remove(&id);
        model::with(|st| {
            st.get_mut(id).map(|i| {
                i.status = Status::Error;
                i.error = format!("Recheck failed: {e}");
            })
        });
        if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
            emit("items", vec![v]);
        }
    }
    result
}

/// Downloads a torrent that's already in the debrid account (the cloud library). Its files
/// come down like any debrid torrent; removing it from Haul leaves it in the account.
pub fn add_from_cloud(cloud_id: &str, name: &str, size: u64, hash: &str) -> u64 {
    if let Some(existing) = model::with(|st| st.items.iter().find(|i| i.debrid_id == cloud_id && i.status != Status::Error).map(|i| i.id)) {
        let _ = download_to_pc(existing);
        return existing;
    }
    let id = model::with(|st| {
        st.insert(Item {
            kind: Kind::Debrid,
            name: if name.is_empty() { "Debrid download".into() } else { name.to_string() },
            source: if hash.len() >= 32 { format!("magnet:?xt=urn:btih:{hash}") } else { String::new() },
            info_hash: hash.to_ascii_lowercase(),
            debrid_id: cloud_id.to_string(),
            debrid_keep: true,
            size,
            status: Status::Metadata,
            ratio_limit: -1.0,
            seed_time_limit: -1,
            eta: -1,
            ..Default::default()
        })
    });
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    start_debrid(id);
    id
}

fn start_debrid(id: u64) {
    let h = tauri::async_runtime::spawn(async move {
        if let Err(e) = debrid_job(id).await {
            paths::log(format!("real-debrid {id}: {e}"));
            set_error(id, &e);
            // The last progress line ("downloading") no longer applies.
            model::with(|st| st.get_mut(id).map(|i| i.note.clear()));
        }
    });
    let tauri::async_runtime::JoinHandle::Tokio(h) = h;
    if let Some(old) = rt().debrid_jobs.insert(id, h) {
        old.abort();
    }
}

fn transient(e: &str) -> bool {
    e.starts_with("Couldn't reach") || e.contains("busy")
}

/// Adds the torrent to Real-Debrid (once), lets the user pick files, follows Real-Debrid's
/// progress, then turns the finished files into direct downloads.
async fn debrid_job(id: u64) -> Result<(), String> {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return Ok(()) };
    let mut rd = it.debrid_id.clone();
    if rd.is_empty() {
        let saved = rt().sources.get(&id).cloned();
        let bytes = saved
            .or_else(|| std::fs::read(torrent::torrent_file_path(&it.info_hash)).ok())
            .unwrap_or_else(|| it.source.clone().into_bytes());
        rd = if bytes.starts_with(b"magnet:") {
            debrid::add_magnet(&String::from_utf8_lossy(&bytes)).await?
        } else {
            debrid::add_torrent_file(bytes).await?
        };
        model::with(|st| st.get_mut(id).map(|i| i.debrid_id = rd.clone()));
        crate::library::cloud_changed();
        rt().sources.remove(&id);
    }
    let mut selected = false;
    let mut shown_picker = false;
    loop {
        let info = match debrid::info(&rd).await {
            Ok(i) => i,
            Err(e) if transient(&e) => {
                tokio::time::sleep(Duration::from_secs(10)).await;
                continue;
            }
            Err(e) => {
                // Gone from the account (or otherwise unusable): Retry adds it again.
                model::with(|st| st.get_mut(id).map(|i| i.debrid_failed = true));
                return Err(e);
            }
        };
        let phase = debrid::phase_of(&info);
        model::with(|st| {
            if let Some(i) = st.get_mut(id) {
                if !info.filename.is_empty() {
                    i.name = info.filename.clone();
                }
                if info.bytes > 0 {
                    i.size = info.bytes;
                    i.done = ((info.progress.clamp(0.0, 100.0) / 100.0) * info.bytes as f64) as u64;
                }
                i.eta = if info.speed > 0 && i.size > i.done { ((i.size - i.done) / info.speed) as i64 } else { -1 };
                match phase {
                    debrid::Phase::Converting | debrid::Phase::PickFiles => i.status = Status::Metadata,
                    debrid::Phase::Working => i.status = Status::Downloading,
                    _ => {}
                }
                if !matches!(phase, debrid::Phase::PickFiles) || !rt().awaiting.contains(&id) {
                    let speed = if info.speed > 0 { format!(" · {}/s", human(info.speed)) } else { String::new() };
                    i.note = format!("{}{speed}", debrid::status_note(&info));
                }
            }
        });
        match phase {
            debrid::Phase::Converting | debrid::Phase::Working => {}
            debrid::Phase::PickFiles => {
                if rt().awaiting.contains(&id) {
                    if !shown_picker {
                        shown_picker = true;
                        let files: Vec<(String, u64)> = info.files.iter().map(|f| (f.path.trim_start_matches('/').to_string(), f.bytes)).collect();
                        let total: u64 = files.iter().map(|f| f.1).sum();
                        let (category, folder) = suggest_folder(&info.filename, &files, &it.source);
                        rt().rd_files.insert(id, info.files.iter().map(|f| f.id).collect());
                        model::with(|st| {
                            st.get_mut(id).map(|i| {
                                i.size = total;
                                i.category = category.clone();
                                i.note = "Choose files to start".into();
                            })
                        });
                        let view = TorrentMetaView { id, name: info.filename.clone(), hash: info.hash.clone(), files, folder, category, size: total, debrid: true };
                        rt().pending.push(view.clone());
                        emit("torrent-meta", view);
                        crate::show_main_window();
                    }
                } else if !selected {
                    selected = true;
                    let picked = model::with(|st| st.get(id).map(|i| i.debrid_files.clone())).unwrap_or_default();
                    debrid::select_files(&rd, &picked).await?;
                }
            }
            debrid::Phase::Ready => {
                if model::with(|st| st.get(id).map(|i| i.cloud_only)).unwrap_or(false) {
                    return cloud_ready(id);
                }
                return finish_debrid(id, &info).await;
            }
            debrid::Phase::Failed(e) => {
                model::with(|st| st.get_mut(id).map(|i| i.debrid_failed = true));
                return Err(e);
            }
        }
        let wait = if matches!(phase, debrid::Phase::Working) { 4 } else { 2 };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// Downloads a file from the debrid service's link list. It comes down like any debrid file:
/// multiple connections, and a fresh link through `link` if the direct one has expired.
pub fn add_debrid_link(name: &str, url: &str, link: &str, size: u64) -> Result<u64, String> {
    if url.is_empty() {
        return Err("That link has no download address".into());
    }
    if let Some(existing) = model::with(|st| st.items.iter().find(|i| i.kind == Kind::Http && (i.source == url || (!link.is_empty() && i.debrid_link == link)) && i.status != Status::Error).map(|i| i.id)) {
        return Ok(existing);
    }
    let s = settings::get();
    let file = model::sanitize(name);
    let category = sorter::categorize(&s.rules, &file, size, url);
    let folder = sorter::folder_for(&s, &category).to_string_lossy().to_string();
    let id = model::with(|st| {
        st.insert(Item {
            kind: Kind::Http,
            name: file.clone(),
            file_name: file,
            source: url.to_string(),
            debrid_link: link.to_string(),
            save_dir: folder,
            category,
            size,
            status: Status::Queued,
            ratio_limit: -1.0,
            seed_time_limit: -1,
            eta: -1,
            ..Default::default()
        })
    });
    if let Some(v) = model::with(|st| st.get(id).map(|i| i.view())) {
        emit("items", vec![v]);
    }
    model::mark_dirty();
    Ok(id)
}

/// "Download as a normal torrent": a torrent the debrid service failed or blocked is downloaded
/// by Haul's own torrent engine instead, into the same folder and category.
pub async fn as_torrent(id: u64) -> Result<u64, String> {
    let it = model::with(|st| st.get(id).cloned()).ok_or("That download isn't there any more")?;
    if it.kind != Kind::Debrid {
        return Err("Only debrid torrents can be switched".into());
    }
    let file = torrent::torrent_file_path(&it.info_hash);
    let bytes = std::fs::read(&file).ok().filter(|b| !b.is_empty()).unwrap_or_else(|| it.source.clone().into_bytes());
    if bytes.is_empty() {
        return Err("Haul doesn't have this torrent's magnet or file any more".into());
    }
    remove(vec![id], false).await;
    let r = add_torrent(TorrentAdd {
        source: if bytes.starts_with(b"magnet:") { String::from_utf8_lossy(&bytes).to_string() } else { String::new() },
        bytes: (!bytes.starts_with(b"magnet:")).then_some(bytes),
        debrid: Some(false),
        category: it.category.clone(),
        folder: it.save_dir.clone(),
        ..Default::default()
    })?;
    Ok(r.id)
}

/// A cloud-only torrent is ready in the debrid account: it stays there, nothing comes down.
fn cloud_ready(id: u64) -> Result<(), String> {
    let name = model::with(|st| {
        st.get_mut(id).map(|i| {
            i.done = i.size;
            i.eta = -1;
            i.status = Status::Completed;
            i.note = format!("In your {} cloud", debrid::name());
            if i.finished_at == 0 {
                i.finished_at = chrono::Utc::now().timestamp();
            }
            let first = !i.notified;
            i.notified = true;
            (i.name.clone(), first)
        })
    });
    model::mark_dirty();
    if let Some((name, true)) = name {
        notify::show(id, &format!("Ready in your {} cloud", debrid::name()), &name, true);
    }
    Ok(())
}

/// "Download to this PC": brings a cloud-only debrid download down like any other.
pub fn download_to_pc(id: u64) -> Result<(), String> {
    download_to_pc_in(id, None)
}

/// The overnight window for "Download tonight": 1 am to 6 am, local time.
pub fn night(hour: u32) -> bool {
    (1..6).contains(&hour)
}

/// "Download tonight": cloud-only debrid downloads come down, and paused ones resume, overnight.
pub fn set_tonight(ids: &[u64], on: bool) -> Result<u32, String> {
    let n = model::with(|st| {
        let mut n = 0;
        for id in ids {
            if let Some(i) = st.get_mut(*id) {
                let eligible = (i.kind == Kind::Debrid && i.cloud_only) || (i.paused && i.status != Status::Completed && i.status != Status::Seeding);
                if eligible || !on {
                    i.tonight = on;
                    n += 1;
                }
            }
        }
        n
    });
    let views: Vec<_> = model::with(|st| ids.iter().filter_map(|id| st.get(*id).map(|i| i.view())).collect());
    emit("items", views);
    model::mark_dirty();
    if on && n == 0 {
        return Err("Only downloads kept in the cloud or paused can wait for tonight".into());
    }
    Ok(n)
}

/// Starts what's waiting for tonight, when it's night. Called from the tick once a minute.
fn start_tonight(hour: u32) {
    if !night(hour) {
        return;
    }
    let due: Vec<(u64, bool)> = model::with(|st| st.items.iter().filter(|i| i.tonight).map(|i| (i.id, i.kind == Kind::Debrid && i.cloud_only)).collect());
    if due.is_empty() {
        return;
    }
    model::with(|st| {
        for (id, _) in &due {
            if let Some(i) = st.get_mut(*id) {
                i.tonight = false;
            }
        }
    });
    let (cloud, paused): (Vec<_>, Vec<_>) = due.into_iter().partition(|(_, c)| *c);
    for (id, _) in &cloud {
        let _ = download_to_pc(*id);
    }
    if !paused.is_empty() {
        resume(paused.iter().map(|(id, _)| *id).collect());
    }
    model::mark_dirty();
    let n = cloud.len() + paused.len();
    notify::show(0, "Overnight downloads started", &format!("{n} download{} waiting for tonight", if n == 1 { " was" } else { "s were" }), false);
}

/// Premium about to run out: checked at start and twice a day, said once a day in the last week.
#[derive(serde::Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Expiring {
    pub service: String,
    pub days: i64,
    pub expiration: String,
}

static EXPIRING: parking_lot::Mutex<Option<Expiring>> = parking_lot::Mutex::new(None);

pub fn expiring() -> Option<Expiring> {
    EXPIRING.lock().clone()
}

/// Days left to say something about, if any (`premium`: seconds left).
pub fn expiry_days(kind: &str, premium: i64) -> Option<i64> {
    if kind != "premium" && premium <= 0 {
        return Some(0);
    }
    (premium < 7 * 86_400).then(|| (premium.max(0) + 86_399) / 86_400)
}

async fn watch_premium() {
    tokio::time::sleep(Duration::from_secs(45)).await;
    loop {
        if debrid::active() {
            if let Ok(a) = debrid::account().await {
                let e = expiry_days(&a.kind, a.premium).map(|days| Expiring { service: debrid::name().to_string(), days, expiration: a.expiration.clone() });
                *EXPIRING.lock() = e.clone();
                if let Some(e) = e {
                    emit("debrid-expiring", e.clone());
                    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                    if settings::with(|s| s.premium_warned_on != today) {
                        settings::update(|s| s.premium_warned_on = today);
                        let msg = if e.days == 0 { format!("Your {} premium has run out", e.service) } else { format!("Your {} premium runs out in {} day{}", e.service, e.days, if e.days == 1 { "" } else { "s" }) };
                        notify::show(0, &msg, "Renew it to keep debrid downloads working", false);
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
    }
}

/// "Download to this PC" into a folder picked then (None: the one chosen when it was added).
pub fn download_to_pc_in(id: u64, folder: Option<&str>) -> Result<(), String> {
    model::with(|st| {
        let i = st.get_mut(id).ok_or("That download isn't there any more")?;
        if i.kind != Kind::Debrid || !i.cloud_only {
            return Ok(false);
        }
        if let Some(f) = folder.map(str::trim).filter(|f| !f.is_empty()) {
            i.save_dir = paths::expand_env(f);
        }
        i.cloud_only = false;
        i.paused = false;
        i.status = Status::Metadata;
        i.note = format!("{}: getting links", debrid::name());
        i.finished_at = 0;
        i.notified = false;
        Ok(true)
    })
    .map(|go| {
        if go {
            model::mark_dirty();
            start_debrid(id);
        }
    })
}

fn human(b: u64) -> String {
    let mb = b as f64 / 1_048_576.0;
    if mb >= 1.0 { format!("{mb:.1} MB") } else { format!("{:.0} KB", b as f64 / 1024.0) }
}

/// Real-Debrid has the files: each becomes a normal multi-connection download. The first one
/// takes this item's place in the list.
async fn finish_debrid(id: u64, info: &debrid::TorrentInfo) -> Result<(), String> {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return Ok(()) };
    if info.links.is_empty() {
        return Err(format!("{} finished but returned no files", debrid::name()));
    }
    let selected: Vec<&debrid::RdFile> = info.files.iter().filter(|f| f.selected == 1).collect();
    let (category, base) = if it.save_dir.is_empty() {
        let files: Vec<(String, u64)> = selected.iter().map(|f| (f.path.trim_start_matches('/').to_string(), f.bytes)).collect();
        suggest_folder(&info.filename, &files, &it.source)
    } else {
        (it.category.clone(), it.save_dir.clone())
    };
    let count = selected.len().max(info.links.len());
    let dir = torrent_dir(&base, &info.filename, count);
    let root = model::sanitize(&info.filename);
    let mut entries = Vec::new();
    for (n, link) in info.links.iter().enumerate() {
        model::with(|st| st.get_mut(id).map(|i| i.note = format!("{}: getting links {}/{}", debrid::name(), n + 1, info.links.len())));
        let u = loop {
            match debrid::unrestrict(link, "").await {
                Ok(u) => break u,
                Err(e) if transient(&e) => tokio::time::sleep(Duration::from_secs(5)).await,
                Err(e) => return Err(e),
            }
        };
        // Keep the torrent's folders when links line up with files (one link per file).
        let rel = if info.links.len() == selected.len() { selected[n].path.trim_start_matches('/').to_string() } else { u.filename.clone() };
        let mut parts: Vec<String> = rel.split('/').filter(|p| !p.is_empty()).map(model::sanitize).collect();
        if parts.len() > 1 && parts[0] == root && count > 1 {
            parts.remove(0); // the torrent's own top folder is already `dir`
        }
        let file = parts.pop().unwrap_or_else(|| model::sanitize(&u.filename));
        let folder = parts.iter().fold(std::path::PathBuf::from(&dir), |p, c| p.join(c));
        entries.push((folder.to_string_lossy().to_string(), file, u.download, link.clone(), u.filesize));
    }
    model::with(|st| {
        for (n, (folder, file, url, link, size)) in entries.into_iter().enumerate() {
            let template = Item {
                kind: Kind::Http,
                name: file.clone(),
                file_name: file,
                source: url,
                debrid_link: link,
                save_dir: folder,
                category: category.clone(),
                size,
                priority: it.priority,
                limit_down: it.limit_down,
                status: Status::Queued,
                ratio_limit: -1.0,
                seed_time_limit: -1,
                eta: -1,
                ..Default::default()
            };
            if n == 0 {
                if let Some(i) = st.get_mut(id) {
                    let added = i.added;
                    *i = Item { id, added, debrid_id: i.debrid_id.clone(), info_hash: i.info_hash.clone(), ..template };
                }
            } else {
                st.insert(template);
            }
        }
    });
    rt().rd_files.remove(&id);
    Ok(())
}

// ---------------------------------------------------------------- actions

pub async fn pause(ids: Vec<u64>) {
    for id in ids {
        let Some(it) = model::with(|st| {
            st.get_mut(id).map(|i| {
                i.paused = true;
                i.clone()
            })
        }) else { continue };
        match it.kind {
            Kind::Http | Kind::Media => stop_http_wait(id).await,
            Kind::Torrent => {
                if let Some(h) = rt().meta.remove(&id) {
                    h.abort();
                }
                // Mid-recheck: let the check finish (pausing would abort it); it's paused
                // as soon as the check is done.
                if rt().rechecking.contains(&id) {
                    continue;
                }
                torrent::pause(&it.info_hash).await;
            }
            // Real-Debrid keeps working on its side; Haul just stops following it.
            Kind::Debrid => {
                if let Some(h) = rt().debrid_jobs.remove(&id) {
                    h.abort();
                }
            }
        }
        model::with(|st| {
            if let Some(i) = st.get_mut(id) {
                if !i.is_finished() {
                    i.status = Status::Paused;
                }
                i.speed_down = 0;
                i.speed_up = 0;
            }
        });
    }
}

pub fn resume(ids: Vec<u64>) {
    model::with(|st| {
        for id in ids {
            if let Some(i) = st.get_mut(id) {
                // A held download is only continued from its review.
                if i.held {
                    continue;
                }
                // Resumed later (a debrid link may have expired meanwhile): allow a fresh link again.
                if !i.debrid_link.is_empty() {
                    i.debrid_renewed = false;
                }
                i.paused = false;
                if i.status == Status::Error {
                    i.error.clear();
                    i.retries = 0;
                }
                if (i.kind == Kind::Torrent && i.file_prio.is_empty()) || i.kind == Kind::Debrid {
                    i.status = Status::Metadata;
                } else if !i.is_finished() {
                    i.status = Status::Queued;
                } else if i.kind == Kind::Torrent {
                    // Resuming a finished torrent means seeding it again.
                    i.status = Status::Seeding;
                    i.note.clear();
                }
            }
        }
    });
}

pub async fn remove(ids: Vec<u64>, delete_files: bool) {
    for id in &ids {
        rt().rechecking.remove(id);
        crate::verify::cancel(*id);
        extract::stop(*id);
    }
    wait_extract(&ids).await;
    // Verify holds the file open: let it let go before the file is deleted.
    for _ in 0..40 {
        if !ids.iter().any(|id| crate::verify::running(*id).is_some()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    for id in ids {
        let it = model::with(|st| st.get(id).cloned());
        let Some(it) = it else { continue };
        // A stopped extraction's finished files can't be continued once the download is gone.
        if it.is_finished() {
            for a in archives_of(&it) {
                extract::discard(&a);
            }
        }
        if let Some(h) = rt().meta.remove(&id) {
            h.abort();
        }
        match it.kind {
            Kind::Http | Kind::Media => {
                stop_http_wait(id).await;
                http::remove_partial(&it);
                if delete_files && it.status == Status::Completed {
                    let _ = std::fs::remove_file(it.file_path());
                }
            }
            Kind::Debrid => {
                if let Some(h) = rt().debrid_jobs.remove(&id) {
                    h.abort();
                }
                if !it.debrid_id.is_empty() && !it.debrid_keep {
                    debrid::delete(&it.debrid_id).await;
                }
            }
            Kind::Torrent => {
                if !it.info_hash.is_empty() {
                    let others = model::with(|st| st.items.iter().filter(|i| i.id != id && i.info_hash == it.info_hash).count());
                    if others == 0 {
                        torrent::remove(&it.info_hash, delete_files).await;
                    }
                }
                if delete_files && !it.file_prio.is_empty() {
                    // librqbit removes files; tidy the torrent's own folder if now empty.
                    let _ = std::fs::remove_dir(&it.save_dir);
                }
            }
        }
        model::with(|st| st.remove(id));
        let mut r = rt();
        r.sent.remove(&id);
        r.live.remove(&id);
        r.retry_at.remove(&id);
        r.awaiting.remove(&id);
        r.pending.retain(|p| p.id != id);
        r.sources.remove(&id);
        r.rd_files.remove(&id);
    }
    model::save_if_dirty();
}

pub fn retry(ids: Vec<u64>) {
    model::with(|st| {
        for id in &ids {
            if let Some(i) = st.get_mut(*id) {
                i.retries = 0;
                i.error.clear();
                i.paused = false;
                i.hash_state.clear();
                // A debrid download whose link stopped working: ask the service for a fresh
                // link (Retry used to reuse the dead one).
                if i.kind == Kind::Http && !i.debrid_link.is_empty() && i.status == Status::Error {
                    i.debrid_renewed = false;
                    i.source.clear();
                }
                // A torrent the debrid service failed: add it to the service again (asking
                // about the failed one would only fail again). The failed one is removed.
                if i.kind == Kind::Debrid && i.debrid_failed {
                    let old = std::mem::take(&mut i.debrid_id);
                    i.debrid_failed = false;
                    i.done = 0;
                    i.status = Status::Metadata;
                    i.note = format!("{}: adding it again", debrid::name());
                    if !old.is_empty() {
                        tauri::async_runtime::spawn(async move { debrid::delete(&old).await });
                    }
                    if let Some(h) = rt().debrid_jobs.remove(id) {
                        h.abort();
                    }
                }
                if i.status == Status::Error {
                    i.status = if i.kind == Kind::Torrent && i.file_prio.is_empty() { Status::Metadata } else { Status::Queued };
                }
                // A checksum failure means the file is bad: download it again from scratch.
                if i.kind == Kind::Http && i.done >= i.size && i.size > 0 {
                    let _ = std::fs::remove_file(i.file_path());
                    i.segments.clear();
                    i.done = 0;
                    i.file_name.clear();
                    i.status = Status::Queued;
                    i.notified = false;
                    i.finished_at = 0;
                }
            }
        }
    });
    for id in ids {
        rt().retry_at.remove(&id);
    }
}

/// Verify: checks a finished direct, debrid or video download (archives against the checksums
/// stored inside them, files against a published checksum, otherwise complete and readable).
/// Torrents use Force recheck. Runs in the background; the result lands on the item.
pub fn verify(id: u64) -> Result<(), String> {
    let it = model::with(|st| st.get(id).cloned()).ok_or("That download isn't there any more")?;
    if it.kind == Kind::Torrent || it.kind == Kind::Debrid {
        return Err("Torrents are checked with Force recheck".into());
    }
    if it.status != Status::Completed {
        return Err("Only finished downloads can be verified".into());
    }
    if it.file_name.is_empty() {
        return Err("This download has no file to verify".into());
    }
    let ctl = crate::verify::begin(id).ok_or("It's already being verified")?;
    model::with(|st| {
        if let Some(i) = st.get_mut(id) {
            i.verify_state.clear();
            i.verify_note.clear();
        }
    });
    let size = if it.kind == Kind::Http { it.size } else { 0 };
    std::thread::spawn(move || {
        let path = it.file_path();
        let out = crate::verify::verify(&path, size, &it.sha256, &it.git_sha1, &ctl);
        crate::verify::end(id);
        use crate::verify::Outcome;
        let (state, note) = match out {
            Outcome::Intact { what } => ("intact", what),
            Outcome::Damaged { what } => ("damaged", what),
            Outcome::Readable { what } => ("readable", what),
            Outcome::Unchecked { what } => ("unchecked", what),
            Outcome::Stopped => ("", String::new()),
        };
        model::with(|st| {
            if let Some(i) = st.get_mut(id) {
                i.verify_state = state.into();
                i.verify_note = note;
                if !state.is_empty() {
                    i.verified_at = chrono::Utc::now().timestamp();
                }
            }
        });
        model::mark_dirty();
        if state == "damaged" {
            notify::show(id, "Damaged download", &it.name, false);
        } else if !state.is_empty() {
            notify::show(id, if state == "intact" { "Verified: all good" } else { "Verify finished" }, &it.name, true);
        }
    });
    Ok(())
}

pub fn verify_cancel(id: u64) {
    crate::verify::cancel(id);
}

/// Download again: deletes a finished direct or debrid download and fetches it from scratch.
/// Debrid downloads get a fresh link from the service.
pub fn redownload(id: u64) -> Result<(), String> {
    if crate::verify::running(id).is_some() {
        return Err("Wait for Verify to finish, or stop it".into());
    }
    if extract::running(id).is_some() {
        return Err("Wait for extracting to finish, or stop it".into());
    }
    if let Some(it) = model::with(|st| st.get(id).cloned()) {
        for a in archives_of(&it) {
            extract::discard(&a);
        }
    }
    model::with(|st| {
        let i = st.get_mut(id).ok_or("That download isn't there any more")?;
        if i.kind != Kind::Http {
            return Err("Only direct and debrid downloads can be downloaded again this way".to_string());
        }
        let _ = std::fs::remove_file(i.file_path());
        if !i.debrid_link.is_empty() {
            i.debrid_renewed = false;
            i.source.clear();
        }
        i.segments.clear();
        i.done = 0;
        i.file_name.clear();
        i.error.clear();
        i.retries = 0;
        i.paused = false;
        i.hash_state.clear();
        i.verify_state.clear();
        i.verify_note.clear();
        i.verified_at = 0;
        i.extracted = false;
        i.extract_state.clear();
        i.extracted_parts.clear();
        i.status = Status::Queued;
        i.notified = false;
        i.finished_at = 0;
        Ok(())
    })?;
    rt().retry_at.remove(&id);
    model::mark_dirty();
    Ok(())
}

/// Moves items in the queue: "top", "up", "down", "bottom".
pub fn move_items(ids: Vec<u64>, dir: &str) {
    let set: HashSet<u64> = ids.iter().copied().collect();
    model::with(|st| {
        let items = &mut st.items;
        let len = items.len();
        match dir {
            "top" | "bottom" => {
                let (sel, rest): (Vec<Item>, Vec<Item>) = items.drain(..).partition(|i| set.contains(&i.id));
                *items = if dir == "top" { sel.into_iter().chain(rest).collect() } else { rest.into_iter().chain(sel).collect() };
            }
            "up" => {
                for i in 1..len {
                    if set.contains(&items[i].id) && !set.contains(&items[i - 1].id) {
                        items.swap(i, i - 1);
                    }
                }
            }
            _ => {
                for i in (0..len.saturating_sub(1)).rev() {
                    if set.contains(&items[i].id) && !set.contains(&items[i + 1].id) {
                        items.swap(i, i + 1);
                    }
                }
            }
        }
    });
    model::mark_dirty();
}

pub fn order() -> Vec<u64> {
    model::with(|st| st.items.iter().map(|i| i.id).collect())
}

#[derive(serde::Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct ItemOptions {
    pub limit_down: Option<u32>,
    pub limit_up: Option<u32>,
    pub priority: Option<i8>,
    pub sequential: Option<bool>,
    pub ratio_limit: Option<f64>,
    pub seed_time_limit: Option<i64>,
    pub connections: Option<u32>,
    pub sha256: Option<String>,
}

pub fn set_options(ids: Vec<u64>, o: ItemOptions) {
    let mut touched = Vec::new();
    model::with(|st| {
        for id in &ids {
            if let Some(i) = st.get_mut(*id) {
                if let Some(v) = o.limit_down {
                    i.limit_down = v;
                }
                if let Some(v) = o.limit_up {
                    i.limit_up = v;
                }
                if let Some(v) = o.priority {
                    i.priority = v.clamp(-1, 1);
                }
                if let Some(v) = o.sequential {
                    i.sequential = v;
                }
                if let Some(v) = o.ratio_limit {
                    i.ratio_limit = v;
                }
                if let Some(v) = o.seed_time_limit {
                    i.seed_time_limit = v;
                }
                if let Some(v) = o.connections {
                    i.connections = v.min(32);
                }
                if let Some(v) = &o.sha256 {
                    i.sha256 = v.trim().to_ascii_lowercase();
                    i.hash_state.clear();
                }
                if i.kind == Kind::Torrent {
                    touched.push((i.info_hash.clone(), i.file_prio.clone(), i.sequential, i.limit_down, i.limit_up));
                }
            }
        }
    });
    for (h, p, s, d, u) in touched {
        torrent::apply_live(&h, &p, s, d, u);
    }
}

pub async fn set_file_priorities(id: u64, prio: Vec<u8>) -> Result<(), String> {
    if prio.iter().all(|p| *p == 0) {
        return Err("Keep at least one file".into());
    }
    let Some((hash, seq, d, u)) = model::with(|st| {
        st.get_mut(id).map(|i| {
            i.file_prio = prio.clone();
            (i.info_hash.clone(), i.sequential, i.limit_down, i.limit_up)
        })
    }) else {
        return Err("gone".into());
    };
    let files = torrent::files(&hash);
    let size: u64 = files.iter().zip(&prio).filter(|(_, p)| **p > 0).map(|(f, _)| f.1).sum();
    model::with(|st| {
        if let Some(i) = st.get_mut(id) {
            i.size = size;
            // Picking more files makes a finished torrent download again.
            if i.is_finished() && i.done < size {
                i.status = Status::Queued;
                i.notified = false;
                i.finished_at = 0;
                i.paused = false;
            }
        }
    });
    torrent::set_only_files(&hash, &selected_files(&prio)).await.map_err(|e| format!("{e:#}"))?;
    torrent::apply_live(&hash, &prio, seq, d, u);
    Ok(())
}

pub fn files_of(id: u64) -> Vec<model::TorrentFile> {
    let Some(it) = model::with(|st| st.get(id).cloned()) else { return vec![] };
    if it.kind != Kind::Torrent {
        return vec![];
    }
    let files = torrent::files(&it.info_hash);
    let done = torrent::stats(&it.info_hash).map(|s| s.file_done).unwrap_or_default();
    files
        .into_iter()
        .enumerate()
        .map(|(i, (path, size))| model::TorrentFile {
            index: i,
            path,
            size,
            done: done.get(i).copied().unwrap_or(0),
            priority: it.file_prio.get(i).copied().unwrap_or(2),
        })
        .collect()
}

/// The path to open for an item (the file itself, or its folder).
pub fn item_path(id: u64) -> Option<std::path::PathBuf> {
    let it = model::with(|st| st.get(id).cloned())?;
    if it.cloud_only {
        return None; // nothing on this PC yet
    }
    match it.kind {
        Kind::Http | Kind::Media => {
            let p = it.file_path();
            if p.exists() { Some(p) } else { Some(std::path::PathBuf::from(&it.save_dir)) }
        }
        Kind::Debrid => Some(std::path::PathBuf::from(&it.save_dir)),
        Kind::Torrent => {
            let files = torrent::files(&it.info_hash);
            let dir = std::path::PathBuf::from(&it.save_dir);
            if files.len() == 1 { Some(dir.join(&files[0].0)) } else { Some(dir) }
        }
    }
}

/// Stops everything cleanly (on quit or before an update).
pub async fn shutdown() {
    let ids: Vec<u64> = rt().http.keys().copied().collect();
    for id in &ids {
        stop_http(*id);
    }
    for id in ids {
        stop_http_wait(id).await;
    }
    model::with(|st| {
        for it in st.items.iter_mut() {
            if it.status == Status::Downloading {
                it.status = Status::Queued;
            }
        }
    });
    model::mark_dirty();
    model::save_if_dirty();
    torrent::shutdown().await;
}

/// Is anything downloading right now (seeding doesn't count)?
pub fn busy() -> bool {
    totals().downloading > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Force Recheck through Haul, as the menu item runs it: Haul's own action, update loop
    /// and queue, with a real (offline) torrent: intact and paused, damaged and paused,
    /// active, paused mid-check, and a failure that's retried.
    #[test]
    fn force_recheck_through_haul() {
        let _engine = torrent::TEST_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("haul-recheck-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("Show");
        std::fs::create_dir_all(&data).unwrap();
        let bytes = |n: usize, seed: u32| -> Vec<u8> { (0..n as u32).map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed) >> 13) as u8).collect() };
        // Unique data per run, so its torrent never matches one a previous run left in the
        // engine's saved session.
        let seed = std::process::id().wrapping_mul(31).wrapping_add(chrono::Utc::now().timestamp_subsec_nanos());
        std::fs::write(data.join("episode1.mkv"), bytes(3 << 20, seed)).unwrap();
        std::fs::write(data.join("extras.bin"), bytes(1 << 20, seed ^ 0x5bd1e995)).unwrap();
        settings::update(|s| {
            s.dht = false;
            s.upnp = false;
        });
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            torrent::start().await.expect("engine");
            let spawner = librqbit::spawn_utils::BlockingSpawner::new(2);
            let made = librqbit::create_torrent(&data, librqbit::CreateTorrentOptions { name: Some("Show"), trackers: vec![], piece_length: Some(256 << 10) }, &spawner).await.unwrap();
            let file = made.as_bytes().unwrap();
            let meta = torrent::fetch_meta(&file).await.unwrap();
            let hash = meta.hash.clone();
            let total = 4u64 << 20;
            let id = model::with(|st| {
                st.insert(Item {
                    kind: Kind::Torrent,
                    name: "Show".into(),
                    info_hash: hash.clone(),
                    save_dir: data.to_string_lossy().to_string(),
                    file_prio: vec![1; meta.files.len()],
                    status: Status::Queued,
                    paused: true,
                    size: total,
                    ratio_limit: -1.0,
                    seed_time_limit: -1,
                    ..Default::default()
                })
            });
            let get = || model::with(|st| st.get(id).cloned()).unwrap();
            // Runs Haul's update loop until the recheck is over.
            async fn settle(id: u64) {
                for _ in 0..400 {
                    tick(0.05).await;
                    let checking = model::with(|st| st.get(id).is_some_and(|i| i.status == Status::Checking)) || rt().rechecking.contains(&id);
                    if !checking {
                        tick(0.05).await;
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                panic!("the recheck never finished");
            }
            torrent::add(&hash, &data.to_string_lossy(), Some(vec![0, 1]), true).await.unwrap();
            while torrent::stats(&hash).is_some_and(|s| s.state == "checking") {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            for _ in 0..3 {
                tick(0.05).await;
            }
            assert_eq!(get().done, total, "all there to begin with: {:?}", get());

            // 1. Intact, paused: shows Checking, can't be started twice, ends complete and paused.
            force_recheck(id).await.unwrap();
            assert_eq!(get().status, Status::Checking);
            assert!(force_recheck(id).await.unwrap_err().contains("already being checked"));
            settle(id).await;
            let it = get();
            assert_eq!((it.status, it.paused, it.done), (Status::Completed, true, total), "{it:?}");
            assert!(torrent::handle(&hash).unwrap().is_paused(), "still paused in the engine");

            // 2. A damaged piece and a deleted file, paused: the bad pieces are found, it stays paused.
            let mut ep = std::fs::read(data.join("episode1.mkv")).unwrap();
            for b in &mut ep[(1 << 20) + 5000..(1 << 20) + 6000] {
                *b ^= 0xFF;
            }
            std::fs::write(data.join("episode1.mkv"), ep).unwrap();
            std::fs::remove_file(data.join("extras.bin")).unwrap();
            force_recheck(id).await.unwrap();
            settle(id).await;
            let it = get();
            assert_eq!(it.status, Status::Paused, "{it:?}");
            assert!(it.paused && torrent::handle(&hash).unwrap().is_paused(), "a paused torrent stays paused");
            assert_eq!(it.done, total - (256 << 10) - (1 << 20), "11 good pieces kept, 5 to download");
            assert_eq!(it.finished_at, 0, "it isn't finished any more");

            // 3. Active: Resume, then recheck: it carries on downloading afterwards.
            resume(vec![id]);
            for _ in 0..5 {
                tick(0.05).await;
            }
            assert_eq!(get().status, Status::Downloading, "{:?}", get());
            force_recheck(id).await.unwrap();
            settle(id).await;
            let it = get();
            assert_eq!((it.status, it.paused), (Status::Downloading, false), "an active torrent resumes: {it:?}");
            assert!(!torrent::handle(&hash).unwrap().is_paused());

            // 4. Paused while the check runs: the check finishes, then it's paused.
            force_recheck(id).await.unwrap();
            pause(vec![id]).await;
            settle(id).await;
            for _ in 0..3 {
                tick(0.05).await;
            }
            let it = get();
            assert_eq!((it.status, it.paused), (Status::Paused, true), "{it:?}");
            assert!(torrent::handle(&hash).unwrap().is_paused());
            assert_eq!(it.done, total - (256 << 10) - (1 << 20), "the check wasn't cut short");

            // 5. A recheck that fails says why, and can be retried.
            torrent::remove(&hash, false).await; // takes the saved .torrent away too
            let err = force_recheck(id).await.unwrap_err();
            let it = get();
            assert_eq!(it.status, Status::Error);
            assert!(it.error.starts_with("Recheck failed:") && err.contains(".torrent"), "{err} / {}", it.error);
            std::fs::write(torrent::torrent_file_path(&hash), &file).unwrap();
            force_recheck(id).await.expect("retry works");
            settle(id).await;
            let it = get();
            assert_eq!((it.status, it.paused), (Status::Paused, true), "{it:?}");
            assert!(it.error.is_empty());

            torrent::remove(&hash, false).await;
            model::with(|st| st.items.retain(|i| i.id != id));
            torrent::shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn limit_split() {
        assert_eq!(split_limit(0, 5, 5), (0, 0));
        // Both busy: half each.
        assert_eq!(split_limit(1_000_000, 600_000, 600_000), (500_000, 500_000));
        // Torrents idle: direct downloads get almost all of it.
        assert_eq!(split_limit(1_000_000, 900_000, 0), (1_000_000, 500_000));
    }

    #[test]
    fn torrent_dirs() {
        assert_eq!(torrent_dir("D:/V", "Show: S1", 3), std::path::Path::new("D:/V").join("Show_ S1").to_string_lossy());
        assert_eq!(torrent_dir("D:/V", "x", 1), "D:/V");
    }

    #[test]
    fn tonight_and_premium() {
        assert!(night(1) && night(5) && !night(0) && !night(6) && !night(14));
        assert_eq!(expiry_days("premium", 30 * 86_400), None);
        assert_eq!(expiry_days("premium", 6 * 86_400 + 5), Some(7));
        assert_eq!(expiry_days("premium", 3600), Some(1));
        assert_eq!(expiry_days("free", 0), Some(0));
        let (cloud, paused, done) = model::with(|st| {
            (
                st.insert(Item { kind: Kind::Debrid, cloud_only: true, status: Status::Completed, name: "A".into(), ..Default::default() }),
                st.insert(Item { kind: Kind::Http, paused: true, status: Status::Paused, name: "B".into(), ..Default::default() }),
                st.insert(Item { kind: Kind::Http, status: Status::Completed, name: "C".into(), ..Default::default() }),
            )
        });
        assert_eq!(set_tonight(&[cloud, paused, done], true).unwrap(), 2, "only cloud-only and paused ones wait");
        assert!(model::with(|st| st.get(cloud).unwrap().tonight && st.get(paused).unwrap().tonight && !st.get(done).unwrap().tonight));
        // Daytime: nothing starts.
        start_tonight(14);
        assert!(model::with(|st| st.get(cloud).unwrap().tonight));
        set_tonight(&[cloud, paused], false).unwrap();
        assert!(model::with(|st| !st.get(cloud).unwrap().tonight));
        model::with(|st| st.items.retain(|i| ![cloud, paused, done].contains(&i.id)));
    }

    /// Retry on a torrent the debrid service failed adds it again instead of re-asking about
    /// the failed one (which would only fail again).
    #[test]
    fn retry_readds_a_failed_debrid_torrent() {
        let id = model::with(|st| {
            st.insert(Item { kind: Kind::Debrid, name: "Game".into(), source: "magnet:?xt=urn:btih:ab".into(), debrid_id: String::new(), debrid_failed: true, status: Status::Error, error: "failed".into(), note: "Real-Debrid: downloading".into(), ..Default::default() })
        });
        retry(vec![id]);
        let it = model::with(|st| st.get(id).cloned()).unwrap();
        assert!(it.debrid_id.is_empty() && !it.debrid_failed && it.error.is_empty(), "{it:?}");
        assert_eq!(it.status, Status::Metadata);
        model::with(|st| st.items.retain(|i| i.id != id));
    }

    /// A torrent the debrid service blocked can be downloaded as a normal torrent instead,
    /// keeping its category and folder.
    #[tokio::test]
    async fn blocked_debrid_torrent_as_normal_torrent() {
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Some+Game";
        let id = model::with(|st| {
            st.insert(Item { kind: Kind::Debrid, name: "Some Game".into(), source: magnet.into(), info_hash: "0123456789abcdef0123456789abcdef01234567".into(), category: "Games".into(), save_dir: "D:/Games".into(), debrid_keep: true, status: Status::Error, ..Default::default() })
        });
        let nid = as_torrent(id).await.unwrap();
        let it = model::with(|st| st.get(nid).cloned()).unwrap();
        assert_eq!(it.kind, Kind::Torrent);
        assert_eq!(it.info_hash, "0123456789abcdef0123456789abcdef01234567");
        // Category and folder are applied once the torrent's file list arrives.
        let t = rt().targets.get(&nid).cloned().expect("a target");
        assert_eq!((t.category.as_str(), t.folder.as_str()), ("Games", "D:/Games"));
        rt().targets.remove(&nid);
        assert!(model::with(|st| st.get(id).is_none()), "the debrid item is gone");
        model::with(|st| st.items.retain(|i| i.id != nid));
        rt().awaiting.remove(&nid);
        rt().pending.retain(|p| p.id != nid);
    }

    /// The whole Real-Debrid torrent flow against a fake Real-Debrid: add the magnet, wait for
    /// the file list, pick files, follow the download, then turn the result into downloads.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_debrid_torrent_flow() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = std::env::temp_dir().join(format!("haul-rd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("LOCALAPPDATA", &dir);

        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let polls = Arc::new(AtomicU32::new(0));
        let selected = Arc::new(Mutex::new(String::new()));
        let unlocks = Arc::new(AtomicU32::new(0));
        let (p2, s2, u2) = (polls.clone(), selected.clone(), unlocks.clone());
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = l.accept().await.unwrap();
                let (polls, selected, unlocks) = (p2.clone(), s2.clone(), u2.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let line = req.lines().next().unwrap_or("").to_string();
                    let authed = req.to_ascii_lowercase().contains("authorization: bearer key123");
                    let body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                    let (code, json) = if !authed {
                        ("401 Unauthorized", r#"{"error":"bad_token","error_code":8}"#.to_string())
                    } else if line.starts_with("POST /torrents/addMagnet") {
                        ("201 Created", r#"{"id":"T1","uri":"x"}"#.to_string())
                    } else if line.starts_with("POST /torrents/selectFiles/T1") {
                        *selected.lock() = body;
                        ("204 No Content", String::new())
                    } else if line.starts_with("GET /torrents/info/T1") {
                        let n = polls.fetch_add(1, Ordering::SeqCst);
                        let picked = !selected.lock().is_empty();
                        let status = if n == 0 { "magnet_conversion" } else if !picked { "waiting_files_selection" } else if n < 4 { "downloading" } else { "downloaded" };
                        let links = if status == "downloaded" { r#"["https://real-debrid.com/d/AAA","https://real-debrid.com/d/BBB"]"# } else { "[]" };
                        let sel = if picked { 1 } else { 0 };
                        (
                            "200 OK",
                            format!(
                                r#"{{"id":"T1","filename":"My Show","hash":"dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c","bytes":3000,"progress":{},"status":"{status}","speed":2097152,"seeders":9,
                                "files":[{{"id":1,"path":"/My Show/S01/e1.mkv","bytes":2000,"selected":{sel}}},{{"id":2,"path":"/My Show/sample.mkv","bytes":10,"selected":0}},{{"id":3,"path":"/My Show/S01/e2.mkv","bytes":1000,"selected":{sel}}}],
                                "links":{links}}}"#,
                                if status == "downloaded" { 100 } else { 40 }
                            ),
                        )
                    } else if line.starts_with("POST /unrestrict/link") {
                        unlocks.fetch_add(1, Ordering::SeqCst);
                        let which = if body.contains("AAA") { "e1.mkv" } else { "e2.mkv" };
                        ("200 OK", format!(r#"{{"filename":"{which}","filesize":123,"download":"https://download.example/{which}","host":"real-debrid.com"}}"#))
                    } else {
                        ("404 Not Found", r#"{"error":"unknown","error_code":7}"#.to_string())
                    };
                    let out = format!("HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len());
                    let _ = sock.write_all(out.as_bytes()).await;
                });
            }
        });
        let _ = debrid::TEST_BASE.set(format!("http://127.0.0.1:{port}"));
        settings::update(|s| {
            s.debrid_keys.insert("realdebrid".into(), crate::secret::seal("key123"));
            s.debrid_service = "realdebrid".into();
            s.debrid_enabled = true;
            s.show_add_dialog = true;
            s.download_dir = dir.join("dl").to_string_lossy().to_string();
            s.sort_enabled = false;
        });

        // Add through Real-Debrid with the file picker.
        let magnet = "magnet:?xt=urn:btih:dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c&dn=My+Show";
        let r = add_torrent(TorrentAdd { source: magnet.into(), debrid: Some(true), ..Default::default() }).unwrap();
        let id = r.id;
        assert_eq!(model::with(|st| st.get(id).unwrap().kind), Kind::Debrid);
        // The picker appears once Real-Debrid has the file list; pick e1 and e2, skip the sample.
        let mut tries = 0;
        while pending_meta().is_empty() {
            tokio::time::sleep(Duration::from_millis(200)).await;
            tries += 1;
            assert!(tries < 100, "file picker never came");
        }
        let meta = pending_meta()[0].clone();
        assert!(meta.debrid);
        assert_eq!(meta.files.len(), 3);
        let out = dir.join("chosen").to_string_lossy().to_string();
        // Kept in the cloud only: followed until Real-Debrid has it, then nothing comes down.
        confirm_torrent(TorrentConfirm { id, folder: out.clone(), priorities: vec![2, 0, 2], paused: false, sequential: false, cloud_only: Some(true), category: "Video".into() })
            .await
            .unwrap();
        let mut tries = 0;
        while model::with(|st| st.get(id).map(|i| i.status)) != Some(Status::Completed) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            tries += 1;
            assert!(tries < 200, "never ready in the cloud: {:?}", model::with(|st| st.get(id).map(|i| (i.status, i.error.clone(), i.note.clone()))));
        }
        let it = model::with(|st| st.get(id).cloned()).unwrap();
        assert!(it.kind == Kind::Debrid && it.cloud_only && it.debrid_keep && it.done == it.size, "{it:?}");
        assert_eq!(selected.lock().as_str(), "files=1%2C3");
        // Nothing is fetched for a finished cloud-only download. (The tick isn't run here: it
        // would start other tests' downloads in the shared list.)
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(unlocks.load(Ordering::SeqCst), 0, "nothing was fetched");
        assert!(!dir.join("chosen").exists());
        assert_eq!(model::with(|st| st.get(id).map(|i| i.status)), Some(Status::Completed));

        // Download to this PC, into a folder picked then (not the one chosen when it was added).
        let out = dir.join("picked later").to_string_lossy().to_string();
        download_to_pc_in(id, Some(&out)).unwrap();
        // Follow it to the end.
        let mut tries = 0;
        while model::with(|st| st.get(id).map(|i| i.kind)) == Some(Kind::Debrid) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            tries += 1;
            assert!(tries < 200, "never finished: {:?}", model::with(|st| st.get(id).map(|i| (i.status, i.error.clone(), i.note.clone()))));
        }
        assert_eq!(selected.lock().as_str(), "files=1%2C3");
        let items: Vec<Item> = model::with(|st| st.items.iter().filter(|i| i.debrid_link.starts_with("https://real-debrid.com/d/")).cloned().collect());
        assert_eq!(items.len(), 2);
        let first = items.iter().find(|i| i.id == id).expect("the item becomes the first download");
        assert_eq!(first.kind, Kind::Http);
        assert_eq!(first.file_name, "e1.mkv");
        assert_eq!(first.source, "https://download.example/e1.mkv");
        let base = std::path::Path::new(&out).join("My Show");
        assert_eq!(std::path::PathBuf::from(&first.save_dir), base.join("S01"));
        assert_eq!(first.category, "Video");
        let second = items.iter().find(|i| i.id != id).unwrap();
        assert_eq!(second.file_name, "e2.mkv");
        assert_eq!(std::path::PathBuf::from(&second.save_dir), base.join("S01"));

        // A bad key gives a plain-language error.
        assert!(debrid::account_for(debrid::Service::RealDebrid, "wrong").await.unwrap_err().contains("API key"));
    }
}
