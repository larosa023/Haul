import { SvelteSet } from 'svelte/reactivity';
import { api, on, type AddRequest, type Item, type Settings, type ToolsState, type Totals, type TorrentMeta, type UpdateState } from './api';
import { matchesFilter, matchesSearch } from './format.js';

export type Filter = 'all' | 'downloading' | 'seeding' | 'completed' | 'paused' | 'errors' | `cat:${string}`;

type Dialog =
  | { kind: 'add'; url?: string; request?: AddRequest }
  | { kind: 'torrent'; meta: TorrentMeta }
  | { kind: 'remove'; ids: number[] }
  | { kind: 'limits'; ids: number[] }
  | { kind: 'media'; url: string; referrer?: string }
  | { kind: 'grab'; url?: string }
  | { kind: 'import'; app: 'qbittorrent' | 'idm' }
  | { kind: 'hf'; input?: string }
  | { kind: 'review'; id: number }
  | { kind: 'password'; id: number; wrong: boolean; name: string }
  | { kind: 'topc'; ids: number[] }
  | null;

export const app = $state({
  ready: false,
  items: {} as Record<number, Item>,
  order: [] as number[],
  settings: null as Settings | null,
  totals: null as Totals | null,
  update: null as UpdateState | null,
  version: '',
  portable: false,
  extensionDir: '',
  dataDir: '',
  tools: null as ToolsState | null,
});

export const ui = $state({
  view: 'list' as 'list' | 'settings' | 'search' | 'cloud' | 'feeds' | 'channels' | 'storage',
  settingsTab: 'general',
  filter: 'all' as Filter,
  search: '',
  anchor: 0,
  focus: 0,
  details: true,
  detailsTab: 'general',
  dialog: null as Dialog,
  clipboard: '' as string,
  toasts: [] as { id: number; text: string; kind: string; action?: { label: string; run: () => void } }[],
  updateDismissed: false,
});

export const selection = new SvelteSet<number>();

/** The last 90 seconds of speed: overall, and per active download (for the live graphs). */
export const history = $state({ total: [] as number[], up: [] as number[], items: {} as Record<number, number[]> });
const HIST = 90;
function push(arr: number[], v: number) {
  arr.push(v);
  if (arr.length > HIST) arr.splice(0, arr.length - HIST);
}

let toastId = 0;
export function toast(text: string, kind: 'info' | 'success' | 'error' = 'info', ms = 4500, action?: { label: string; run: () => void }) {
  const id = ++toastId;
  ui.toasts = [...ui.toasts, { id, text, kind, action }];
  setTimeout(() => dismissToast(id), ms);
}

export function dismissToast(id: number) {
  ui.toasts = ui.toasts.filter((t) => t.id !== id);
}

export function errorText(e: unknown): string {
  return String((e as Error)?.message ?? e).replace(/^Error:\s*/, '');
}

/** Items in queue order, filtered and searched. */
export function visibleItems(): Item[] {
  const out: Item[] = [];
  for (const id of app.order) {
    const it = app.items[id];
    if (it && matchesFilter(it, ui.filter) && matchesSearch(it, ui.search)) out.push(it);
  }
  return out;
}

export function counts(): Record<string, number> {
  const c: Record<string, number> = { all: 0, downloading: 0, seeding: 0, completed: 0, paused: 0, errors: 0 };
  for (const id of app.order) {
    const it = app.items[id];
    if (!it) continue;
    c.all++;
    for (const f of ['downloading', 'seeding', 'completed', 'paused', 'errors'] as Filter[]) if (matchesFilter(it, f)) c[f]++;
  }
  return c;
}

export function selectedItems(): Item[] {
  return [...selection].map((id) => app.items[id]).filter(Boolean);
}

export function selectOnly(id: number) {
  selection.clear();
  selection.add(id);
  ui.anchor = id;
  ui.focus = id;
}

export async function saveSettings(patch: Partial<Settings>) {
  if (!app.settings) return;
  const next = { ...$state.snapshot(app.settings), ...patch } as Settings;
  app.settings = next;
  try {
    app.settings = await api.setSettings(next);
  } catch (e) {
    toast(errorText(e), 'error', 8000);
  }
}

export async function load() {
  const s = await api.state();
  const items: Record<number, Item> = {};
  for (const it of s.items) items[it.id] = it;
  app.items = items;
  app.order = s.items.map((i) => i.id);
  app.settings = s.settings;
  app.totals = s.totals;
  app.update = s.update;
  app.version = s.version;
  app.portable = s.portable;
  app.extensionDir = s.extensionDir;
  app.dataDir = s.dataDir;
  app.ready = true;
}

export function listenAll() {
  on<Item[]>('items', (list) => {
    for (const it of list) {
      if (!app.items[it.id]) app.order.push(it.id);
      app.items[it.id] = it;
      if (it.status === 'downloading') push((history.items[it.id] ??= []), it.speedDown);
      else if (history.items[it.id] && it.status !== 'metadata' && it.status !== 'checking') delete history.items[it.id];
    }
  });
  on<number[]>('removed', (ids) => {
    for (const id of ids) {
      delete app.items[id];
      delete history.items[id];
      selection.delete(id);
    }
    app.order = app.order.filter((id) => app.items[id]);
  });
  on<Totals>('totals', (t) => {
    app.totals = t;
    push(history.total, t.down);
    push(history.up, t.up);
  });
  on<UpdateState>('update', (u) => {
    app.update = u;
    if (u.status === 'ready') ui.updateDismissed = false;
  });
  on<Settings>('settings', (s) => (app.settings = s));
  on<{ text: string; kind: 'info' | 'success' | 'error' }>('toast', (t) => toast(t.text, t.kind, t.kind === 'error' ? 9000 : 4500));
  on<number>('select', (id) => {
    ui.view = 'list';
    ui.filter = 'all';
    selectOnly(id);
  });
  on<TorrentMeta>('torrent-meta', (meta) => {
    // One file picker at a time; others wait (see nextPending).
    if (ui.dialog) return;
    ui.view = 'list';
    ui.dialog = { kind: 'torrent', meta };
  });
  on<AddRequest>('add-request', (request) => {
    ui.view = 'list';
    ui.dialog = { kind: 'add', url: request.url, request };
  });
  on<AddRequest>('media-request', (r) => {
    ui.view = 'list';
    ui.dialog = { kind: 'media', url: r.url, referrer: r.referrer };
  });
  on<ToolsState>('tools', (t) => (app.tools = t));
  on<number>('review', (id) => openReview(id));
  on<{ id: number; wrong: boolean; name: string }>('extract-password', (p) => {
    if (ui.dialog) toast(`${p.name} needs a password`, 'info', 12000, { label: 'Enter it', run: () => (ui.dialog = { kind: 'password', ...p }) });
    else ui.dialog = { kind: 'password', ...p };
  });
  on<{ url: string }>('clipboard-link', ({ url }) => {
    if (!ui.dialog) ui.clipboard = url;
  });
  on('open-add', () => {
    ui.view = 'list';
    ui.dialog = { kind: 'add' };
  });
}

/** Plays a download in a video player (while it downloads, too). */
export async function play(id: number) {
  try {
    const who = await api.play(id);
    toast(`Opening in ${who}`, 'info', 3000);
  } catch (e) {
    toast(errorText(e), 'error');
  }
}

/** Extracts a download now (or continues), or asks for its password first if it needs one. */
export async function extractNow(id: number) {
  const it = app.items[id];
  if (it?.extractState === 'password') {
    ui.dialog = { kind: 'password', id, wrong: false, name: it.name };
    return;
  }
  try {
    await api.extractNow(id);
  } catch (e) {
    toast(errorText(e), 'error');
  }
}

/** Shows the review of a download the safety scan held (or offers it if a dialog is open). */
export function openReview(id: number) {
  if (ui.dialog?.kind === 'review' && ui.dialog.id === id) return;
  if (ui.dialog) {
    toast(`Held for review: ${app.items[id]?.name ?? 'a download'}`, 'error', 12000, { label: 'Review', run: () => (ui.dialog = { kind: 'review', id }) });
    return;
  }
  ui.view = 'list';
  ui.dialog = { kind: 'review', id };
}

/** Re-sync order after the backend moved things. */
export async function refreshOrder(order?: number[]) {
  app.order = order ?? (await api.order());
}

/** Opens the next torrent waiting for its files to be picked, if any. */
export async function nextPending() {
  if (ui.dialog) return;
  const list = await api.pendingTorrents().catch(() => []);
  if (list?.length && !ui.dialog) {
    ui.view = 'list';
    ui.dialog = { kind: 'torrent', meta: list[0] };
  }
}

/** A download already in the list for this link (or with this file name), newest first. */
export function findDuplicate(url: string, name = ''): Item | null {
  const norm = (u: string) => u.trim().replace(/\/+$/, '').toLowerCase();
  const u = norm(url);
  const n = name.trim().toLowerCase();
  for (let i = app.order.length - 1; i >= 0; i--) {
    const it = app.items[app.order[i]];
    if (!it) continue;
    if ((u && norm(it.source) === u) || (n && it.kind !== 'torrent' && (it.fileName || it.name).toLowerCase() === n)) return it;
  }
  return null;
}
