import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export type Kind = 'http' | 'torrent' | 'debrid' | 'media';
export type Status = 'queued' | 'metadata' | 'checking' | 'downloading' | 'seeding' | 'paused' | 'completed' | 'error';

export interface Item {
  id: number;
  kind: Kind;
  name: string;
  source: string;
  saveDir: string;
  fileName: string;
  category: string;
  size: number;
  done: number;
  uploaded: number;
  added: number;
  finishedAt: number;
  priority: number;
  limitDown: number;
  limitUp: number;
  paused: boolean;
  status: Status;
  error: string;
  sha256: string;
  hashState: string;
  resumable: boolean;
  connections: number;
  segments: number;
  infoHash: string;
  sequential: boolean;
  ratioLimit: number;
  seedTimeLimit: number;
  seedingSecs: number;
  speedDown: number;
  speedUp: number;
  eta: number;
  peers: number;
  note: string;
  fileCount: number;
  /** Comes through Real-Debrid. */
  debrid: boolean;
  /** Video / music downloads: what was asked for ("1080p MP4", "MP3"). */
  media: string;
  /** Safety score (of the link, then of the file once scanned). */
  safety: SafetyReport | null;
  /** Flagged by the safety scan and paused until reviewed. */
  held: boolean;
  /** While a safety scan runs: [files checked, files in all]. */
  scanning: [number, number] | null;
  /** Its archives are extracted. */
  extracted: boolean;
  /** Extraction: '' (not tried), running, stopped, password, nospace, waiting, error or done. */
  extractState: '' | 'running' | 'stopped' | 'password' | 'nospace' | 'waiting' | 'error' | 'done';
  /** While extracting: [bytes done, bytes in all]. */
  extracting: [number, number] | null;
  /** Its id in the debrid account. */
  debridId: string;
  /** The debrid link a debrid download was made from. */
  debridLink: string;
  /** Debrid torrent kept in the cloud only (nothing downloaded to this PC yet). */
  cloudOnly: boolean;
  /** "Download tonight": starts between 1 and 6 am. */
  tonight: boolean;
  /** Last Verify result: '', 'intact', 'damaged', 'readable' (no checksum to compare), 'unchecked'. */
  verifyState: '' | 'intact' | 'damaged' | 'readable' | 'unchecked';
  verifyNote: string;
  verifiedAt: number;
  /** While Verify runs: [bytes checked, bytes in all]. */
  verifying: [number, number] | null;
}

/** A file link the debrid service made (Real-Debrid's "My Downloads"). */
export interface LinkItem {
  id: string;
  name: string;
  size: number;
  url: string;
  link: string;
  host: string;
  generated: number;
  category: string;
}

/** Something you already have that matches (search results, a torrent being added). */
export interface Have {
  level: 'same' | 'similar';
  place: 'pc' | 'cloud' | 'downloading' | 'list';
  label: string;
  name: string;
  id: number | null;
}

export interface StorageEntry {
  id: number;
  name: string;
  bytes: number;
  category: string;
  note: string;
}

export interface StorageReport {
  drives: { root: string; total: number; free: number; haul: number; folders: string[] }[];
  categories: { name: string; bytes: number; count: number }[];
  total: number;
  biggest: StorageEntry[];
  archives: StorageEntry[];
  duplicates: { name: string; keep: StorageEntry; extra: StorageEntry[] }[];
  missing: StorageEntry[];
  cloud: number;
  cloudCount: number;
}

export interface CloudItem {
  id: string;
  name: string;
  size: number;
  status: 'ready' | 'working' | 'queued' | 'error';
  progress: number;
  added: number;
  hash: string;
  /** Autosort's category from the name. */
  category: string;
}

export interface SpaceForecast {
  free: number;
  fits: boolean;
  extractFits: boolean;
  inPlaceNeeded: boolean;
}

export interface SafetyFinding {
  level: 'good' | 'info' | 'warn' | 'bad';
  text: string;
  points: number;
}

export type Verdict = '' | 'clean' | 'suspicious' | 'malicious' | 'unknown' | 'partial' | 'failed';

export interface ScanFile {
  path: string;
  size: number;
  sha256: string;
  kind: 'program' | 'script' | 'archive' | 'risky' | 'other';
  signature: string;
  signer: string;
  verdict: 'clean' | 'suspicious' | 'malicious' | 'unknown';
  findings: SafetyFinding[];
}

export interface Scanner {
  name: string;
  status: 'ok' | 'found' | 'failed' | 'partial' | 'skipped' | 'off';
  detail: string;
}

export interface SafetyReport {
  score: number;
  grade: 'A' | 'B' | 'C' | 'D' | 'F';
  stage: 'link' | 'file';
  defender: string;
  findings: SafetyFinding[];
  checkedAt: number;
  verdict: Verdict;
  scanners: Scanner[];
  files: ScanFile[];
  filesTotal: number;
  filesChecked: number;
  durationMs: number;
  sha256: string;
  extracted: boolean;
}

export interface DefenderHealth {
  available: boolean;
  enabled: boolean;
  realtime: boolean;
  definitionsAge: number;
}

export interface Rule {
  enabled: boolean;
  category: string;
  extensions: string[];
  minSizeMb: number;
  maxSizeMb: number;
  site: string;
}

export interface Settings {
  closeToTray: boolean;
  startMinimized: boolean;
  launchAtStartup: boolean;
  watchClipboard: boolean;
  showAddDialog: boolean;
  notifyComplete: boolean;
  showOnIsle: boolean;
  registerHandlers: boolean;
  downloadDir: string;
  connections: number;
  maxRetries: number;
  maxActive: number;
  userAgent: string;
  sortEnabled: boolean;
  folders: Record<string, string>;
  rules: Rule[];
  autoExtract: boolean;
  deleteArchiveAfterExtract: boolean;
  downLimit: number;
  upLimit: number;
  altDownLimit: number;
  altUpLimit: number;
  altEnabled: boolean;
  schedule: { enabled: boolean; from: string; to: string; days: boolean[] };
  listenPort: number;
  dht: boolean;
  upnp: boolean;
  natpmp: boolean;
  encryption: 'prefer' | 'require' | 'disabled';
  blocklistEnabled: boolean;
  blocklist: string;
  maxActiveSeeds: number;
  ratioLimit: number;
  seedTimeLimit: number;
  bindAdapter: string;
  preallocate: boolean;
  debridEnabled: boolean;
  debridKey: string;
  debridHosters: boolean;
  debridTorrents: 'off' | 'ask' | 'always';
  /** New debrid torrents stay in the cloud until "Download to this PC". */
  debridCloudOnly: boolean;
  mediaDefaults: MediaOptions;
  ytdlpAutoUpdate: boolean;
  hfToken: string;
  miniHotkey: string;
  safetyScan: boolean;
  safetyDefender: boolean;
  safetyMotw: boolean;
  vtKey: string;
  mbKey: string;
  safetyThorough: boolean;
  safetyHold: boolean;
  safetyThreads: number;
  bridgeEnabled: boolean;
  bridgePort: number;
  phoneEnabled: boolean;
  phonePort: number;
  phoneKey: string;
  theme: string;
  accent: string;
  nativeTitleBar: boolean;
  compactRows: boolean;
  speedBits: boolean;
  progressStyle: string;
  debridService: DebridService;
  debridKeys: Record<string, string>;
  searchArchive: boolean;
  flaresolverrAuto: boolean;
  flaresolverrPath: string;
  prowlarrAuto: boolean;
  prowlarrPath: string;
  jackettAuto: boolean;
  searchIndexers: { name: string; url: string; key: string; enabled: boolean }[];
  autoUpdate: boolean;
  channel: 'stable' | 'beta';
  skipVersion: string;
  window: unknown;
  initialized: boolean;
}

export interface EngineStatus {
  running: boolean;
  error: string;
  port: number;
  dht: boolean;
  upnp: boolean;
  natpmp: string;
  blocklist: string;
  adapter: string;
  adapterDown: boolean;
  encryption: string;
}

export interface Totals {
  down: number;
  up: number;
  downloading: number;
  seeding: number;
  alt: boolean;
  engine: EngineStatus;
}

export interface UpdateState {
  status: 'idle' | 'checking' | 'none' | 'available' | 'downloading' | 'ready' | 'applying' | 'error';
  current: string;
  version: string;
  notes: string;
  pageUrl: string;
  progress: number;
  error: string;
  waiting: boolean;
  checkedAt: number;
}

export interface AppState {
  items: Item[];
  settings: Settings;
  totals: Totals;
  update: UpdateState;
  version: string;
  portable: boolean;
  dataDir: string;
  extensionDir: string;
}

export interface ProbeInfo {
  name: string;
  size: number;
  resumable: boolean;
  finalUrl: string;
  etag: string;
  lastModified: string;
  category: string;
  folder: string;
  debrid: boolean;
  /** A web page, not a file. */
  page: boolean;
  /** An HLS / DASH stream playlist. */
  stream: boolean;
  contentType: string;
  safety: SafetyReport | null;
}

export interface SearchHit {
  title: string;
  size: number;
  seeders: number;
  leechers: number;
  source: string;
  link: string;
  infoUrl: string;
  published: number;
  category: string;
  downloads: number;
}

export interface SearchResults {
  hits: SearchHit[];
  errors: [string, string][];
}

export interface MediaOptions {
  mode: 'video' | 'audio';
  height: number;
  hdr: boolean;
  audioFormat: 'mp3' | 'm4a' | 'opus';
  subtitles: boolean;
  subLangs: string;
  chapters: boolean;
  thumbnail: boolean;
  sponsorblock: 'off' | 'remove' | 'mark';
}

export interface MediaEntry {
  url: string;
  title: string;
  duration: number;
  uploader: string;
}

export interface MediaInfo {
  kind: 'video' | 'playlist';
  url: string;
  title: string;
  uploader: string;
  duration: number;
  thumbnail: string;
  site: string;
  heights: number[];
  hdr: boolean;
  subtitles: string[];
  chapters: boolean;
  isLive: boolean;
  sizes: Record<string, number>;
  audioSize: number;
  entries: MediaEntry[];
}

export interface ToolsState {
  ytdlp: string;
  ffmpeg: string;
  busy: string;
  progress: number;
  error: string;
}

export interface GrabLink {
  url: string;
  name: string;
  ext: string;
  category: string;
  size: number;
  text: string;
}

export interface ImportEntry {
  key: string;
  kind: 'torrent' | 'magnet' | 'http';
  name: string;
  size: number;
  done: number;
  folder: string;
  category: string;
  paused: boolean;
  finished: boolean;
  files: number;
  url: string;
  note: string;
  status: 'ready' | 'exists' | 'unsupported';
}

export interface ImportScan {
  app: 'qbittorrent' | 'idm';
  location: string;
  entries: ImportEntry[];
  notes: string[];
  appRunning: boolean;
}

export interface ImportOutcome {
  added: number;
  skipped: number;
  failed: string[];
  renamed: number;
}

export interface HfRepo {
  id: string;
  kind: string;
  revision: string;
  file: string;
}

export interface HfFile {
  path: string;
  size: number;
  sha256: string;
  gitSha1: string;
}

export interface TorrentMeta {
  id: number;
  name: string;
  hash: string;
  files: [string, number][];
  folder: string;
  category: string;
  size: number;
  debrid: boolean;
}

export interface DebridAccount {
  username: string;
  email: string;
  kind: string;
  premium: number;
  expiration: string;
  points: number;
}

export type DebridService = 'realdebrid' | 'alldebrid' | 'premiumize' | 'torbox';

export interface DebridState {
  service: DebridService;
  /** Services with a key saved. */
  saved: DebridService[];
  connected: boolean;
  account: DebridAccount | null;
  error: string;
}

export interface TorrentFile {
  index: number;
  path: string;
  size: number;
  done: number;
  priority: number;
}

export interface Adapter {
  name: string;
  description: string;
  index: number;
  ipv4: string | null;
  up: boolean;
}

export interface AddRequest {
  url: string;
  filename: string;
  referrer: string;
  cookies: string;
  userAgent: string;
  fileSize: number;
  media?: boolean;
}

export const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return invoke<T>(cmd, args);
}

export function on<T>(event: string, fn: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(event, (e) => fn(e.payload));
}

/** Names Haul can extract (multi-part sets included). */
export const isArchiveName = (n: string) => /\.(zip|7z|rar|tar|tgz|tbz2?|txz|tar\.(gz|bz2|xz)|r\d\d|\d{3})$/i.test(n);

/** Whether a finished download can be extracted (or continued) now. */
export const canExtract = (it: Item) =>
  (it.status === 'completed' || it.status === 'seeding') && !it.held && !it.extracting && it.extractState !== 'done' && (it.kind === 'torrent' || isArchiveName(it.fileName || it.name));

export const api = {
  state: () => call<AppState>('get_state'),
  setSettings: (s: Settings) => call<Settings>('set_settings', { new: s }),
  resetRules: () => call<Settings>('reset_rules'),
  inspect: (url: string, referrer?: string, cookies?: string) => call<ProbeInfo>('inspect_url', { url, referrer, cookies }),
  addHttp: (add: Record<string, unknown>) => call<number>('add_http', { add }),
  addTorrent: (add: { source?: string; bytes?: number[]; direct?: boolean; debrid?: boolean }) => call<{ id: number; existing: boolean }>('add_torrent', { add }),
  confirmTorrent: (confirm: { id: number; folder: string; priorities: number[]; paused: boolean; sequential: boolean; category: string; cloudOnly?: boolean }) =>
    call<void>('confirm_torrent', { confirm }),
  cancelTorrent: (id: number) => call<void>('cancel_torrent', { id }),
  pendingTorrents: () => call<TorrentMeta[]>('pending_torrents'),
  pause: (ids: number[]) => call<void>('pause', { ids }),
  resume: (ids: number[]) => call<void>('resume', { ids }),
  remove: (ids: number[], deleteFiles: boolean) => call<void>('remove', { ids, deleteFiles }),
  retry: (ids: number[]) => call<void>('retry', { ids }),
  move: (ids: number[], dir: 'top' | 'up' | 'down' | 'bottom') => call<number[]>('move_items', { ids, dir }),
  order: () => call<number[]>('get_order'),
  setOptions: (ids: number[], options: Record<string, unknown>) => call<void>('set_options', { ids, options }),
  setFilePriorities: (id: number, priorities: number[]) => call<void>('set_file_priorities', { id, priorities }),
  files: (id: number) => call<TorrentFile[]>('get_files', { id }),
  item: (id: number) => call<Record<string, unknown> | null>('get_item', { id }),
  open: (id: number) => call<void>('open_item', { id }),
  reveal: (id: number) => call<void>('reveal', { id }),
  openFolder: (path: string) => call<void>('open_folder', { path }),
  debridConnect: (key: string, service: DebridService) => call<DebridState>('debrid_connect', { key, service }),
  debridUse: (service: DebridService) => call<DebridState>('debrid_use', { service }),
  debridDisconnect: (service?: DebridService) => call<Settings>('debrid_disconnect', { service }),
  prowlarrStatus: () => call<ProwlarrStatus>('prowlarr_status'),
  prowlarrStart: () => call<ProwlarrStatus>('prowlarr_start'),
  prowlarrOpen: () => call<void>('prowlarr_open'),
  jackettStatus: () => call<{ found: boolean; running: boolean; sites: number }>('jackett_status'),
  jackettOpen: () => call<void>('jackett_open'),
  flaresolverrStatus: () => call<{ running: boolean; path: string }>('flaresolverr_status'),
  searchTorrents: (query: string, category: string) => call<SearchResults>('search_torrents', { query, category }),
  searchAdd: (link: string, debrid?: boolean) => call<{ id: number; existing: boolean }>('search_add', { link, debrid }),
  searchAddIndexer: (indexer: { name: string; url: string; key: string }) => call<Settings>('search_add_indexer', { indexer }),
  searchRemoveIndexer: (url: string) => call<Settings>('search_remove_indexer', { url }),
  searchToggleIndexer: (url: string, enabled: boolean) => call<Settings>('search_toggle_indexer', { url, enabled }),
  debridStatus: () => call<DebridState>('debrid_status'),
  openLink: (url: string) => call<void>('open_link', { url }),
  adapters: () => call<Adapter[]>('adapters'),
  handlerState: () => call<{ magnet: boolean; torrent: boolean }>('handler_state'),
  makeDefault: () => call<void>('make_default'),
  checkUpdate: () => call<UpdateState>('check_update'),
  applyUpdate: (force: boolean) => call<void>('apply_update', { force }),
  listThemes: () => call<{ file: string; json: string }[]>('list_themes'),
  saveTheme: (name: string, json: string) => call<string>('save_theme', { name, json }),
  openThemesFolder: () => call<void>('open_themes_folder'),
  systemTheme: () => call<{ accent: string | null; light: boolean; backdrop: boolean }>('system_theme'),
  openExtensionFolder: (firefox = false) => call<void>('open_extension_folder', { firefox }),
  mediaInspect: (url: string) => call<MediaInfo>('media_inspect', { url }),
  addMedia: (items: { url: string; title?: string; options: MediaOptions; folder?: string; referrer?: string; paused?: boolean }[]) =>
    call<number[]>('add_media', { items }),
  toolsState: () => call<ToolsState>('tools_state'),
  toolsUpdate: () => call<ToolsState>('tools_update'),
  toolsRemove: () => call<ToolsState>('tools_remove'),
  grabLinks: (url: string) => call<GrabLink[]>('grab_links', { url }),
  importScan: (app: 'qbittorrent' | 'idm', path?: string) => call<ImportScan>('import_scan', { app, path: path ?? null }),
  importRun: (keys: string[], paused: boolean, renamePartial: boolean) => call<ImportOutcome>('import_run', { keys, paused, renamePartial }),
  hfList: (input: string) => call<{ repo: HfRepo; files: HfFile[] }>('hf_list', { input }),
  hfAdd: (add: { repo: HfRepo; files: HfFile[]; folder: string }) => call<number[]>('hf_add', { add }),
  hfConnect: (token: string) => call<string>('hf_connect', { token }),
  hfDisconnect: () => call<Settings>('hf_disconnect'),
  hfStatus: () => call<string>('hf_status'),
  toggleMini: () => call<void>('toggle_mini'),
  rescan: (id: number) => call<SafetyReport>('rescan', { id }),
  setVtKey: (key: string) => call<Settings>('set_vt_key', { key }),
  setMbKey: (key: string) => call<Settings>('set_mb_key', { key }),
  safetyCancel: (id: number) => call<boolean>('safety_cancel', { id }),
  extractNow: (id: number, password?: string) => call<void>('extract_now', { id, password: password ?? null }),
  extractStop: (id: number) => call<boolean>('extract_stop', { id }),
  debridLibrary: () => call<CloudItem[]>('debrid_library'),
  debridLinks: () => call<LinkItem[]>('debrid_links'),
  debridLinksGet: (items: { name: string; url: string; link: string; size: number }[]) => call<number[]>('debrid_links_get', { items }),
  debridLinkDelete: (id: string) => call<void>('debrid_link_delete', { id }),
  debridLibraryGet: (items: { id: string; name: string; size: number; hash: string }[]) => call<number[]>('debrid_library_get', { items }),
  downloadTonight: (ids: number[], on: boolean) => call<number>('download_tonight', { ids, on }),
  debridExpiring: () => call<{ service: string; days: number; expiration: string } | null>('debrid_expiring'),
  alreadyHave: (probes: { name: string; hash?: string; size?: number; except?: number }[]) => call<(Have | null)[]>('already_have', { probes }),
  storageReport: () => call<StorageReport>('storage_report'),
  storageDeleteArchives: (ids: number[]) => call<{ bytes: number; failed: string[] }>('storage_delete_archives', { ids }),
  setCategory: (id: number, category: string) => call<void>('set_category', { id, category }),
  moveToCategoryFolders: () => call<{ moved: number; inPlace: number; skipped: number; failed: string[] }>('move_to_category_folders'),
  debridAsTorrent: (id: number) => call<number>('debrid_as_torrent', { id }),
  debridDownloadToPc: (id: number, folder?: string) => call<void>('debrid_download_to_pc', { id, folder: folder ?? null }),
  debridLibraryDelete: (id: string) => call<void>('debrid_library_delete', { id }),
  play: (id: number) => call<string>('play', { id }),
  forceRecheck: (id: number) => call<void>('force_recheck', { id }),
  verify: (id: number) => call<void>('verify_item', { id }),
  verifyCancel: (id: number) => call<void>('verify_cancel', { id }),
  redownload: (id: number) => call<void>('redownload', { id }),
  spaceForecast: (dir: string, size: number, name: string) => call<SpaceForecast | null>('space_forecast', { dir, size, name }),
  safetyRelease: (id: number) => call<void>('safety_release', { id }),
  safetyExport: (id: number) => call<string>('safety_export', { id }),
  defenderHealth: () => call<DefenderHealth>('defender_health'),
  showWindow: () => call<void>('show_window'),
  openDataFolder: () => call<void>('open_data_folder'),
  restartTorrents: () => call<void>('restart_torrents'),
  quit: () => call<void>('quit_app'),
  uiReady: () => call<void>('ui_ready'),
  setBackdrop: (kind: string, dark: boolean) => call<void>('set_backdrop', { kind, dark }),
  setNativeFrame: (native: boolean) => call<void>('set_native_frame', { native }),
  rssGet: () => call<RssView>('rss_get'),
  rssArticles: (feed?: number) => call<RssArticle[]>('rss_articles', { feed }),
  rssAddFeed: (url: string, name?: string, refresh?: number) => call<RssView>('rss_add_feed', { url, name, refresh }),
  rssEditFeed: (feed: RssFeed) => call<RssView>('rss_edit_feed', { feed }),
  rssRemoveFeed: (id: number) => call<RssView>('rss_remove_feed', { id }),
  rssRefresh: (id?: number) => call<RssView>('rss_refresh', { id }),
  rssSetEnabled: (enabled: boolean) => call<RssView>('rss_set_enabled', { enabled }),
  rssSaveRule: (rule: RssRule) => call<RssView>('rss_save_rule', { rule }),
  rssRemoveRule: (id: number) => call<RssView>('rss_remove_rule', { id }),
  rssForgetEpisodes: (id: number) => call<RssView>('rss_forget_episodes', { id }),
  rssPreview: (rule: RssRule) => call<RssPreview>('rss_preview', { rule }),
  rssDownload: (feed: number, key: string, rule?: number) => call<number>('rss_download', { feed, key, rule }),
  phoneInfo: () => call<PhoneInfo>('phone_info'),
  phoneNewKey: () => call<PhoneInfo>('phone_new_key'),
  phoneRecent: () => call<PhoneSent[]>('phone_recent'),
  ytGet: () => call<YtView>('yt_get'),
  ytFollow: (follow: YtFollow) => call<YtView>('yt_follow', { follow }),
  ytEdit: (channel: YtChannel) => call<YtView>('yt_edit', { channel }),
  ytRemove: (id: number) => call<YtView>('yt_remove', { id }),
  ytCheck: (id?: number) => call<YtView>('yt_check', { id }),
  ytDownload: (channel: number, video: string) => call<number>('yt_download', { channel, video }),
  ytSetEnabled: (enabled: boolean) => call<YtView>('yt_set_enabled', { enabled }),
};

export interface PhoneInfo {
  enabled: boolean;
  /** What the QR code holds: the page to open on the phone. */
  url: string;
  others: string[];
  /** The QR code as an SVG. */
  qr: string;
  port: number;
  listening: boolean;
  error: string;
}

export interface PhoneSent {
  at: number;
  url: string;
  name: string;
  item: number;
  error: string;
}

export type YtQuality = 'settings' | 'best' | '2160' | '1440' | '1080' | '720' | '480' | 'audio';

export interface YtChannel {
  id: number;
  name: string;
  kind: 'channel' | 'playlist';
  source: string;
  enabled: boolean;
  skipShorts: boolean;
  quality: YtQuality;
  ownFolder: boolean;
  refresh: number;
  lastCheck: number;
  lastOk: number;
  error: string;
  primed: boolean;
  downloaded: number;
  lastDownload: number;
}

export interface YtChannelView extends YtChannel {
  page: string;
  waiting: number;
}

export interface YtVideo {
  channel: number;
  id: string;
  title: string;
  url: string;
  date: number;
  seen: number;
  short: boolean;
  state: '' | 'old' | 'downloaded' | 'skipped' | 'failed' | 'waiting';
  note: string;
  item: number;
  tries: number;
}

export interface YtView {
  enabled: boolean;
  channels: YtChannelView[];
  videos: YtVideo[];
}

export interface YtFollow {
  url: string;
  latest: number;
  quality: YtQuality;
  skipShorts: boolean;
  ownFolder: boolean;
}

export interface RssFeed {
  id: number;
  name: string;
  url: string;
  enabled: boolean;
  /** Minutes between checks; 0 = default (30). */
  refresh: number;
  lastCheck: number;
  lastOk: number;
  error: string;
  primed: boolean;
}

export interface RssFeedView extends RssFeed {
  count: number;
  downloaded: number;
}

export interface RssRule {
  id: number;
  name: string;
  enabled: boolean;
  feeds: number[];
  must: string;
  mustNot: string;
  regex: boolean;
  episodes: string;
  smart: boolean;
  minSizeMb: number;
  maxSizeMb: number;
  category: string;
  folder: string;
  debrid: 'settings' | 'always' | 'never';
  paused: boolean;
  lastMatch: number;
  matched: number;
}

export interface RssView {
  enabled: boolean;
  feeds: RssFeedView[];
  rules: RssRule[];
}

export interface RssArticle {
  feed: number;
  key: string;
  title: string;
  link: string;
  page: string;
  hash: string;
  size: number;
  seeders: number;
  date: number;
  seen: number;
  state: '' | 'old' | 'seen' | 'downloaded' | 'skipped' | 'failed';
  note: string;
  item: number;
  tries: number;
}

export interface RssPreview {
  hits: { article: RssArticle; feedName: string; episode: string; verdict: 'new' | 'downloaded' | 'duplicate' }[];
  checked: number;
  takesAll: boolean;
}

export interface ProwlarrStatus {
  found: boolean;
  running: boolean;
  sites: number;
  address: string;
}
