<script lang="ts">
  import { onMount } from 'svelte';
  import Modal from './Modal.svelte';
  import Icon from './Icon.svelte';
  import { api, type ImportScan } from '../api';
  import { ui, toast, errorText } from '../state.svelte';
  import { bytes } from '../format.js';

  let { app }: { app: 'qbittorrent' | 'idm' } = $props();

  const NAME = { qbittorrent: 'qBittorrent', idm: 'Internet Download Manager' };
  let scan = $state<ImportScan | null>(null);
  let picked = $state(new Set<string>());
  let loading = $state(false);
  let error = $state('');
  let busy = $state(false);
  let text = $state('');
  // IDM's unfinished downloads start over, so they come in paused; qBittorrent keeps each
  // torrent's own state.
  // svelte-ignore state_referenced_locally
  let paused = $state(app === 'idm');
  let renamePartial = $state(false);

  const ready = $derived(scan?.entries.filter((e) => e.status === 'ready') ?? []);
  const shown = $derived(
    (scan?.entries ?? []).filter((e) => !text || `${e.name} ${e.folder} ${e.category} ${e.url}`.toLowerCase().includes(text.toLowerCase())),
  );
  const pickedSize = $derived((scan?.entries ?? []).reduce((s, e) => s + (picked.has(e.key) ? e.size : 0), 0));
  const hasPartial = $derived(scan?.entries.some((e) => picked.has(e.key) && e.note.includes('.!qB')) ?? false);

  async function read(path?: string) {
    loading = true;
    error = '';
    scan = null;
    try {
      scan = await api.importScan(app, path);
      picked = new Set(scan.entries.filter((e) => e.status === 'ready').map((e) => e.key));
      if (!scan.entries.length) error = 'There’s nothing to bring over.';
    } catch (e) {
      error = errorText(e);
    } finally {
      loading = false;
    }
  }

  async function choose() {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const picked =
      app === 'qbittorrent'
        ? await open({ directory: true, title: 'qBittorrent’s BT_backup folder (or a portable qBittorrent folder)' })
        : await open({ title: 'IDM export file', filters: [{ name: 'IDM export or list of links', extensions: ['ef2', 'txt', 'crawljob', 'lst'] }, { name: 'All files', extensions: ['*'] }] });
    if (typeof picked === 'string') await read(picked);
  }

  onMount(() => void read());

  function toggle(k: string) {
    const n = new Set(picked);
    if (n.has(k)) n.delete(k);
    else n.add(k);
    picked = n;
  }

  function setShown(v: boolean) {
    const n = new Set(picked);
    for (const e of shown) if (e.status === 'ready') v ? n.add(e.key) : n.delete(e.key);
    picked = n;
  }

  async function run() {
    busy = true;
    try {
      const out = await api.importRun([...picked], paused, renamePartial);
      for (const f of out.failed.slice(0, 3)) toast(f, 'error', 8000);
      const parts = [`Brought over ${out.added} download${out.added === 1 ? '' : 's'}`];
      if (out.skipped) parts.push(`${out.skipped} already in Haul`);
      if (out.failed.length) parts.push(`${out.failed.length} couldn’t be added`);
      toast(parts.join(', '), out.failed.length ? 'error' : 'success', 7000);
      ui.dialog = null;
      ui.view = 'list';
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }

  function stateLabel(e: ImportScan['entries'][number]) {
    if (e.status === 'exists') return 'Already in Haul';
    if (e.status === 'unsupported') return 'Can’t import';
    if (e.finished) return e.kind === 'http' ? 'Finished' : 'Finished · seeds';
    if (e.kind === 'magnet') return 'No file list yet';
    const pct = e.size ? Math.floor((e.done / e.size) * 100) : 0;
    return `${e.paused ? 'Stopped' : 'Active'}${e.size ? ` · ${pct}%` : ''}`;
  }
</script>

<Modal title="Import from {NAME[app]}" width={820} onclose={() => (ui.dialog = null)}>
  <div class="imp">
    <div class="bar">
      <span class="loc muted" title={scan?.location ?? ''}>
        {#if loading}<span class="spinner"></span> Reading {NAME[app]}’s list…{:else if scan}From <span class="mono">{scan.location}</span>{:else}{NAME[app]}{/if}
      </span>
      <button class="btn sm" disabled={loading} onclick={choose}><Icon name="folder" size={14} />{app === 'qbittorrent' ? 'Choose folder…' : 'Choose export file…'}</button>
    </div>

    {#if scan?.appRunning}
      <p class="warn"><Icon name="alert" size={15} /> qBittorrent is open. Close it first, so the two apps don’t both work on the same files.</p>
    {/if}
    {#each (scan?.notes ?? []).filter((n) => !n.startsWith('qBittorrent is open')) as n (n)}<p class="note"><Icon name="info" size={15} /> {n}</p>{/each}

    {#if scan?.entries.length}
      <input class="input" bind:value={text} placeholder="Filter by name, folder or category" spellcheck="false" />
      <div class="list" role="list">
        {#each shown as e (e.key)}
          <label class="row" class:off={e.status !== 'ready'} role="listitem" title={e.url || e.folder}>
            <input type="checkbox" disabled={e.status !== 'ready'} checked={picked.has(e.key)} onchange={() => toggle(e.key)} />
            <Icon name={e.kind === 'http' ? 'file' : 'magnet'} size={15} />
            <span class="nm">
              {e.name}
              <span class="sub">{e.folder}{e.category ? ` · ${e.category}` : ''}{e.files > 1 ? ` · ${e.files} files` : ''}</span>
              {#if e.note}<span class="sub nt">{e.note}</span>{/if}
            </span>
            <span class="st">{stateLabel(e)}</span>
            <span class="sz">{e.size ? bytes(e.size) : ''}</span>
          </label>
        {:else}
          <p class="muted empty">Nothing matches the filter.</p>
        {/each}
      </div>
      <div class="opts">
        <label><input type="checkbox" bind:checked={paused} /> Add everything paused</label>
        {#if hasPartial}
          <label title="qBittorrent names unfinished files “name.!qB”. Renamed, Haul keeps what’s downloaded; qBittorrent won’t find them any more."><input type="checkbox" bind:checked={renamePartial} /> Rename qBittorrent’s unfinished “.!qB” files so their data is kept</label>
        {/if}
      </div>
    {:else if error}
      <p class="bad"><Icon name="alert" size={15} /> {error}</p>
    {/if}
  </div>

  {#snippet footer()}
    {#if scan?.entries.length}
      <button class="btn ghost" onclick={() => setShown(true)}>Select shown</button>
      <button class="btn ghost" onclick={() => setShown(false)}>Clear shown</button>
      <span class="muted sel">{picked.size} of {ready.length} picked{pickedSize ? ` · ${bytes(pickedSize)}` : ''}</span>
    {/if}
    <span class="grow"></span>
    <button class="btn" onclick={() => (ui.dialog = null)}>Cancel</button>
    <button class="btn primary" disabled={!picked.size || busy || loading} onclick={run}>{#if busy}<span class="spinner"></span>{/if}Import {picked.size || ''}</button>
  {/snippet}
</Modal>

<style>
  .imp { display: flex; flex-direction: column; gap: 10px; }
  .bar { display: flex; gap: 10px; align-items: center; }
  .loc { flex: 1; font-size: 12.5px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; display: flex; align-items: center; gap: 6px; }
  .warn, .note, .bad { display: flex; align-items: flex-start; gap: 6px; margin: 0; font-size: 12.5px; }
  .warn { color: var(--warning, var(--danger)); }
  .note { color: var(--text-2); }
  .bad { color: var(--danger); }
  .list { height: 340px; overflow: auto; border: 1px solid var(--line); border-radius: 8px; }
  .row { display: grid; grid-template-columns: 20px 18px 1fr 130px 72px; align-items: center; gap: 8px; min-height: 40px; padding: 4px 10px; font-size: 12.5px; border-bottom: 1px solid var(--line); cursor: pointer; content-visibility: auto; contain-intrinsic-size: auto 44px; }
  .row:hover { background: var(--surface-hover); }
  .row.off { opacity: 0.6; cursor: default; }
  .nm { display: flex; flex-direction: column; min-width: 0; }
  .nm, .sub { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .sub { color: var(--text-3); font-size: 11.5px; }
  .nt { color: var(--text-2); }
  .st { color: var(--text-2); }
  .sz { text-align: right; color: var(--text-2); font-variant-numeric: tabular-nums; }
  .opts { display: flex; flex-direction: column; gap: 6px; font-size: 12.5px; }
  .opts label { display: flex; align-items: center; gap: 6px; cursor: pointer; }
  .empty { margin: 0; padding: 14px; font-size: 13px; }
  .sel { font-size: 12.5px; }
  .grow { flex: 1; }
</style>
