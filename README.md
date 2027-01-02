<p align="center">
  <img src="app-icon.svg" width="96" alt="Haul logo" />
</p>

<h1 align="center">Haul</h1>

<p align="center">A clean download manager and torrent client for Windows, in one light app.</p>

<p align="center">
  <img src="docs/preview.gif" width="900" alt="Haul in action: downloads in progress with live speed and parts map, torrent search, RSS auto-download rules and the Real-Debrid library" />
  <br />
  <sub><a href="docs/preview.mp4">Watch the full-quality clip (MP4)</a> · sample data</sub>
</p>

Haul does what IDM, qBittorrent and a video downloader do, in a single small app built with [Tauri](https://tauri.app) and [Svelte](https://svelte.dev): fast multi-connection direct downloads, video and music from 1,800+ sites, and a full torrent client powered by [librqbit](https://github.com/ikatson/rqbit). It lives in the tray, has no accounts, ads or telemetry, needs no admin rights, and runs no background services.

## Features

- **Fast direct downloads.** Paste a link (or copy one: Haul notices it and offers to grab it). Big files are split into parallel connections, and when a connection finishes its part it takes over half of the biggest part left, so every connection stays busy to the end.
  - **Pause and resume**, even after closing Haul or restarting the PC. Progress is saved per part.
  - **Retries** with a growing pause between tries, and a different error for what won't fix itself (a 404, a full disk).
  - **SHA-256 check**: paste the expected hash and Haul verifies the finished file.
  - **Safe resume**: before resuming, Haul checks the file hasn't changed on the server (ETag / Last-Modified); if it has, it starts over cleanly rather than stitching two versions together.
  - **Auto connections** by file size (1 for small files, up to 24 for huge ones), or a fixed number up to 32, per download or for all.
  - **HTTP, HTTPS, FTP and FTPS**, and **HLS / DASH streams** (pieces fetched in parallel, joined into one file).
- **Video and music** from YouTube and the [1,800+ sites yt-dlp supports](https://github.com/yt-dlp/yt-dlp/blob/master/supportedsites.md).
  - Pick the quality, **up to 8K and HDR** as MP4, or **audio only** as MP3, M4A or Opus. The window shows the sizes for each quality when the site says.
  - **Subtitles** (pick languages), **chapters**, **embedded thumbnails**, and **SponsorBlock** to skip or mark sponsor segments.
  - **Playlists and channels**: see the list, pick the videos, queue them all.
  - Haul fetches **yt-dlp and ffmpeg** on first use (not bundled), checks their SHA-256 against the releases, and keeps yt-dlp updated by itself, since sites break older versions often.
- **Security scan** for every download, torrents included, file by file: a result (No threats found, Suspicious, Malicious, Unknown, Partly scanned, Scan failed) and an A–F grade, with every reason. The link is checked when you paste it; when it finishes, each program, script and archive is checked: its real type (disguised programs, double extensions, hidden reversing characters), digital signatures, scripts read for known tricks (turning off Defender, encoded PowerShell, startup entries, password theft), archives opened (ZIP, 7z, RAR, archives inside archives) for bombs, escaping paths, links and passwords, and again after extracting. Microsoft Defender scans it (its health is checked too), and with free keys, MalwareBazaar and VirusTotal look up each program's SHA-256 (never the file; answers cached). Progress shows, scans can be stopped, and reports can be saved.
- **Hold for review**: a suspicious or malicious download is paused before it's extracted, opened or seeded, with the flagged files, their fingerprints and links to look each one up. You choose Continue or Delete. Haul never runs, uploads or deletes anything by itself, and never calls a file "safe".
- **Debrid cloud library**: everything already in your Real-Debrid, AllDebrid, Premiumize or TorBox account, ready to download again with one click (it stays in the account), or delete.
- **Links** (Real-Debrid): the Cloud page also shows every file link Real-Debrid made for you (its My Downloads list), sorted by category, to download one or a whole season at once.
- **Keep in cloud only**: debrid torrents can stay in your account instead of downloading to your PC. Stream them from the Cloud page, or right-click → **Download to this PC** when you want them local. Switch it per torrent, or by default in Settings → Debrid.
- **Autosort**: downloads are sorted into Movies, Shows, Games, Music, Software and more automatically (episode markers, film tags and game repack names are recognized), with category filters in the sidebar and category tabs on the Cloud page. An optional **Move now** in Settings → Sorting moves finished downloads into their category folders.
- **Storage**: your drives, space by category, and one-click clean-up of extracted archives, duplicate copies and entries whose files are gone. **Already have it**: search results and the add window say when something is already on your PC, in your debrid cloud or downloading (or you have another version).
- **Download tonight**: cloud-only and paused downloads can wait for the night (1–6 am). A banner warns in the last week of your debrid premium.
- **Watch while downloading**: Play a video or song from a torrent, direct or debrid download before it finishes. Haul opens VLC, mpv, PotPlayer or MPC (else your browser) on a private link on your PC and fetches the part the player is reading first.
- **Space check**: the add windows show the free space and warn when a download, or extracting it afterwards, won't fit; a download that won't fit is paused with how much room it needs, instead of failing halfway.
- **Live view**: a speed graph with peak and average, and a map of each connection filling its part of the file. Speeds in MB/s or Mbps.
- **Torrent search** (`Ctrl+K`): Internet Archive built in, plus every site in Prowlarr (found, connected and started automatically, with FlareSolverr for Cloudflare-protected sites) every site in Jackett (connected the same way), and any other Torznab feeds, searched at once and sorted by seeders.
- **RSS auto-download** (**Feeds** in the sidebar), like qBittorrent's RSS downloader. Add RSS or Atom feeds from trackers, Prowlarr, Jackett or release sites (Torznab, nyaa and ezRSS extras read: size, seeders, info hash, magnet), each checked on its own schedule (5 minutes to a day). **Download rules** pick what to grab as it comes out:
  - **Must contain / Must not contain** as plain words (whole words, `|` for or, "quotes" for a phrase, `*` and `?` wildcards) or regular expressions; an **episode filter** (`S02`, `S01E05-`, `1x01-12; 2x03`), a size range, and which feeds the rule watches.
  - **Duplicate protection**: each item is looked at once; a title already downloaded isn't taken again from another feed; **One copy of each episode** keeps the first release (a REPACK or PROPER may replace it once, and a season pack covers its episodes); and a torrent already in Haul is never added twice. Items already in a feed when you add it aren't downloaded by themselves.
  - Per rule: a **category** and **folder**, **debrid** (as in Settings, Always or Never) and **add paused**. Everything else goes through the usual queue, sorting and security scan.
  - A live **preview** shows what a rule matches in your feeds as you type, marked Would download, Duplicate or In Haul, with **Download** for the ones already there.
- **Channel watch** (**Channels** in the sidebar): follow YouTube channels and playlists, and their new uploads download on their own through yt-dlp. Paste a channel page (`youtube.com/@name`), one of its videos or a playlist. Per channel: quality (or as in Settings), skip Shorts, a folder of its own, and how often to check (15 minutes to a day). Haul reads YouTube's public feeds (no account or API key), falls back to yt-dlp when a feed doesn't answer, waits for premieres and live streams to end, and can also grab the latest few when you follow.
- **Send from your phone** (**Settings → Phone**): scan a QR code with your iPhone once, then send links (videos, files, magnets) from a page on your phone, or from the Share menu with a Shortcut, and they start downloading on your PC. It works over your own Wi-Fi with no account: off until you turn it on, only devices on your home network with the pairing key get in, and **New code** locks out old phones.
- **Duplicate warnings** when a link is already downloaded or in your list.
- **Download tracking styles**: Glow, Classic, Striped, Aurora, Blocks, Minimal or Neon.
- **Batch downloads**: paste many links, or a pattern like `file[001-100].zip` (also `[a-z]` and steps like `[0-100:5]`).
- **Site grabber**: point it at a page and it lists every file the page links to, with sizes. Filter by type, size or name, then pick what to download.
- **Hugging Face models and datasets**: paste a link or `org/name`, pick the files (one click for just the `.safetensors` or one GGUF), and each downloads over several connections and is checked against its SHA-256. Add a token in Settings for gated or private models.
- **Torrents.** Magnet links and .torrent files (Haul registers as the handler for both, per user).
  - **Pick files** before starting and any time after, with **Skip / Low / Normal / High** priority per file.
  - **Download in order** (sequential), to preview videos while they download.
  - **Seeding limits** by ratio and time, globally or per torrent, and a limit on how many torrents seed at once.
  - **Force recheck** (right-click a torrent): verifies the files on disk against the torrent's piece hashes, keeps the good pieces and downloads missing or damaged ones again. Shows "Checking… %"; a torrent you paused stays paused, an active one carries on.
  - **Verify files** (right-click a finished direct, debrid or video download): tests archives (.rar, .zip, .7z, .tar) against the checksums stored inside them, like WinRAR's Test, checks files with a published SHA-256, and otherwise confirms the file is complete and readable. If it's damaged, **Download again** fetches a fresh copy (debrid downloads with a fresh link).
  - **DHT, PEX, encryption** (Prefer / Require / Off, compatible with qBittorrent, Transmission and uTorrent), **UPnP and NAT-PMP** port mapping, and **IP blocklists** (eMule .dat, PeerGuardian .p2p, plain or .gz, from a link or a file).
  - **Bind torrents to a network adapter** (your VPN). If that adapter goes down, torrents stop until it's back.
- **Import from qBittorrent or IDM** (**Settings → Import**): shows what's there and lets you pick before anything is added. Haul only reads the other app's files and never changes or deletes them.
  - **qBittorrent**: every torrent from its `BT_backup` folder (found by itself, or pick the folder of a portable copy), with its save folder, file picks and priorities, category, trackers, ratio and seeding-time limits, speed limits, download-in-order, upload total and whether it was stopped. Files already on disk are checked against the torrent, not downloaded again, including torrents saved with qBittorrent's "Create subfolder" or "Don't create subfolder" layouts. Unfinished files qBittorrent named `name.!qB` can be renamed so their data is kept (off unless you tick it). A torrent qBittorrent never got the file list for comes over as its magnet link. Close qBittorrent before importing. qBittorrent's newer database storage can't be read; Haul says how to switch qBittorrent back to fastresume files.
  - **Internet Download Manager**: IDM's download list (read from Windows), or an IDM export file (**Tasks → Export → To IDM export file**, `.ef2`) or text file of links. Finished downloads that are still on disk come over as finished; unfinished ones are added paused and start from the beginning, since IDM's partial data is in its own format. The referrer, user agent and cookies in an export file come along; saved sign-in names and passwords don't.
- **Real-Debrid / AllDebrid / Premiumize / TorBox.** Connect your account in **Settings → Debrid** with your API key (stored encrypted for your Windows account).
  - **File hoster links** (1fichier, Rapidgator, Mega and the other hosters Real-Debrid supports) download at premium speed with Haul's multiple connections. Expired links are renewed automatically.
  - **Torrents through Real-Debrid**: Real-Debrid downloads the torrent on its servers, then Haul fetches the files over HTTPS (no seeding, no torrent traffic from your PC). Pick the files, follow Real-Debrid's progress in the list, and the files land in the torrent's folders. Off, Ask each time, or Always.
- **One list for everything**: name, size, progress, speed, time left and status, with **Downloading, Seeding, Completed, Paused and Errors** filters and search. The list only draws what's on screen, so hundreds of torrents stay smooth.
- **Sorting.** Downloads go into folders you choose (Video, Music, Games, Software, Archives, Documents, Images, Other) by rules you can edit: file type, size and site.
- **Built-in extractor** for zip, 7z, rar and tar (multi-part and password-protected too), automatic or with one click: the archive is only read, extracting can be stopped and continued, and it checks the space first. Optionally deletes the archive after.
- **Speed limits**: global and per download, a **limited speed** you can switch on with the turtle button or by **schedule** (e.g. limited during the day, full speed at night), and a **queue** with a maximum number of downloads at once and High / Normal / Low priority.
- **Browser extension** for Chromium browsers (Chrome, Edge, Drift…) and **Firefox** that sends downloads to Haul, with **Download with Haul** in the right-click menu and a **Download video with Haul** button on video pages. Alt+click lets the browser keep one.
- **Mini window**: a small always-on-top window with active downloads, total speed and Pause all, from the tray or `Ctrl+Alt+H`.
- **Notifications** when a download finishes, with **Open** and **Show in folder**.
- **Built-in updates.** Haul checks GitHub Releases on launch and every few hours (**Stable** or **Beta** channel), downloads in the background, verifies the SHA-256, and restarts into the new version when nothing is downloading (or when you say so). Downloads pick up where they left off, and if the new version doesn't start properly Haul rolls back by itself.
- **The suite's 14 themes** (Dark with Mica by default, Light, Windows, Midnight, Glass, Frost, Twilight, Forest, Sunset, Ocean, Rose, Graphite, Paper, Mist), the suite's accent colors, and **custom theme files** in the Hangar format, all switchable live.
- **Keyboard first.**

  | Keys | Does |
  |---|---|
  | `Ctrl+N` | New download |
  | `Ctrl+O` | Open a .torrent file |
  | `Ctrl+V` | Paste a link or magnet to download it |
  | `Space` | Pause / resume |
  | `Del` | Remove (with an option to delete the files) |
  | `Enter` / `Shift+Enter` | Open / show in folder |
  | `↑ ↓` (`Shift` to extend), `Ctrl+A` | Select |
  | `Alt+↑ / Alt+↓` (`Ctrl` for top / bottom) | Move in the queue |
  | `Ctrl+F` | Search |
  | `F2` | Details panel |
  | `Ctrl+,` | Settings |
  | `Ctrl+Alt+H` | Mini window, from anywhere (changeable) |

## Install

Grab the latest installer from [Releases](../../releases) (the `Haul_x.y.z_x64-setup.exe`), or install it from [Hangar](https://github.com/larosa023/Hangar). It installs for your user only, with no admin prompt.

**Portable:** download `Haul.exe` from the release, put it in a folder, and create an empty file named `portable` next to it. Settings and downloads data then stay in a `data` folder beside the exe.

### Browser extension

**Chrome, Edge, Drift:**

1. In Haul, open **Settings → Browser** and click **Open extension folder** (or unzip `Haul-extension.zip` from the release).
2. Open `chrome://extensions` (Edge: `edge://extensions`), turn on **Developer mode**, click **Load unpacked** and choose that folder.

**Firefox:**

1. In **Settings → Browser** click **Open Firefox extension folder** (or unzip `Haul-extension-firefox.zip`).
2. Open `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on…** and pick `manifest.json` in that folder. Click the Haul icon once to let it see downloads.
3. Firefox forgets temporary add-ons on restart; for a permanent install use Firefox Developer Edition or ESR with `xpinstall.signatures.required` off and install the zip.


When Haul isn't running, the browser downloads as usual.

### Themes

Haul reads theme files from `%LOCALAPPDATA%\Haul\themes\` and from Hangar's `%LOCALAPPDATA%\Hangar\themes\`, in the [shared format](https://github.com/larosa023/Hangar/blob/main/docs/THEMES.md). **Settings → Appearance → Save as file** starts one from the current theme.

## Where things are

Everything is in `%LOCALAPPDATA%\Haul\` (or `.\data\` in portable mode): `settings.json`, `items.json` (the list), `session\` (torrent state and fast-resume), `torrents\` (a copy of every .torrent), `themes\`, `updates\`, `tools\` (yt-dlp and ffmpeg, once used) and `haul.log`.

## Develop

Requirements: Node 20+, Rust (stable), and the WebView2 runtime (preinstalled on Windows 10/11).

```bash
npm install
npm run tauri dev     # run the app with hot reload
npm run tauri build   # produce the installer in src-tauri/target/release/bundle
npm run check         # type-check the UI
npm test              # UI unit tests
cd src-tauri && cargo test --lib   # backend tests (includes a real multi-connection download)
HAUL_TEST_NET=1 cargo test --lib real_   # real network: yt-dlp + ffmpeg install, an HLS stream, FTP/FTPS
```

### Project layout

```
src/
  lib/themecore.js   the suite's 14 themes, accents and the Hangar theme format
  lib/state.svelte.ts list, selection and events from the backend
  lib/components/    sidebar, list, details, add / video / grab / Hugging Face / torrent dialogs, banners
  Mini.svelte        the mini window
  routes/Settings.svelte
  routes/Feeds.svelte  RSS feeds and download rules
  routes/Channels.svelte  YouTube channels whose new uploads download on their own
src-tauri/src/
  engine.rs          the queue, limits, schedule, seeding rules and finished-download steps
  http.rs ftp.rs     multi-connection, resumable HTTP and FTP downloads (with changed-file checks)
  media.rs tools.rs  video and music through yt-dlp + ffmpeg, which Haul installs and updates
  grab.rs hf.rs      the site grabber, and Hugging Face models
  rss.rs             RSS feeds and auto-download rules (kept in rss.json)
  channels.rs        channel watch: YouTube channels and playlists (kept in youtube.json)
  phone.rs phone.html  send from your phone: the pairing page served on your home network
  debrid.rs secret.rs  Real-Debrid, and the encrypted API key
  torrent.rs         the librqbit session (DHT, PEX, encryption, UPnP, NAT-PMP, blocklists, adapter)
  sorter.rs extract/    sorting rules, and zip / 7z / rar / tar extraction
  bridge.rs          the local endpoint the browser extension talks to
  clipboard.rs notify.rs tray.rs assoc.rs  Windows integration
  updater.rs guard.rs  updates with checksum checks and automatic rollback
src-tauri/vendor/    librqbit with Haul's patches (see vendor/README.md)
extension/           the browser extension (manifest.json for Chromium, manifest.firefox.json for Firefox)
```

Releases: every push builds and tests Haul on Windows. A push to `main` whose version (in `src-tauri/tauri.conf.json`) doesn't have a release yet publishes one, with the installer, a portable `Haul.exe`, the extension and `SHA256SUMS.txt`. A version with a `-` (like `0.2.0-beta.1`) is published as a pre-release for the Beta channel. Bump the version (also in `package.json` and `src-tauri/Cargo.toml`) to release; installed copies then update themselves.

