<script lang="ts">
  // The debrid cloud library: everything already in the account, ready to download again
  // without searching for it. Removing a download from Haul leaves it here.
  import { onMount } from 'svelte';
  import Icon from '../lib/components/Icon.svelte';
  import { api, type CloudItem, type LinkItem } from '../lib/api';
  import { app, ui, toast, errorText } from '../lib/state.svelte';
  import { bytes, debridName, categoryCounts } from '../lib/format.js';

  let list = $state<CloudItem[] | null>(null);
  let error = $state('');
  let busy = $state(false);
  let filter = $state('');
  let confirm = $state<string | null>(null);
  let getting = $state(new Set<string>());
  const s = $derived(app.settings!);
  const svc = $derived(debridName(s.debridService));
  // Torrents in the account, or (Real-Debrid) the file links it made: its "My Downloads".
  let mode = $state<'torrents' | 'links'>('torrents');
  const hasLinks = $derived(s.debridService === 'realdebrid');
  let links = $state<LinkItem[] | null>(null);
  let linksError = $state('');
  async function loadLinks() {
    busy = true;
    linksError = '';
    try {
      links = await api.debridLinks();
    } catch (e) {
      linksError = errorText(e);
    } finally {
      busy = false;
    }
  }
  function setMode(m: 'torrents' | 'links') {
    mode = m;
    cat = '';
    if (m === 'links' && links === null) void loadLinks();
  }
  const linkInHaul = $derived(new Set(Object.values(app.items).flatMap((i) => [i.source, i.debridLink]).filter(Boolean)));
  const shownLinks = $derived((links ?? []).filter((l) => (!cat || l.category === cat) && (!filter.trim() || l.name.toLowerCase().includes(filter.trim().toLowerCase()))));
  async function getLink(l: LinkItem) {
    getting = new Set([...getting, l.id]);
    try {
      await api.debridLinksGet([{ name: l.name, url: l.url, link: l.link, size: l.size }]);
      toast(`Downloading ${l.name}`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }
  async function getAllShown() {
    const todo = shownLinks.filter((l) => !linkInHaul.has(l.url) && !linkInHaul.has(l.link) && !getting.has(l.id));
    if (!todo.length) return;
    getting = new Set([...getting, ...todo.map((l) => l.id)]);
    try {
      await api.debridLinksGet(todo.map((l) => ({ name: l.name, url: l.url, link: l.link, size: l.size })));
      toast(`Downloading ${todo.length} file${todo.length === 1 ? '' : 's'}`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }
  async function delLink(l: LinkItem) {
    if (confirm !== l.id) {
      confirm = l.id;
      return;
    }
    confirm = null;
    try {
      await api.debridLinkDelete(l.id);
      links = (links ?? []).filter((x) => x.id !== l.id);
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }

  // Autosort's categories (from each name), as tabs.
  let cat = $state('');
  const cats = $derived(categoryCounts(mode === 'links' ? (links ?? []) : (list ?? [])));
  const shown = $derived((list ?? []).filter((c) => (!cat || c.category === cat) && (!filter.trim() || c.name.toLowerCase().includes(filter.trim().toLowerCase()))));
  const inHaul = $derived(new Set(Object.values(app.items).map((i) => i.debridId).filter(Boolean)));
  // In Haul but kept in the cloud only: offered as Download to this PC.
  const cloudOnly = $derived(new Map(Object.values(app.items).filter((i) => i.cloudOnly && i.debridId).map((i) => [i.debridId, i.id])));
  async function toPc(c: CloudItem) {
    const id = cloudOnly.get(c.id);
    if (id == null) return;
    try {
      await api.debridDownloadToPc(id);
      toast(c.status === 'ready' ? `Downloading ${c.name}` : `${c.name} downloads to this PC as soon as ${svc} has it`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }

  async function load() {
    busy = true;
    error = '';
    try {
      list = await api.debridLibrary();
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }
  onMount(load);

  async function get(c: CloudItem) {
    getting = new Set([...getting, c.id]);
    try {
      await api.debridLibraryGet([{ id: c.id, name: c.name, size: c.size, hash: c.hash }]);
      toast(`Downloading ${c.name}`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }
  async function del(c: CloudItem) {
    if (confirm !== c.id) {
      confirm = c.id;
      return;
    }
    confirm = null;
    await api.debridLibraryDelete(c.id);
    list = (list ?? []).filter((x) => x.id !== c.id);
    toast(`Removed from ${svc}`, 'success');
  }
  function when(t: number) {
    if (!t) return '';
    const days = Math.floor((Date.now() / 1000 - t) / 86400);
    return days <= 0 ? 'today' : days === 1 ? 'yesterday' : days < 30 ? `${days} days ago` : new Date(t * 1000).toLocaleDateString();
  }
  const LABEL: Record<string, string> = { ready: 'Ready', working: 'Downloading', queued: 'Queued', error: 'Failed' };
</script>

<div class="cloud">
  <div class="bar">
    {#if hasLinks && s.debridEnabled}
      <div class="seg" role="tablist" aria-label="What to show">
        <button role="tab" class:on={mode === 'torrents'} onclick={() => setMode('torrents')} title="Torrents in your {svc} account">Torrents</button>
        <button role="tab" class:on={mode === 'links'} onclick={() => setMode('links')} title="Every file link {svc} made for you (its My Downloads page)">Links</button>
      </div>
    {/if}
    <div class="field"><Icon name="search" size={15} /><input class="input" bind:value={filter} placeholder={mode === 'links' ? `Filter your ${svc} links` : `Filter your ${svc} library`} spellcheck="false" /></div>
    <button class="btn ghost" disabled={busy} onclick={() => (mode === 'links' ? loadLinks() : load())}>{#if busy}<span class="spinner"></span>{:else}<Icon name="refresh" size={14} />{/if}Refresh</button>
  </div>
  {#if !s.debridEnabled}
    <div class="empty"><Icon name="cloud" size={28} /><p>Connect Real-Debrid, AllDebrid, Premiumize or TorBox in Settings › Debrid to see what's in your account.</p><button class="btn" onclick={() => { ui.view = 'settings'; ui.settingsTab = 'debrid'; }}>Open Debrid settings</button></div>
  {:else if mode === 'links'}
    {#if linksError}
      <div class="empty"><Icon name="alert" size={26} /><p>{linksError}</p><button class="btn" onclick={loadLinks}>Try again</button></div>
    {:else if links === null}
      <div class="empty"><span class="spinner"></span><p>Loading your {svc} links…</p></div>
    {:else if !links.length}
      <div class="empty"><Icon name="link" size={28} /><p>No links yet. Every file {svc} unlocks for you (from a hoster or a torrent) shows up here.</p></div>
    {:else}
      {#if cats.length > 1}
        <div class="tabs" role="tablist">
          <button role="tab" class:on={!cat} onclick={() => (cat = '')}>All <span class="n">{links.length}</span></button>
          {#each cats as k (k.name)}<button role="tab" class:on={cat === k.name} onclick={() => (cat = k.name)}>{k.name} <span class="n">{k.count}</span></button>{/each}
        </div>
      {/if}
      <div class="lhead">
        <p class="muted small count">{shownLinks.length} of {links.length} links {svc} made for you · the same list as its My Downloads page</p>
        {#if shownLinks.length > 1}<button class="btn sm" onclick={getAllShown}><Icon name="download" size={13} />Download all {shownLinks.length}</button>{/if}
      </div>
      <ul class="rows">
        {#each shownLinks as l (l.id)}
          <li>
            <span class="ic"><Icon name="link" size={14} stroke={2.2} /></span>
            <span class="name" title={l.name}>{l.name}</span>
            <span class="meta">{[l.size ? bytes(l.size) : '', l.category, l.generated ? when(l.generated) : ''].filter(Boolean).join(' · ')}</span>
            <span class="acts">
              <button class="btn sm ghost danger" title="Remove it from this list (on {svc} too)" onclick={() => delLink(l)}>{confirm === l.id ? 'Remove?' : ''}<Icon name="trash" size={13} /></button>
              {#if linkInHaul.has(l.url) || linkInHaul.has(l.link) || getting.has(l.id)}
                <span class="chip">In Haul</span>
              {:else}
                <button class="btn sm primary" onclick={() => getLink(l)}><Icon name="download" size={13} />Download</button>
              {/if}
            </span>
          </li>
        {/each}
      </ul>
    {/if}
  {:else if error}
    <div class="empty"><Icon name="alert" size={26} /><p>{error}</p><button class="btn" onclick={load}>Try again</button></div>
  {:else if list === null}
    <div class="empty"><span class="spinner"></span><p>Loading your {svc} library…</p></div>
  {:else if !list.length}
    <div class="empty"><Icon name="cloud" size={28} /><p>Nothing in your {svc} account yet. Torrents you download through it show up here.</p></div>
  {:else}
    {#if cats.length > 1}
      <div class="tabs" role="tablist">
        <button role="tab" class:on={!cat} onclick={() => (cat = '')}>All <span class="n">{list.length}</span></button>
        {#each cats as k (k.name)}<button role="tab" class:on={cat === k.name} onclick={() => (cat = k.name)}>{k.name} <span class="n">{k.count}</span></button>{/each}
      </div>
    {/if}
    <p class="muted small count">{shown.length} of {list.length} in your {svc} account · downloading from here keeps them in the account</p>
    <ul class="rows">
      {#each shown as c (c.id)}
        <li>
          <span class="ic {c.status}"><Icon name={c.status === 'ready' ? 'check' : c.status === 'error' ? 'alert' : 'cloud'} size={14} stroke={2.2} /></span>
          <span class="name" title={c.name}>{c.name || c.id}</span>
          <span class="meta">
            {#if c.size}{bytes(c.size)} · {/if}
            <span class="st {c.status}">{LABEL[c.status] ?? c.status}{c.status === 'working' && c.progress ? ` ${c.progress.toFixed(0)}%` : ''}</span>
            {#if c.added} · {when(c.added)}{/if}
          </span>
          <span class="acts">
            <button class="btn sm ghost danger" title="Delete it from your {svc} account" onclick={() => del(c)}>{confirm === c.id ? 'Delete?' : ''}<Icon name="trash" size={13} /></button>
            {#if cloudOnly.has(c.id)}
              <button class="btn sm primary" disabled={c.status === 'error'} title="It's in Haul as cloud-only: bring it to this PC" onclick={() => toPc(c)}><Icon name="download" size={13} />Download to this PC</button>
            {:else if inHaul.has(c.id) || getting.has(c.id)}
              <span class="chip">In Haul</span>
            {:else}
              <button class="btn sm primary" disabled={c.status === 'error'} onclick={() => get(c)}><Icon name="download" size={13} />Download</button>
            {/if}
          </span>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .cloud { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 10px; padding: 12px 16px 16px; overflow: hidden; }
  .bar { display: flex; gap: 8px; }
  .field { flex: 1; display: flex; align-items: center; gap: 8px; padding: 0 10px; border: 1px solid var(--line); border-radius: 9px; background: var(--surface); color: var(--text-3); }
  .field .input { border: 0; background: none; padding-left: 0; flex: 1; box-shadow: none; }
  .count { margin: 0; }
  .rows { list-style: none; margin: 0; padding: 0; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  .rows li { display: grid; grid-template-columns: 24px 1fr auto auto; gap: 10px; align-items: center; padding: 8px 12px; border-bottom: 1px solid var(--line); }
  .rows li:last-child { border-bottom: 0; }
  .rows li:hover { background: var(--surface-strong); }
  .ic { width: 22px; height: 22px; border-radius: 6px; display: grid; place-items: center; background: var(--surface-strong); color: var(--text-2); }
  .ic.ready { background: color-mix(in srgb, var(--ok) 20%, transparent); color: var(--ok); }
  .ic.error { background: color-mix(in srgb, var(--danger) 20%, transparent); color: var(--danger); }
  .ic.working { color: var(--accent); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; font-size: 13px; }
  .meta { font-size: 12px; color: var(--text-3); white-space: nowrap; }
  .st.ready { color: var(--ok); }
  .st.error { color: var(--danger); }
  .st.working { color: var(--accent); }
  .acts { display: flex; align-items: center; gap: 6px; }
  .danger { color: var(--text-3); }
  .danger:hover { color: var(--danger); }
  .chip { font-size: 11px; padding: 3px 8px; border-radius: 99px; background: var(--surface-strong); color: var(--text-2); }
  .empty { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; color: var(--text-3); text-align: center; }
  .empty p { margin: 0; max-width: 420px; }
  .tabs { display: flex; flex-wrap: wrap; gap: 6px; margin: 2px 0 10px; }
  .tabs button { height: 28px; padding: 0 11px; border-radius: 14px; border: 1px solid var(--line); background: none; color: var(--text-2); cursor: pointer; font-weight: 500; }
  .tabs button:hover { color: var(--text); background: var(--surface-hover); }
  .tabs button.on { background: var(--accent); border-color: var(--accent); color: var(--on-accent, #fff); }
  .tabs .n { opacity: 0.7; font-variant-numeric: tabular-nums; margin-left: 2px; }
  .seg { display: flex; padding: 3px; gap: 2px; border: 1px solid var(--line); border-radius: 9px; background: var(--surface); }
  .seg button { height: 28px; padding: 0 12px; border: 0; border-radius: 6px; background: none; color: var(--text-2); cursor: pointer; font-weight: 500; }
  .seg button.on { background: var(--surface-strong); color: var(--text); }
  .lhead { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
</style>
