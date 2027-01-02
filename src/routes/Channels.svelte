<script lang="ts">
  // Channel watch: YouTube channels and playlists you follow. Haul checks each one on its own
  // schedule and downloads new uploads through yt-dlp, with the quality you pick.
  import { onMount, onDestroy } from 'svelte';
  import Icon from '../lib/components/Icon.svelte';
  import Switch from '../lib/components/Switch.svelte';
  import { api, on, type YtView, type YtChannelView, type YtVideo, type YtQuality } from '../lib/api';
  import { app, ui, toast, errorText, selectOnly } from '../lib/state.svelte';

  type Pane = { kind: 'list'; id: number | null } | { kind: 'follow' } | { kind: 'edit'; id: number };

  let view = $state<YtView | null>(null);
  let pane = $state<Pane>({ kind: 'list', id: null });
  let filter = $state('');
  let checking = $state<Set<number | 'all'>>(new Set());
  let getting = $state<Set<string>>(new Set());

  // Follow form.
  let url = $state('');
  let latest = $state(0);
  let quality = $state<YtQuality>('settings');
  let skipShorts = $state(true);
  let ownFolder = $state(true);
  let busy = $state(false);
  let error = $state('');

  // Edit form.
  let eName = $state('');
  let eQuality = $state<YtQuality>('settings');
  let eShorts = $state(true);
  let eFolder = $state(true);
  let eRefresh = $state(0);
  let eEnabled = $state(true);
  let confirmRemove = $state(false);

  const channels = $derived(view?.channels ?? []);
  const current = $derived(pane.kind === 'list' && pane.id !== null ? (channels.find((c) => c.id === (pane as { id: number }).id) ?? null) : null);
  const name = (id: number) => channels.find((c) => c.id === id)?.name ?? '';
  const shown = $derived(
    (view?.videos ?? [])
      .filter((v) => pane.kind !== 'list' || pane.id === null || v.channel === pane.id)
      .filter((v) => !filter.trim() || v.title.toLowerCase().includes(filter.trim().toLowerCase()))
      .slice(0, 400),
  );
  const defaultQuality = $derived.by(() => {
    const m = app.settings?.mediaDefaults;
    if (!m) return '';
    if (m.mode === 'audio') return m.audioFormat.toUpperCase();
    return m.height ? `${m.height}p` : 'best';
  });

  let unlisten: (() => void) | null = null;
  onMount(async () => {
    view = await api.ytGet();
    if (!view.channels.length) openFollow();
    unlisten = await on<YtView>('youtube', (v) => (view = v));
  });
  onDestroy(() => unlisten?.());

  function openFollow() {
    pane = { kind: 'follow' };
    url = '';
    latest = 0;
    error = '';
  }
  function openEdit(c: YtChannelView) {
    pane = { kind: 'edit', id: c.id };
    eName = c.name;
    eQuality = c.quality;
    eShorts = c.skipShorts;
    eFolder = c.ownFolder;
    eRefresh = c.refresh;
    eEnabled = c.enabled;
    confirmRemove = false;
  }

  async function follow() {
    busy = true;
    error = '';
    try {
      const before = new Set(channels.map((c) => c.id));
      view = await api.ytFollow({ url: url.trim(), latest, quality, skipShorts, ownFolder });
      const c = view.channels.find((x) => !before.has(x.id));
      toast(latest ? `Following ${c?.name ?? 'it'}. Getting the latest now.` : `Following ${c?.name ?? 'it'}. New uploads will download.`, 'success');
      pane = { kind: 'list', id: c?.id ?? null };
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }
  async function save(id: number) {
    const c = channels.find((x) => x.id === id);
    if (!c) return;
    try {
      view = await api.ytEdit({ ...c, name: eName.trim() || c.name, quality: eQuality, skipShorts: eShorts, ownFolder: eFolder, refresh: eRefresh, enabled: eEnabled });
      pane = { kind: 'list', id };
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }
  async function remove(id: number) {
    if (!confirmRemove) {
      confirmRemove = true;
      return;
    }
    view = await api.ytRemove(id);
    pane = { kind: 'list', id: null };
  }
  async function check(id?: number) {
    const k = id ?? 'all';
    checking = new Set([...checking, k]);
    try {
      view = await api.ytCheck(id);
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      checking = new Set([...checking].filter((x) => x !== k));
    }
  }
  async function download(v: YtVideo) {
    const k = `${v.channel}|${v.id}`;
    getting = new Set([...getting, k]);
    try {
      await api.ytDownload(v.channel, v.id);
      toast(`Downloading ${v.title}`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      getting = new Set([...getting].filter((x) => x !== k));
    }
  }
  function showInList(item: number) {
    ui.view = 'list';
    ui.filter = 'all';
    selectOnly(item);
  }

  function when(t: number) {
    if (!t) return '';
    const secs = Math.floor(Date.now() / 1000 - t);
    if (secs < 60) return 'just now';
    if (secs < 3600) return `${Math.floor(secs / 60)} min ago`;
    if (secs < 86400) return `${Math.floor(secs / 3600)} h ago`;
    const days = Math.floor(secs / 86400);
    return days === 1 ? 'yesterday' : days < 30 ? `${days} days ago` : new Date(t * 1000).toLocaleDateString();
  }
  const STATE: Record<string, string> = { downloaded: 'Downloaded', skipped: 'Skipped', failed: 'Failed', waiting: 'Waiting', old: '', '': 'New' };
  const QUALITIES: [YtQuality, string][] = [
    ['best', 'Best available'], ['2160', '4K'], ['1440', '1440p'], ['1080', '1080p'], ['720', '720p'], ['480', '480p'], ['audio', 'Audio only'],
  ];
</script>

<div class="chan">
  <aside>
    <div class="top">
      <label class="auto" title="When off, channels are still checked but nothing downloads on its own">
        <Switch checked={view?.enabled ?? true} label="Auto-download" onchange={async (v) => (view = await api.ytSetEnabled(v))} />
        <span>Auto-download</span>
      </label>
      <button class="btn sm ghost" title="Check every channel now" disabled={checking.has('all') || !channels.length} onclick={() => check()}>
        {#if checking.has('all')}<span class="spinner"></span>{:else}<Icon name="refresh" size={13} />{/if}
      </button>
    </div>
    <div class="head"><span>Following</span><button class="btn sm ghost" title="Follow a channel or playlist" onclick={openFollow}><Icon name="plus" size={14} /></button></div>
    <ul class="side">
      {#if channels.length > 1}
        <li><button class="row" class:on={pane.kind === 'list' && pane.id === null} onclick={() => (pane = { kind: 'list', id: null })}><Icon name="list" size={14} /><span class="nm">All channels</span></button></li>
      {/if}
      {#each channels as c (c.id)}
        <li>
          <button class="row" class:on={(pane.kind === 'list' || pane.kind === 'edit') && pane.id === c.id} class:off={!c.enabled} onclick={() => (pane = { kind: 'list', id: c.id })} title={c.error || c.name}>
            <Icon name={c.kind === 'playlist' ? 'list' : 'youtube'} size={14} />
            <span class="nm">{c.name}</span>
            {#if c.error}<span class="dot err" title={c.error}></span>{/if}
            {#if c.downloaded}<span class="n" title="Downloaded from it">{c.downloaded}</span>{/if}
          </button>
        </li>
      {:else}
        <li class="none muted small">Nothing yet</li>
      {/each}
    </ul>
  </aside>

  <section>
    {#if pane.kind === 'follow'}
      <div class="form">
        <h2>Follow a YouTube channel or playlist</h2>
        <p class="muted small">Paste its link: the channel page (youtube.com/@name), one of its videos, or a playlist. New uploads download on their own, through the same video downloader as everything else.</p>
        <label class="lbl">Link<input class="input" bind:value={url} placeholder="youtube.com/@channel" spellcheck="false" onkeydown={(e) => e.key === 'Enter' && url.trim() && !busy && follow()} /></label>
        <div class="pair">
          <label class="lbl">Start with
            <select class="select" bind:value={latest}>
              <option value={0}>Only new uploads from now on</option>
              <option value={1}>Also the latest video</option>
              <option value={3}>Also the latest 3</option>
              <option value={5}>Also the latest 5</option>
            </select>
          </label>
          <label class="lbl">Quality
            <select class="select" bind:value={quality}>
              <option value="settings">As in Settings ({defaultQuality})</option>
              {#each QUALITIES as [v, l] (v)}<option value={v}>{l}</option>{/each}
            </select>
          </label>
        </div>
        <label class="inline"><Switch bind:checked={skipShorts} label="Skip Shorts" /><span>Skip Shorts</span></label>
        <label class="inline"><Switch bind:checked={ownFolder} label="A folder for each channel" /><span>A folder for each channel, inside your Video folder</span></label>
        {#if error}<p class="err small">{error}</p>{/if}
        <div class="acts">
          <span class="grow"></span>
          {#if channels.length}<button class="btn ghost" onclick={() => (pane = { kind: 'list', id: null })}>Cancel</button>{/if}
          <button class="btn primary" disabled={busy || !url.trim()} onclick={follow}>{#if busy}<span class="spinner"></span>Finding it…{:else}Follow{/if}</button>
        </div>
        <p class="faint small">Premieres and live streams download once they've ended. Members-only and private videos are skipped.</p>
      </div>
    {:else if pane.kind === 'edit'}
      {@const id = pane.id}
      <div class="form">
        <h2>{name(id)}</h2>
        <label class="lbl">Name<input class="input" bind:value={eName} /></label>
        <div class="pair">
          <label class="lbl">Quality
            <select class="select" bind:value={eQuality}>
              <option value="settings">As in Settings ({defaultQuality})</option>
              {#each QUALITIES as [v, l] (v)}<option value={v}>{l}</option>{/each}
            </select>
          </label>
          <label class="lbl">Check every
            <select class="select" bind:value={eRefresh}>
              <option value={0}>Hour (default)</option>
              <option value={15}>15 minutes</option>
              <option value={30}>30 minutes</option>
              <option value={180}>3 hours</option>
              <option value={720}>12 hours</option>
              <option value={1440}>Day</option>
            </select>
          </label>
        </div>
        <label class="inline"><Switch bind:checked={eShorts} label="Skip Shorts" /><span>Skip Shorts</span></label>
        <label class="inline"><Switch bind:checked={eFolder} label="Own folder" /><span>A folder for this channel, inside your Video folder</span></label>
        <label class="inline"><Switch bind:checked={eEnabled} label="Check this channel" /><span>Check this channel</span></label>
        <div class="acts">
          <button class="btn ghost danger" onclick={() => remove(id)}><Icon name="trash" size={13} />{confirmRemove ? 'Stop following?' : 'Stop following'}</button>
          <span class="grow"></span>
          <button class="btn ghost" onclick={() => (pane = { kind: 'list', id })}>Cancel</button>
          <button class="btn primary" onclick={() => save(id)}>Save</button>
        </div>
        <p class="faint small">Videos already downloaded stay in Haul when you stop following.</p>
      </div>
    {:else}
      {@const c = current}
      <div class="bar">
        <div class="field"><Icon name="search" size={15} /><input class="input" bind:value={filter} placeholder={c ? `Filter ${c.name}` : 'Filter all channels'} spellcheck="false" /></div>
        {#if c}
          <button class="btn ghost" disabled={checking.has(c.id)} onclick={() => check(c.id)}>{#if checking.has(c.id)}<span class="spinner"></span>{:else}<Icon name="refresh" size={14} />{/if}Check now</button>
          <button class="btn ghost" title="Open on YouTube" onclick={() => api.openLink(c.page)}><Icon name="open" size={14} /></button>
          <button class="btn ghost" title="Channel settings" onclick={() => openEdit(c)}><Icon name="settings" size={14} /></button>
        {/if}
      </div>
      {#if c}
        <p class="muted small status">
          {#if !c.enabled}Paused · {/if}
          {#if c.error}<span class="err">{c.error}</span> · {/if}
          {#if c.lastOk}Checked {when(c.lastOk)}{:else}Not checked yet{/if}
          · every {c.refresh ? (c.refresh >= 60 ? `${c.refresh / 60} h` : `${c.refresh} min`) : 'hour'}
          · {c.quality === 'settings' ? defaultQuality : (QUALITIES.find((q) => q[0] === c.quality)?.[1] ?? c.quality)}
          {#if c.skipShorts} · no Shorts{/if}
          {#if c.waiting} · {c.waiting} waiting for a premiere or stream{/if}
        </p>
      {/if}
      {#if !channels.length}
        <div class="empty"><Icon name="youtube" size={28} /><p>Follow a YouTube channel or playlist, and Haul downloads its new uploads as they come out.</p><button class="btn primary" onclick={openFollow}>Follow a channel</button></div>
      {:else if !shown.length}
        <div class="empty"><Icon name="youtube" size={26} /><p>{filter ? 'Nothing here matches that filter.' : 'No videos seen yet.'}</p></div>
      {:else}
        <ul class="rows">
          {#each shown as v (v.channel + '|' + v.id)}
            <li>
              <span class="ic {v.state || 'new'}"><Icon name={v.state === 'downloaded' ? 'check' : v.state === 'failed' ? 'alert' : v.state === 'waiting' ? 'clock' : v.state === '' ? 'sparkle' : 'video'} size={13} stroke={2.2} /></span>
              <span class="body">
                <span class="name" title={v.title}>{v.title}</span>
                <span class="meta">
                  {#if pane.kind === 'list' && pane.id === null}{name(v.channel)} · {/if}{when(v.date || v.seen)}{#if v.short} · Short{/if}
                  {#if STATE[v.state]} · <span class="st {v.state}">{STATE[v.state]}</span>{/if}
                  {#if v.note && v.note !== 'Short'} · <span title={v.note}>{v.note}</span>{/if}
                </span>
              </span>
              <span class="acts">
                {#if v.state === 'downloaded' && v.item && app.items[v.item]}
                  <button class="chip link-chip" title="Show it in the list" onclick={() => showInList(v.item)}>In Haul</button>
                {:else if v.state === 'waiting'}
                  <span class="chip">Waiting</span>
                {:else}
                  <button class="btn sm" disabled={getting.has(`${v.channel}|${v.id}`)} onclick={() => download(v)}><Icon name="download" size={13} />Download</button>
                {/if}
              </span>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </section>
</div>

<style>
  .chan { flex: 1; min-height: 0; display: grid; grid-template-columns: 250px 1fr; overflow: hidden; }
  aside { border-right: 1px solid var(--line); padding: 12px 10px; overflow: auto; display: flex; flex-direction: column; gap: 6px; }
  section { min-width: 0; min-height: 0; display: flex; flex-direction: column; gap: 10px; padding: 12px 16px 16px; overflow: hidden; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 0 4px 6px; border-bottom: 1px solid var(--line); }
  .auto, .inline { display: flex; align-items: center; gap: 8px; font-size: 13px; cursor: pointer; }
  .head { display: flex; align-items: center; justify-content: space-between; margin-top: 8px; padding: 0 4px; font-size: 11px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.04em; color: var(--text-3); }
  .side { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 2px; }
  .side .none { padding: 4px 8px; }
  .row { width: 100%; display: flex; align-items: center; gap: 8px; padding: 6px 8px; border: 0; border-radius: 8px; background: none; color: var(--text-2); font: inherit; font-size: 13px; text-align: left; cursor: pointer; }
  .row:hover { background: var(--surface-strong); }
  .row.on { background: color-mix(in srgb, var(--accent) 16%, transparent); color: var(--text); }
  .row.off .nm { opacity: 0.55; }
  .nm { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .n { font-size: 11px; color: var(--text-3); }
  .dot { width: 7px; height: 7px; border-radius: 50%; }
  .dot.err { background: var(--danger); }
  .bar { display: flex; gap: 8px; }
  .field { flex: 1; display: flex; align-items: center; gap: 8px; padding: 0 10px; border: 1px solid var(--line); border-radius: 9px; background: var(--surface); color: var(--text-3); }
  .field .input { border: 0; background: none; padding-left: 0; flex: 1; box-shadow: none; }
  .status { margin: 0; }
  .rows { list-style: none; margin: 0; padding: 0; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  .rows li { display: grid; grid-template-columns: 24px 1fr auto; gap: 10px; align-items: center; padding: 7px 12px; border-bottom: 1px solid var(--line); }
  .rows li:last-child { border-bottom: 0; }
  .rows li:hover { background: var(--surface-strong); }
  .body { min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .ic { width: 22px; height: 22px; border-radius: 6px; display: grid; place-items: center; background: var(--surface-strong); color: var(--text-3); }
  .ic.downloaded { background: color-mix(in srgb, var(--ok) 20%, transparent); color: var(--ok); }
  .ic.failed { background: color-mix(in srgb, var(--danger) 20%, transparent); color: var(--danger); }
  .ic.new, .ic.waiting { color: var(--accent); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; font-size: 13px; }
  .meta { font-size: 12px; color: var(--text-3); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .st.downloaded { color: var(--ok); }
  .st.failed, .err { color: var(--danger); }
  .acts { display: flex; align-items: center; gap: 6px; }
  .grow { flex: 1; }
  .danger { color: var(--text-3); }
  .danger:hover { color: var(--danger); }
  .chip { font-size: 11px; padding: 3px 8px; border-radius: 99px; background: var(--surface-strong); color: var(--text-2); border: 1px solid transparent; }
  .link-chip { cursor: pointer; font-family: inherit; }
  .link-chip:hover { color: var(--text); border-color: var(--line); }
  .empty { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; color: var(--text-3); text-align: center; }
  .empty p { margin: 0; max-width: 420px; }
  .form { display: flex; flex-direction: column; gap: 10px; max-width: 620px; overflow: auto; }
  .form h2 { margin: 0; font-size: 16px; }
  .form p { margin: 0; }
  .lbl { display: flex; flex-direction: column; gap: 4px; font-size: 12px; color: var(--text-2); flex: 1; min-width: 0; }
  .pair { display: flex; gap: 12px; align-items: flex-end; flex-wrap: wrap; }
</style>
