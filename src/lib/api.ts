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
  /** Extraction: '' (not tried), running, paused, password, nospace, error or done. */
  extractState: '' | 'running' | 'paused' | 'password' | 'nospace' | 'error' | 'done';
  /** While extracting: [bytes done, bytes in all, freeing the archive as it goes]. */
  extracting: [number, number, boolean] | null;
  /** Added with "Extract with Haul" (a file already on the PC). */
  local: boolean;
  /** Its id in the debrid account. */
  debridId: string;
}

export interface CloudItem {
  id: string;
  name: string;
  size: number;
  status: 'ready' | 'working' | 'queued' | 'error';
  progress: number;
  added: number;
  hash: string;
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
  extractInPlace: boolean;
  extractMenu: boolean;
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

export const api = {
  state: () => call<AppState>('get_state'),
  setSettings: (s: Settings) => call<Settings>('set_settings', { new: s }),
  resetRules: () => call<Settings>('reset_rules'),
  inspect: (url: string, referrer?: string, cookies?: string) => call<ProbeInfo>('inspect_url', { url, referrer, cookies }),
  addHttp: (add: Record<string, unknown>) => call<number>('add_http', { add }),
  addTorrent: (add: { source?: string; bytes?: number[]; direct?: boolean; debrid?: boolean }) => call<{ id: number; existing: boolean }>('add_torrent', { add }),
  confirmTorrent: (confirm: { id: number; folder: string; priorities: number[]; paused: boolean; sequential: boolean; category: string }) =>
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
  debridLibrary: () => call<CloudItem[]>('debrid_library'),
  debridLibraryGet: (items: { id: string; name: string; size: number; hash: string }[]) => call<number[]>('debrid_library_get', { items }),
  debridLibraryDelete: (id: string) => call<void>('debrid_library_delete', { id }),
  play: (id: number) => call<string>('play', { id }),
  spaceForecast: (dir: string, size: number, name: string) => call<SpaceForecast | null>('space_forecast', { dir, size, name }),
  extractNow: (id: number, password?: string) => call<void>('extract_now', { id, password: password ?? null }),
  extractStop: (id: number) => call<boolean>('extract_stop', { id }),
  setExtractMenu: (on: boolean) => call<Settings>('set_extract_menu', { on }),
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
};

export interface ProwlarrStatus {
  found: boolean;
  running: boolean;
  sites: number;
  address: string;
}
