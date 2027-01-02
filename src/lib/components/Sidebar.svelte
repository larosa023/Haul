<script lang="ts">
  import Icon from './Icon.svelte';
  import { history, app, ui, counts, saveSettings, type Filter } from '../state.svelte';
  import { speed, categoryCounts, CATEGORY_ICON } from '../format.js';
  import SpeedGraph from './SpeedGraph.svelte';

  const FILTERS: { id: Filter; label: string; icon: string }[] = [
    { id: 'all', label: 'All', icon: 'all' },
    { id: 'downloading', label: 'Downloading', icon: 'download' },
    { id: 'seeding', label: 'Seeding', icon: 'seed' },
    { id: 'completed', label: 'Completed', icon: 'done' },
    { id: 'paused', label: 'Paused', icon: 'pause' },
    { id: 'errors', label: 'Errors', icon: 'alert' },
  ];

  const c = $derived(counts());
  // Drop into tray (from the animation hub): the Downloading icon drops in when a new
  // download starts.
  let drops = $state(0);
  let lastDownloading = -1; // not at start-up
  $effect(() => {
    const n = c.downloading;
    if (lastDownloading >= 0 && n > lastDownloading) drops++;
    lastDownloading = n;
  });
  // Autosort's categories, for the ones in the list.
  const cats = $derived(categoryCounts(app.order.map((id) => app.items[id])));
  const t = $derived(app.totals);
  const alt = $derived(!!app.settings?.altEnabled);
</script>

<aside class="sidebar">
  <div class="brand" data-tauri-drag-region>
    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
      <path d="M12 3.5v9M8.2 9l3.8 3.8L15.8 9" fill="none" stroke="var(--accent)" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" />
      <path d="M5 14v3.2A1.8 1.8 0 0 0 6.8 19h10.4a1.8 1.8 0 0 0 1.8-1.8V14" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" />
    </svg>
    <span data-tauri-drag-region>Haul</span>
  </div>

  <button class="btn primary new" onclick={() => { ui.view = 'list'; ui.dialog = { kind: 'add' }; }} title="New download (Ctrl+N)">
    <Icon name="plus" size={16} stroke={2.2} />New download
  </button>

  <nav>
    {#each FILTERS as f (f.id)}
      <button
        class="filter"
        class:on={ui.view === 'list' && ui.filter === f.id}
        class:err={f.id === 'errors' && c.errors > 0}
        onclick={() => { ui.view = 'list'; ui.filter = f.id; }}
      >
        {#if f.id === 'downloading'}
          {#key drops}<span class="ico" class:drop={drops > 0}><Icon name={f.icon} size={17} /></span>{/key}
        {:else}
          <Icon name={f.icon} size={17} />
        {/if}
        <span class="label">{f.label}</span>
        {#if c[f.id]}<span class="count">{c[f.id]}</span>{/if}
      </button>
    {/each}
  </nav>

  {#if cats.length > 1}
    <nav class="cats" aria-label="Categories">
      <div class="navhead">Categories</div>
      {#each cats as k (k.name)}
        <button class="filter" class:on={ui.view === 'list' && ui.filter === `cat:${k.name}`} onclick={() => { ui.view = 'list'; ui.filter = `cat:${k.name}`; }}>
          <Icon name={(CATEGORY_ICON as Record<string, string>)[k.name] ?? 'folder'} size={17} />
          <span class="label">{k.name}</span>
          <span class="count">{k.count}</span>
        </button>
      {/each}
    </nav>
  {/if}

  <nav class="more">
    <button class="filter" class:on={ui.view === 'search'} onclick={() => (ui.view = 'search')} title="Search torrents (Ctrl+K)">
      <Icon name="search" size={17} />
      <span class="label">Search</span>
    </button>
    <button class="filter" class:on={ui.view === 'feeds'} onclick={() => (ui.view = 'feeds')} title="RSS feeds and auto-download rules">
      <Icon name="rss" size={17} />
      <span class="label">Feeds</span>
    </button>
    <button class="filter" class:on={ui.view === 'channels'} onclick={() => (ui.view = 'channels')} title="YouTube channels whose new uploads download on their own">
      <Icon name="youtube" size={17} />
      <span class="label">Channels</span>
    </button>
    {#if app.settings?.debridEnabled}
      <button class="filter" class:on={ui.view === 'cloud'} onclick={() => (ui.view = 'cloud')} title="What's already in your debrid account">
        <Icon name="cloud" size={17} />
        <span class="label">Cloud</span>
      </button>
    {/if}
    <button class="filter" class:on={ui.view === 'storage'} onclick={() => (ui.view = 'storage')} title="Your drives, what takes the space, and what's safe to clean">
      <Icon name="hdd" size={17} />
      <span class="label">Storage</span>
    </button>
  </nav>

  <div class="spacer" data-tauri-drag-region></div>

  {#if t?.engine && !t.engine.running && t.engine.error}
    <div class="engine" title={t.engine.error}><Icon name="shield" size={15} /><span>{t.engine.adapterDown ? 'Torrents stopped: adapter down' : 'Torrents unavailable'}</span></div>
  {/if}

  <div class="speeds">
    {#if history.total.some((v) => v > 0)}<div class="spark"><SpeedGraph data={history.total} height={40} dot={false} /></div>{/if}
    <div class="sps">
      <div class="sp" title="Download speed"><Icon name="download" size={14} /><span>{speed(t?.down ?? 0) || '0 B/s'}</span></div>
      <div class="sp" title="Upload speed"><Icon name="upload" size={14} /><span>{speed(t?.up ?? 0) || '0 B/s'}</span></div>
    </div>
    <button
      class="icon-btn alt"
      class:on={alt || t?.alt}
      title={t?.alt && !alt ? 'Scheduled speed limit is on' : alt ? 'Speed limit on (click for full speed)' : 'Limit speed'}
      onclick={() => saveSettings({ altEnabled: !alt })}
    ><Icon name="turtle" size={17} /></button>
  </div>

  <button class="filter settings" class:on={ui.view === 'settings'} onclick={() => (ui.view = ui.view === 'settings' ? 'list' : 'settings')} title="Settings (Ctrl+,)">
    <Icon name="settings" size={17} /><span class="label">Settings</span>
    {#if app.update?.status === 'ready' || app.update?.status === 'available'}<span class="dot"></span>{/if}
  </button>
</aside>

<style>
  .sidebar {
    width: 216px; flex-shrink: 0; display: flex; flex-direction: column; gap: 2px; padding: 0 10px 10px;
    background: var(--sidebar); border-right: 1px solid var(--line);
  }
  .brand { height: 48px; display: flex; align-items: center; gap: 9px; padding: 0 8px; font: 700 15px var(--font-display); letter-spacing: 0.01em; }
  .brand svg { flex-shrink: 0; pointer-events: none; }
  .new { margin: 2px 0 12px; height: 36px; width: 100%; justify-content: flex-start; padding: 0 12px; }
  nav { display: flex; flex-direction: column; gap: 1px; }
  nav.more { margin-top: 10px; padding-top: 10px; border-top: 1px solid var(--line); }
  nav.cats { margin-top: 10px; padding-top: 8px; border-top: 1px solid var(--line); min-height: 0; overflow-y: auto; flex: 0 1 auto; scrollbar-width: thin; }
  nav.cats .filter { height: 30px; flex-shrink: 0; }
  .navhead { padding: 0 10px 4px; font-size: 11px; font-weight: 600; letter-spacing: 0.04em; text-transform: uppercase; color: var(--text-3, var(--text-2)); opacity: 0.8; }
  .filter {
    position: relative; display: flex; align-items: center; gap: 11px; height: 36px; padding: 0 10px; border: 0; border-radius: 6px;
    background: none; color: var(--text-2); cursor: pointer; text-align: left; font-weight: 500;
  }
  .filter:hover { background: var(--surface-hover); color: var(--text); }
  .filter.on { background: var(--surface); color: var(--text); }
  .filter.on::before { content: ''; position: absolute; left: 0; top: 10px; bottom: 10px; width: 3px; border-radius: 3px; background: var(--accent); }
  .filter.on :global(svg) { color: var(--accent); }
  .filter.err .count { background: color-mix(in srgb, var(--danger) 22%, transparent); color: var(--danger); }
  .label { flex: 1; }
  .count { font-size: 11.5px; font-weight: 600; min-width: 22px; text-align: center; padding: 1px 6px; border-radius: 9px; background: var(--surface-strong); color: var(--text-2); }
  .spacer { flex: 1; }
  .engine { display: flex; gap: 7px; align-items: center; font-size: 12px; color: var(--warn); padding: 6px 10px; }
  .speeds { position: relative; display: flex; align-items: center; gap: 10px; padding: 8px 4px 8px 10px; border-top: 1px solid var(--line); margin-top: 4px; }
  .spark { position: absolute; left: 0; right: 0; bottom: 0; opacity: 0.35; pointer-events: none; }
  .sps, .alt { position: relative; }
  .sps { flex: 1; display: flex; flex-direction: column; gap: 3px; min-width: 0; }
  .sp { display: flex; align-items: center; gap: 7px; font-size: 12px; color: var(--text-2); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .sp :global(svg) { flex-shrink: 0; }
  .alt { width: 30px; height: 30px; }
  .settings .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--accent); }
  .ico { display: inline-flex; }
  @media (prefers-reduced-motion: no-preference) {
    .ico.drop { animation: drop 900ms cubic-bezier(0.3, 0.7, 0.4, 1) both; }
  }
  @keyframes drop {
    0% { transform: translateY(-9px); opacity: 0; }
    40% { transform: translateY(2px); opacity: 1; }
    55% { transform: translateY(0) scaleY(0.88); }
    70% { transform: scaleY(1.04); }
    100% { transform: none; }
  }
</style>
