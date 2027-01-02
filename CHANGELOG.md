# Changelog

## 0.18.0

**Send links from your phone, and new YouTube uploads that download on their own.**

- **Send from your phone** (Settings › Phone). Turn on **Let my phone send links**, scan the code with your iPhone's Camera, and a Haul page opens on the phone. Paste a link (a video, a file or a magnet), tap **Send to Haul**, and it starts downloading on your PC with your usual settings: videos through the video downloader, magnets as torrents, anything else as a file. The page shows what you sent and how far along it is.
  - **Add to Home Screen** in Safari gives Haul an icon on your phone.
  - **From the Share menu**: a short Shortcut (steps on the phone page and in Settings) puts **Send to Haul** in the Share menu of Safari, YouTube and other apps.
  - Works over your own Wi-Fi, with no account or outside service. It's off until you turn it on; only devices on your home network that have the code's pairing key get in; anything from the internet is refused; a device that keeps trying wrong keys is shut out for a while; and **New code** stops old phones. The first time, Windows may ask whether Haul can use your network: allow **Private networks**.
- **Channel watch** (new **Channels** page in the sidebar). Follow a YouTube channel or playlist by pasting its link (the channel page, one of its videos, or a playlist), and Haul downloads its new uploads by itself.
  - Per channel: **quality** (as in Settings, best, 4K down to 480p, or audio only), **skip Shorts** (on by default), **a folder for each channel** inside your Video folder, and how often to check (every hour by default).
  - When you follow, pick **Only new uploads** or also **the latest 1, 3 or 5**. Each video can also be downloaded by hand from the list, Shorts and older ones included.
  - Premieres and live streams wait until they've ended, then download. Members-only and private videos are skipped, and a failed one is tried again on the next checks.
  - Uses YouTube's public feeds, the same machinery as Feeds, so no account or API key is needed; if a feed doesn't answer, Haul asks yt-dlp for the channel's newest videos instead.
  - **Auto-download** at the top turns it off for every channel at once (they're still checked).

## 0.17.1

**Lighter and smoother, especially with a long list.** Nothing looks different; measured with 5,000 downloads in the list and 100 torrents seeding:

- **Much less work when nothing is downloading**: about 70% less CPU, and Haul no longer rewrites its download list to disk every 3 seconds when nothing has changed (it was 10 rewrites of a 12 MB file every 30 seconds; now 1, for seeding time and upload totals, and none at all when nothing is seeding).
- **No more hiccups every few seconds**: the check Haul does every 5 seconds took 100 to 150 ms with a long list and now takes about 25 to 50 ms, so the window and running downloads aren't held up.
- **Opens faster with a long list**: the window gets the whole list about 5 times faster (about 40 ms instead of 195 ms for 5,000 downloads).
- Saving the list holds up the rest of Haul for about 8 ms instead of 34 ms, and happens off the update loop.
- Download speeds and memory use are unchanged.

## 0.17.0

Motion from the animation hub, used where it means something and kept small:

- **Spring dialog**: windows like Add download and Download to this PC open with a small spring.
- **Drop into tray**: the Downloading icon in the sidebar drops in when a new download starts.
- **Download button**: on the Cloud page, Download turns into an **In Haul** chip that fills with your accent and draws a check; on Search, Get becomes an animated **Added** chip.
- **Liquid fill**: the Storage page's drive and category bars fill up as it opens.
- **File hop**: files hop between folders while a download is extracting, and while Move now moves files.
- All of it is CSS (no extra work for the app), follows your theme's accent, and is turned off when Windows' "Animation effects" setting is off.

## 0.16.0

- **Faster with big lists.** Each second Haul compared every download in the list to see what to send to the window; finished, paused and failed ones are now compared every 5 seconds instead (anything that changes them still shows at once). With thousands of downloads that's about a fifth of the work, and the engine holds its locks for much less time, so active downloads stay smooth.
- **Download tonight.** Right-click downloads kept in your debrid cloud, or paused ones, → **Download tonight**, or press **Tonight** in the Download to this PC window: they start between 1 and 6 am while you sleep, and the list shows what's waiting. **Don't wait for tonight** undoes it.
- **Premium reminder.** In the last week of your debrid premium (and once it has run out), Haul shows a banner and a notification once a day, so debrid downloads don't stop by surprise.
- Code clean-up (lints).

## 0.15.0

- **Storage** (new in the sidebar): where your space goes and what's safe to clean.
  - Every drive Haul saves to, with how much Haul's downloads take, everything else, and what's free. A drive that's almost full is flagged.
  - Space by category (click one to see those downloads) and your biggest downloads.
  - **Extracted archives**: games and other archives that are already extracted still take their full size; delete just the archive files (all parts of a multi-part set) and keep what came out. Only offered when what came out is still there, and torrents keep theirs so they can seed.
  - **Duplicates**: the same download saved twice in different places; the first copy is kept.
  - **Gone from disk**: finished downloads whose files were moved or deleted outside Haul, to tidy the list.
  - Nothing is deleted without a second click.
- **"Already have it" warnings.**
  - Search results show **On this PC**, **In your Real-Debrid cloud** or **Downloading** when you already have that exact torrent, and **Another version…** when you have a different upload of the same title (another repack or quality).
  - Adding a torrent shows the same at the top of the add window, with **Show it**.
  - Matched by info hash first, then by name; your debrid cloud is included even for things you never added through Haul.

## 0.14.1

- **Pick the folder when you Download to this PC.** Download to this PC (right-click, the details panel, or the Cloud page) now asks where to save it first, with Browse and the free space on that drive. It starts at the folder chosen when it was added. Select several cloud-only downloads to bring them all down at once: they go to their own folders unless you pick one for all of them.

## 0.14.0

- **Links on the Cloud page** (Real-Debrid). Next to **Torrents**, a new **Links** view shows every file link Real-Debrid made for you, the same list as its **My Downloads** page: hoster files and each file it unlocked from a torrent, even when that torrent is gone from your account.
  - Sorted into Movies, Shows, Games and so on, with the same category tabs and filter.
  - **Download** one, or **Download all** of what's shown (a whole season at once). They come down at full speed with multiple connections, into their category's folder, and a fresh link is fetched automatically if one has expired.
  - Remove a link from the list with the bin button (two clicks).

## 0.13.4

- **Tidier details for debrid downloads.** The separate Real-Debrid card is gone: its progress is now one compact row in the details (a slim bar, where it stands, and **Download to this PC** for cloud-only ones), and "In your Real-Debrid cloud" is said once instead of four times.

## 0.13.3

- **Download as a normal torrent.** When Real-Debrid (or another service) fails, blocks or removes a torrent, right-click it → **Download as a normal torrent**: Haul's own torrent engine downloads it instead, into the same category and folder.
- **Plain explanations when Real-Debrid won't take a torrent.** Since May 2026 Real-Debrid's copyright filter blocks or quietly removes many games and films; Haul now says so (blocked, failed, or no longer in your account) instead of a vague error, and points to Retry, a different upload, or downloading it as a normal torrent.
- A torrent that disappeared from your Real-Debrid account can be retried too: Retry adds it again.

## 0.13.2

- **Retry works on debrid torrents the service failed.** When Real-Debrid (or another service) marks a torrent as failed, Retry now adds it to the service again (and removes the failed copy from your account) instead of asking about the failed one, which only failed again. Your file choices and cloud-only setting are kept.
- Clearer messages when the service fails a torrent, and a failed one no longer still says "downloading" next to the error.

## 0.13.1

- **Cloud page: Download to this PC.** A torrent kept in the cloud only showed "In Haul" on the Cloud page with no way to download it from there; it now has a **Download to this PC** button.
- **Debrid torrents get their own card in the details panel** instead of an empty speed graph: the service's progress, its status (with seeders), and what happens next. A torrent that stays at 0% usually has no seeders on the service's side.
- The speed card in the details panel is a tidier fixed width, so it fits better beside the details.

## 0.13.0

- **Autosort into Movies, Shows and Games.** Every new download is sorted automatically:
  - Videos with episode or season markers (S01E02, 1x02, "Season 2", a season pack) go to **Shows**; films (a year plus a quality tag like 1080p or BluRay, or one big video) go to **Movies**. Short clips and yt-dlp videos stay in **Video**.
  - Game repacks are spotted by name and contents (FitGirl, DODI, ElAmigos, GOG, InsaneRamZes, Online-Fix…, FitGirl's fg-01.bin parts, "Verify BIN files"), so a game in a .rar or an installer goes to **Games** instead of Archives or Software.
  - Your own sorting rules still win: autosort only refines the built-in broad categories.
  - With **Sort downloads into folders** on, they save into the new Movies and Shows folders (Settings → Sorting).
- **Category filters in the sidebar**, with counts, for the categories in your list.
- **Category tabs on the Cloud page**: your Real-Debrid (or other debrid) library is grouped into Movies, Shows, Games and so on from the names.
- **What's already in your list is sorted once** into the new categories. Only the labels change; files stay where they are.
- **Change a download's category** from the details panel.
- **Move finished downloads into their category folders** (Settings → Sorting → Move now), optional and never automatic. Direct, debrid and video downloads move with their subfolders; torrents stay put so they keep seeding, and downloads saved to a folder of your own aren't touched. A move to another drive copies first and removes the original only once the copy is complete.

## 0.12.0

- **Keep in cloud only** for debrid torrents (Real-Debrid, AllDebrid, Premiumize, TorBox). Switch on **Keep in cloud only** when you add a torrent, or make it the default in **Settings → Debrid**. The service downloads it into your account and Haul follows it until it's ready, but nothing comes down to this PC. The list shows it as **In cloud**.
  - Stream it from the **Cloud** page, or right-click it → **Download to this PC** whenever you want it: it comes down at full speed into the folder you picked when you added it.
  - Removing it from Haul leaves it in your account. Downloading something from the Cloud page that's already in the list as cloud-only brings that one down instead of adding it twice.

## 0.11.1

- **Haul on Isle.** When Isle (the Dynamic Island for Windows) is running, what Haul is downloading shows on the island live: progress, speed and time left, with **Pause** and **Resume** (one download, or all of them at once). Finished downloads pop up there with **Open** and **Show in folder**, and Haul's other alerts (held for review, not enough space) show there too, instead of Windows notifications. Turn it off in **Settings → General → Show downloads on Isle**. Nothing leaves your PC: Haul only talks to Isle on 127.0.0.1.

## 0.11.0

- **RSS auto-download**: a new **Feeds** page follows RSS and Atom feeds (trackers, Prowlarr, Jackett, nyaa, release sites) and downloads new torrents that match your rules, like qBittorrent's RSS downloader.
  - Each feed is checked on its own schedule (5 minutes to a day; 30 minutes by default), and a feed that stops working shows why.
  - **Rules**: Must contain / Must not contain (whole words, `|` for or, "quotes", `*` and `?` wildcards, or regular expressions), an episode filter (`S02`, `S01E05-`, `1x01-12; 2x03`), a size range, and which feeds to watch. Each rule can set the category, folder, debrid (as in Settings, Always or Never) and add paused.
  - **Duplicate protection**: each item is only looked at once, the same title from another feed isn't downloaded again, **One copy of each episode** keeps the first release (a REPACK or PROPER may replace it once; a season pack covers its episodes), and a torrent already in Haul is never added twice. At most 15 items download from one check, so a rule that's too loose can't flood the queue.
  - Items already in a feed when you add it aren't downloaded by themselves. The rule's live **preview** shows what it matches (Would download, Duplicate, In Haul) with **Download** for those.
  - Downloads go through the usual queue, sorting and security scan, with a notification when a rule adds one. A failed download is tried again on the next two checks. Turn **Auto-download** off to keep checking feeds without downloading.
- **Import from qBittorrent or IDM** in **Settings → Import**. Haul reads the other app's list, shows it with sizes, progress and folders, and adds only what you pick. It never changes or deletes the other app's files.
  - qBittorrent: torrents come over with their save folders, file picks and priorities, categories (matched to Haul's folders), trackers, ratio and seeding-time limits, speed limits, download-in-order and stopped state. Data already on disk is checked rather than downloaded again, whichever folder layout qBittorrent used. Works with a portable qBittorrent too. Optionally renames qBittorrent's unfinished `.!qB` files so their data is kept.
  - IDM: the download list from Windows, or an IDM export (`.ef2`) or text file. Finished downloads still on disk come over as finished; unfinished ones are added paused and start over.
- **Built-in extractor, rebuilt.** Haul extracts ZIP, 7z, RAR (RAR4 and RAR5) and tar (.gz, .bz2, .xz) itself, with no other program needed:
  - Multi-part sets (.part1.rar, .r00, .7z.001, .zip.001): Haul waits until every part is in, then extracts once. A missing part is named.
  - Password-protected archives (ZIP, 7z, RAR, names hidden too): Haul asks for the password and says plainly when it's wrong. It isn't saved.
  - The archive is only ever read, never changed. Files come out into a hidden folder next to it and are moved into place only once everything is intact, so a damaged archive leaves nothing half-done behind.
  - **Stop** and **Continue**: extracting can be stopped from the details panel or right-click menu, and continues where it left off, even after Haul or Windows restarts.
  - Checks the space first and stops cleanly with how much room it needs, instead of filling the drive.
  - Fast: large ZIP and 7z archives are extracted on several cores at once.
  - Safe names: files that would land outside the folder, links and Windows-reserved names (CON, NUL…) are skipped or renamed, and the result says how many were left out.
  - **Extract** button for any finished archive, not only with auto-extract on; progress shows as **Extracting… %** in the list.
  - What comes out still gets the security scan, and "Mark downloads as from the internet" still applies.

## 0.10.0

- **Verify files** for finished downloads that aren't torrents: direct downloads, debrid downloads (Real-Debrid, AllDebrid, Premiumize, TorBox) and video/music. Right-click → **Verify files**, or **Verify** in the details panel. Torrents keep **Force recheck**.
  - Archives (.rar, .zip, .7z, .tar.gz, .tar.bz2, .tar.xz): every file inside is read through and checked against the checksums the archive stores, like WinRAR's or 7-Zip's **Test**. Nothing is extracted. The result names the damaged files where the archive allows. (A plain .tar stores no checksums, so it's checked as complete and readable.)
  - Files with a published checksum (SHA-256, Hugging Face): the file is hashed and compared.
  - Anything else: Haul checks the file is the right size and can be read to the end, and says plainly that there's no checksum to check its contents against.
  - Shows **Verifying… %** in the list with **Stop verifying**; the result stays in the details panel with when it was checked. Password-protected and split RAR archives say they can't be checked here and why.
- **Download again** on a damaged direct or debrid download (two clicks, since it deletes the file): downloads it from scratch, and debrid downloads get a fresh link from the service.

## 0.9.1

- Adding a torrent: **Cancel** (and Escape) in the "where to save it" window works again. The window closed and then reopened for the same torrent straight away, because Haul looked for the next torrent waiting for its files before this one had been discarded.

## 0.9.0

- **Force recheck** for torrents (right-click menu, also for several torrents at once): Haul's torrent engine re-hashes the files on disk against the torrent's piece hashes, ignoring its saved record of what it had, so it finds files that were changed, damaged or deleted outside Haul. Good pieces are kept; missing or damaged ones are downloaded again. While it runs the torrent shows **Checking… %** and the action is greyed out. A torrent you paused stays paused afterwards; an active one carries on and fetches what's missing. Pausing during the check lets the check finish, then pauses. If it can't run (for example the saved .torrent file is gone), the torrent shows "Recheck failed:" with the reason, and you can run it again.
- A finished torrent that a recheck finds incomplete is no longer marked finished: it downloads the missing pieces and is checked and announced again when done.
- Torrents start even on a PC with IPv6 turned off completely (the engine falls back to IPv4 instead of failing).

## 0.8.0

**Polish: faster, lighter, safer**

- Faster startup: Settings, Search and Cloud load on first use (and quietly in the background once Haul is idle), so the window opens with less to read (the main bundle is 43% smaller). Switching pages never flashes blank.
- Security updates for the libraries Haul uses: ZIP (several fixes for crafted archives), 7z (an archive could write outside its folder), JSON (deeply nested input) and others.
- Space check fixes: a torrent with only some files ticked is checked against those files, not the whole torrent; and a direct download whose size is only known once it starts is checked then too, so it can't fill the drive.
- Removing a download while Haul is still contacting its server no longer crashes that download's worker.
- Code cleanup throughout (every lint warning fixed); time-left for torrents computed safely.

## 0.7.1

- **Removed the HatchZip extractor** from 0.6.0 for now (it didn't work reliably). Haul extracts archives the way it did before 0.6.0, with the "Extract finished archives" and "Delete the archive after extracting" settings. The Extract button, pause/resume, in-place extraction, the password prompt and "Extract with Haul" in the right-click menu are gone with it; Haul removes that right-click entry if you had turned it on.
- Debrid downloads that fail with "The server refused access (the link may have expired)": **Retry** now gets a fresh link from the debrid service (it reused the expired one, so it kept failing), and a download resumed later can get a fresh link again automatically.

## 0.7.0

- **Cloud library**: a new **Cloud** page lists everything already in your debrid account (Real-Debrid, AllDebrid, Premiumize or TorBox) with size, status and when it was added. **Download** brings any of it down at full speed without searching again; it stays in the account when you remove it from Haul. Delete things from the account there too (asks first).
- **Watch while downloading**: **Play** (in the details panel and the right-click menu) opens a video or song before it finishes. Haul hands VLC, mpv, PotPlayer or MPC-HC/BE (or your browser if none is installed) a private link on your PC; when the player reads a part that isn't there yet, Haul fetches that part first: torrents through prioritized pieces, direct and debrid downloads through extra connections where the player is reading (the end of the file too, which players read first). Paused or queued downloads start when you press Play. Finished downloads just open.
- **Space check**: the New download and torrent file windows show the free space on the target drive and warn when the download won't fit, or when there won't be room to extract it afterwards (or that Haul will extract it in place). A download that won't fit isn't started: it's paused with how much more room it needs, and you get a notification, instead of failing partway with a full drive. 1 GB is always left free.

## 0.6.0

**Built-in extractor, with HatchZip's engine**

- Haul now extracts archives itself with [HatchZip](https://github.com/xevrion/hatchzip)'s engine: ZIP (ZIP64 too), 7z, RAR (all versions, multi-part), tar and .tar.gz, split archives (.001), and password-protected archives. No WinRAR or 7-Zip needed.
- **Extract in place when space is short**: if there isn't room for the archive and its files at once, Haul frees the archive as the files come out, so a 200 GB archive needs about 200 GB free instead of 400. Before starting, it checks the extraction will fit and always leaves 2 GB free. Torrents you're seeding always keep their archive.
- Progress in the list and the details panel (with how much is done), **Pause**, and **Continue** from where it stopped, even after a crash or power cut. Files are checked against their CRC as they come out, and paths that would escape the folder are refused.
- An **Extract** button (and right-click menu item) for any finished download, whether or not auto-extract is on.
- Password-protected archives ask for the password in Haul (it isn't saved); nothing is touched until the password is confirmed.
- Files that come out are marked as from the internet and scanned like a download, and held for review if something's flagged.
- Optional **"Extract with Haul"** in Windows' right-click menu for .zip, .7z, .rar, .tar, .tgz and .001 files anywhere on your PC: the archive shows in your list, is checked for safety first, then extracted. Settings → Sorting → Archives.

## 0.5.1

- Torrent search: with debrid torrents set to **Always**, the **Get** button now goes through your debrid service (it downloaded the torrent directly; only the small cloud button used debrid). With **Ask each time** you still get both buttons.

## 0.5.0

**Deeper security scans, and hold for review**

- Every file in a download is checked, torrents included (not just the folder), programs and scripts first: real file type from its contents, disguised and double-extension names, hidden reversing characters, and digital signatures (checked in one go for many programs).
- Scripts and shortcuts are read for known tricks: turning off Defender or adding exclusions, encoded or hidden PowerShell, download-and-run, startup entries and scheduled tasks, reading saved browser passwords or wallets, code injection, deleting backups, and heavy obfuscation. Programs get context notes (packed, carries an installer, asks for admin) that don't lower the grade.
- Archives: ZIP, 7z and RAR are opened, archives inside ZIPs too (3 levels), checking for archive bombs, paths that escape the folder, links, disguised programs and password protection (marked as partly scanned). What Haul extracts is scanned again and keeps the "from the internet" mark.
- MalwareBazaar (free key) and VirusTotal look up each program's SHA-256, paced for VirusTotal's free plan, with answers cached. Files are never uploaded.
- Microsoft Defender's state is checked (turned off, real-time protection off, old definitions) and shown in Settings → Safety and in reports.
- New results alongside the A–F grade: No threats found, Suspicious, Malicious, Unknown (programs nothing could vouch for), Partly scanned and Scan failed. An unknown or unsigned program is never treated as safe.
- **Hold for review**: a suspicious or malicious download pauses before extracting, opening or seeding, and Haul shows the flagged files with reasons, SHA-256 fingerprints, VirusTotal and web search links. Choose Continue or Delete (deleting asks twice). A red **Review** tag marks it in the list.
- Reports in the details panel: scanners and what each found, files checked out of all, every checked file (click one for its fingerprint, signature and findings), scan time, progress while scanning, **Stop scan**, **Scan again** and **Save report**.
- Settings → Safety: Thorough scan, Hold flagged downloads for review, files checked at once, the MalwareBazaar key and Defender's state.

## 0.4.8

- Jackett is built in too, the same way as Prowlarr: Haul finds it, reads its key, starts it hidden when you search and searches every site you've added in it (its "all" feed). Settings → Torrent search shows how many sites it has, with an **Add sites…** button.
- If Jackett has no FlareSolverr address set (and no admin password), Haul fills in FlareSolverr's address for it.

## 0.4.7

- Settings → Torrent search: **Add sites…** opens Prowlarr's page again (the click did nothing because Haul only opened https links). It starts Prowlarr first if it isn't running.

## 0.4.6

- Prowlarr is built in. Haul finds Prowlarr on your PC, reads its address and API key by itself, starts it hidden when you search (no window or browser tab to keep open) and searches every site you've added to it in one go. No Torznab links or keys to copy any more; links added by hand to the same Prowlarr are skipped so nothing is searched twice.
- Sites Prowlarr has paused after errors are re-tested before each search, so they come back on their own.
- Haul also finds FlareSolverr one folder deeper in Downloads, Desktop and Documents.

## 0.4.5

- Torrent search: while a search runs, the previous results fade out and Haul says what it's searching for (and why when it's slow), so old results can't be mistaken for new ones. The result count says which search it's for.
- When Prowlarr has benched an indexer after failures (for example while FlareSolverr was still starting), Haul asks Prowlarr to re-test its indexers and searches again by itself. If it's still benched, the message says so in plain words.

## 0.4.4

- The details panel hides when nothing is selected and nothing is downloading or uploading, so the list gets the whole window. It comes back when something starts or when you select a download.
- Blocks style: a near-zero speed no longer draws a stray bar in the corner of the graph.

## 0.4.3

- The details panel follows your download tracking style too: the speed graph is a soft glow, a plain line, moving stripes, an aurora, retro bars, a hairline or neon, and the live card changes to match. The style tiles in Settings → Appearance preview the graph as well.
- With nothing selected, the details panel shows a live overview instead of an empty space: total speed with a graph, peak, what's downloading, queued and seeding, what finished today, and the active downloads (click one to open it).

## 0.4.2

- Torrent search: PC and console games are labelled **Games** (they showed as Software).
- FlareSolverr starts by itself: before a search Haul checks it's running and, if not, starts it hidden (no window). Haul finds it in your Startup folder or the usual unzip places, or you can point to it in Settings → Torrent search.

## 0.4.1

- Torrent search: when a site says it's getting too many searches (429), Haul waits and tries again by itself, and otherwise explains it in plain words.

## 0.4.0

- **Torrent search** (sidebar → Search, or `Ctrl+K`). Searches Internet Archive (built in) and any Torznab indexers you add from Prowlarr or Jackett, all at once. Results are merged, de-duplicated and sorted by seeders, with size, age and a seed-health dot; filter by category or text, and download straight away (or through your debrid service). Add sources in Settings → Torrent search.
- **More debrid services:** AllDebrid, Premiumize and TorBox, alongside Real-Debrid. Each keeps its own key; pick the one Haul uses in Settings → Debrid. File hoster links and torrents work with all four (choosing files before the download starts is Real-Debrid only).
- **Duplicate warning:** the New download and video windows tell you when you already downloaded a link (with Open / Show it), batches can skip links already in your list, and a link from the browser or clipboard that you already have opens the New download window so you see the warning.
- **Download tracking styles:** Glow, Classic, Striped, Aurora, Blocks, Minimal or Neon, with live previews in Settings → Appearance. They apply to the list, the connection map and the mini window.

## 0.3.2

- Safety score: the "digitally signed by…" check for programs now works on every PC (it could fail when PowerShell 7 is installed). Programs signed by a verified publisher score higher.

## 0.3.1

- **Safety score.** Every download gets a grade from A (looks safe) to F (likely dangerous), with the reasons listed under it.
  - When you paste a link: is it encrypted, is the site a bare IP, a look-alike name, a short link or a scam-prone domain, is it a program, and is the name disguised (like `invoice.pdf.exe` or hidden reversed text)?
  - When it finishes: does the content match its name (a program posing as a video gets an F), is a program digitally signed and by whom, what's inside archives (programs, disguised names, passwords), and a Windows Defender scan. Dangerous files aren't auto-extracted, and you get a warning.
  - Optional VirusTotal check with your own free key (only the file's SHA-256 is sent).
  - Downloads are now marked as from the internet, like browsers do, so SmartScreen and Office Protected View work on them.
  - Settings → Safety turns each part on or off.
- **Live download view.** A live speed graph with peak and average, and a map of every connection filling its part of the file. Running progress bars glow and shimmer, there's a speed graph behind the totals in the sidebar and in the mini window.
- **Speeds in Mbps** (Settings → Appearance), the unit internet plans use. 111 MB/s is about 930 Mbps.

## 0.3.0

- **Video and music downloads** from YouTube and the 1,800+ other sites yt-dlp supports. Paste a link (or use the browser button) and pick the quality, up to 8K and HDR as MP4, or audio only as MP3, M4A or Opus. Options for subtitles, chapters, embedded thumbnails and SponsorBlock (skip or mark sponsor segments). Playlists and channels list their videos so you can pick which to queue. Videos go to your Video folder and audio to Music, by the sorting rules.
  - Haul downloads yt-dlp and ffmpeg the first time you need them (they aren't bundled), checks their SHA-256, and keeps yt-dlp up to date by itself, right away when a site stops working. Settings → Video & music shows their versions, with Update now and Remove.
- **HLS (.m3u8) and DASH (.mpd) streams**: the pieces download in parallel and are joined into one file.
- **FTP and FTPS** links (ftp://, ftps://, ftpes://), with multiple connections and resume.
- **Smarter resume**: before resuming, Haul checks the file hasn't changed on the server (ETag / Last-Modified). If it has, the download starts over cleanly instead of making a corrupted file.
- **Connections per download** can go up to 32, and the new default is **Auto**: 1 connection for small files, up to 24 for huge ones.
- **Batch downloads**: paste a list of links, or a pattern like `file[001-100].zip`, `part[a-f].rar` or `img[0-40:2].jpg`.
- **Site grabber**: give it a page and it lists every file the page links to, with sizes, filterable by type, size and name. Pick what to queue.
- **Hugging Face**: paste a model or dataset link (or `org/name`), pick the files (or "only .safetensors" / one GGUF), and they download over multiple connections, each checked against its SHA-256 (or git hash) when done. An optional token for gated and private models.
- **Firefox**: the browser extension now works in Firefox too, with the same features.
- **"Download video with Haul"** in the extension: a small button on video pages, a page right-click item, and a button in the popup.
- **Mini window**: a small always-on-top window with active downloads, total speed and Pause all. Toggle it from the tray or with `Ctrl+Alt+H` (change it in Settings → General).

## 0.2.0

- Real-Debrid support. Connect your account in Settings → Debrid with your API key (stored encrypted for your Windows account).
  - Links from file hosters Real-Debrid supports download at premium speed, with Haul's multiple connections. Expired links are renewed automatically.
  - Torrents can be downloaded by Real-Debrid instead of your PC: pick the files, watch Real-Debrid's progress in the list, then Haul fetches the files at full speed, keeping the torrent's folders. Choose Off, Ask each time (a switch in the New download window) or Always.
- Magnet links and .torrent files you open from your browser or Explorer show the New download window when Real-Debrid is set to Ask each time.

## 0.1.0

First release of Haul: direct downloads and torrents in one light app.

- Direct downloads split into parallel connections, resume after pauses and restarts, retry on failure, and can verify a SHA-256.
- Torrents (magnet links and .torrent files) with file picking, file priorities, sequential download, seeding ratio/time limits, DHT, PEX, encryption, UPnP and NAT-PMP, IP blocklists and binding to a network adapter (with a kill switch).
- One list for everything, with filters and search.
- Finished files sorted into folders by your rules; optional auto-extract of zip, 7z and rar.
- Global and per-download speed limits, a speed schedule and a queue.
- Browser extension for Chrome, Edge, Drift and other Chromium browsers.
- Notifications with Open and Show in folder.
- 14 suite themes, accent colors and custom theme files.
- Built-in updates with Stable and Beta channels, checksum checks and automatic rollback.
