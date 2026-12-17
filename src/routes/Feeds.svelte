<script lang="ts">
  // RSS feeds and auto-download rules: Haul checks each feed on its own schedule and adds new
  // items that match a rule (like qBittorrent's RSS downloader).
  import { onMount, onDestroy } from 'svelte';
  import Icon from '../lib/components/Icon.svelte';
  import Switch from '../lib/components/Switch.svelte';
  import { api, on, type RssView, type RssArticle, type RssRule, type RssFeedView, type RssPreview } from '../lib/api';
  import { app, toast, errorText } from '../lib/state.svelte';
  import { bytes, debridName } from '../lib/format.js';

  type Pane = { kind: 'feed'; id: number | null } | { kind: 'rule'; id: number } | { kind: 'add' } | { kind: 'editFeed'; id: number };

  let view = $state<RssView | null>(null);
  let pane = $state<Pane>({ kind: 'feed', id: null });
  let articles = $state<RssArticle[]>([]);
  let filter = $state('');
  let refreshing = $state<Set<number | 'all'>>(new Set());
  let getting = $state<Set<string>>(new Set());

  // Add / edit feed form.
  let fUrl = $state('');
  let fName = $state('');
  let fRefresh = $state(0);
  let fEnabled = $state(true);
  let fBusy = $state(false);
  let fError = $state('');

  // Rule editor.
  let draft = $state<RssRule | null>(null);
  let saved = $state('');
  let ruleError = $state('');
  let preview = $state<RssPreview | null>(null);
  let previewing = $state(false);
  let confirmDelete = $state(false);
  let showHelp = $state(false);

  const s = $derived(app.settings!);
  const feeds = $derived(view?.feeds ?? []);
  const rules = $derived(view?.rules ?? []);
  const categories = $derived([...new Set([...Object.keys(s?.folders ?? {}), ...(s?.rules ?? []).map((r) => r.category)])].filter(Boolean).sort());
  const dirty = $derived(!!draft && JSON.stringify(draft) !== saved);
  const feedName = (id: number) => feeds.find((f) => f.id === id)?.name ?? '';
  const shown = $derived(articles.filter((a) => !filter.trim() || a.title.toLowerCase().includes(filter.trim().toLowerCase())));
  const currentFeed = $derived(pane.kind === 'feed' && pane.id !== null ? (feeds.find((x) => x.id === (pane as { id: number }).id) ?? null) : null);
  const newHits = $derived(preview?.hits.filter((h) => h.verdict === 'new') ?? []);

  const blank = (): RssRule => ({
    id: 0, name: '', enabled: true, feeds: [], must: '', mustNot: '', regex: false, episodes: '', smart: true,
    minSizeMb: 0, maxSizeMb: 0, category: '', folder: '', debrid: 'settings', paused: false, lastMatch: 0, matched: 0,
  });

  async function loadArticles() {
    if (pane.kind !== 'feed') return;
    try {
      articles = await api.rssArticles(pane.id ?? undefined);
    } catch {
      articles = [];
    }
  }

  let unlisten: (() => void) | null = null;
  let reloadTimer: ReturnType<typeof setTimeout> | undefined;
  onMount(async () => {
    view = await api.rssGet();
    if (!view.feeds.length) openAdd();
    else await loadArticles();
    unlisten = await on<RssView>('rss', (v) => {
      view = v;
      clearTimeout(reloadTimer);
      reloadTimer = setTimeout(() => {
        void loadArticles();
        if (pane.kind === 'rule') schedulePreview();
      }, 300);
    });
  });
  onDestroy(() => {
    unlisten?.();
    clearTimeout(reloadTimer);
    clearTimeout(previewTimer);
  });

  function showFeed(id: number | null) {
    pane = { kind: 'feed', id };
    articles = [];
    void loadArticles();
  }
  function openAdd() {
    pane = { kind: 'add' };
    fUrl = '';
    fName = '';
    fRefresh = 0;
    fError = '';
  }
  function openEditFeed(f: RssFeedView) {
    pane = { kind: 'editFeed', id: f.id };
    fUrl = f.url;
    fName = f.name;
    fRefresh = f.refresh;
    fEnabled = f.enabled;
    fError = '';
    confirmDelete = false;
  }
  function openRule(r: RssRule | null) {
    const rule = r ? { ...r, feeds: [...r.feeds] } : blank();
    draft = rule;
    saved = r ? JSON.stringify(rule) : '';
    ruleError = '';
    preview = null;
    confirmDelete = false;
    pane = { kind: 'rule', id: rule.id };
    schedulePreview();
  }

  async function addFeed() {
    fBusy = true;
    fError = '';
    try {
      view = await api.rssAddFeed(fUrl.trim(), fName.trim() || undefined, fRefresh || undefined);
      const f = view.feeds[view.feeds.length - 1];
      toast(`Added ${f?.name || 'the feed'}. New items that match a rule will download.`, 'success');
      showFeed(f?.id ?? null);
    } catch (e) {
      fError = errorText(e);
    } finally {
      fBusy = false;
    }
  }
  async function saveFeed(id: number) {
    const f = feeds.find((x) => x.id === id);
    if (!f) return;
    fBusy = true;
    fError = '';
    try {
      view = await api.rssEditFeed({ ...f, url: fUrl.trim(), name: fName.trim(), refresh: fRefresh, enabled: fEnabled });
      showFeed(id);
    } catch (e) {
      fError = errorText(e);
    } finally {
      fBusy = false;
    }
  }
  async function removeFeed(id: number) {
    if (!confirmDelete) {
      confirmDelete = true;
      return;
    }
    view = await api.rssRemoveFeed(id);
    confirmDelete = false;
    showFeed(null);
  }
  async function toggleFeed(f: RssFeedView, enabled: boolean) {
    view = await api.rssEditFeed({ ...f, enabled });
  }
  async function refresh(id?: number) {
    const key = id ?? 'all';
    refreshing = new Set([...refreshing, key]);
    try {
      view = await api.rssRefresh(id);
      await loadArticles();
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      refreshing = new Set([...refreshing].filter((k) => k !== key));
    }
  }

  async function download(a: RssArticle, rule?: number) {
    const k = `${a.feed}|${a.key}`;
    getting = new Set([...getting, k]);
    try {
      await api.rssDownload(a.feed, a.key, rule);
      toast(`Downloading ${a.title}`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      getting = new Set([...getting].filter((x) => x !== k));
    }
  }

  // Rule editing.
  let previewTimer: ReturnType<typeof setTimeout> | undefined;
  function schedulePreview() {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(runPreview, 250);
  }
  async function runPreview() {
    if (!draft) return;
    previewing = true;
    try {
      preview = await api.rssPreview($state.snapshot(draft));
      ruleError = '';
    } catch (e) {
      ruleError = errorText(e);
      preview = null;
    } finally {
      previewing = false;
    }
  }
  function changed() {
    schedulePreview();
  }
  async function saveRule(): Promise<number | null> {
    if (!draft) return null;
    try {
      const before = new Set(rules.map((r) => r.id));
      view = await api.rssSaveRule($state.snapshot(draft));
      const r = draft.id ? view.rules.find((x) => x.id === draft!.id) : view.rules.find((x) => !before.has(x.id));
      if (r) {
        draft = { ...r, feeds: [...r.feeds] };
        saved = JSON.stringify(draft);
        pane = { kind: 'rule', id: r.id };
      }
      ruleError = '';
      schedulePreview();
      return r?.id ?? null;
    } catch (e) {
      ruleError = errorText(e);
      return null;
    }
  }
  async function removeRule() {
    if (!draft) return;
    if (!draft.id) {
      showFeed(null);
      return;
    }
    if (!confirmDelete) {
      confirmDelete = true;
      return;
    }
    view = await api.rssRemoveRule(draft.id);
    draft = null;
    showFeed(null);
  }
  async function toggleRule(r: RssRule, enabled: boolean) {
    view = await api.rssSaveRule({ ...r, enabled });
    if (draft?.id === r.id) {
      draft.enabled = enabled;
      saved = JSON.stringify(draft);
    }
  }
  async function forgetEpisodes() {
    if (!draft?.id) return;
    view = await api.rssForgetEpisodes(draft.id);
    toast('This rule can download those episodes again', 'success');
    schedulePreview();
  }
  async function downloadMatches() {
    let id = draft?.id || null;
    if (!id || dirty) id = await saveRule();
    if (!id) return;
    const list = newHits.slice(0, 50);
    for (const h of list) await download(h.article, id);
    schedulePreview();
  }
  function toggleRuleFeed(id: number) {
    if (!draft) return;
    draft.feeds = draft.feeds.includes(id) ? draft.feeds.filter((f) => f !== id) : [...draft.feeds, id];
    changed();
  }
  async function browse() {
    if (!draft) return;
    const { open } = await import('@tauri-apps/plugin-dialog');
    const p = await open({ directory: true, defaultPath: draft.folder || s.downloadDir });
    if (typeof p === 'string') {
      draft.folder = p;
      changed();
    }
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
  const STATE: Record<string, string> = { downloaded: 'Downloaded', skipped: 'Skipped', failed: 'Failed', old: 'Already there', seen: '', '': 'New' };
  const VERDICT: Record<string, string> = { new: 'Would download', downloaded: 'In Haul', duplicate: 'Duplicate' };
</script>

<div class="feeds">
  <aside>
    <div class="top">
      <label class="auto" title="When off, feeds are still checked but nothing downloads on its own">
        <Switch checked={view?.enabled ?? true} label="Auto-download" onchange={async (v) => (view = await api.rssSetEnabled(v))} />
        <span>Auto-download</span>
      </label>
      <button class="btn sm ghost" title="Check every feed now" disabled={refreshing.has('all') || !feeds.length} onclick={() => refresh()}>
        {#if refreshing.has('all')}<span class="spinner"></span>{:else}<Icon name="refresh" size={13} />{/if}
      </button>
    </div>

    <div class="head"><span>Feeds</span><button class="btn sm ghost" title="Add a feed" onclick={openAdd}><Icon name="plus" size={14} /></button></div>
    <ul class="side">
      {#if feeds.length > 1}
        <li><button class="row" class:on={pane.kind === 'feed' && pane.id === null} onclick={() => showFeed(null)}><Icon name="list" size={14} /><span class="nm">All feeds</span></button></li>
      {/if}
      {#each feeds as f (f.id)}
        <li>
          <button class="row" class:on={(pane.kind === 'feed' || pane.kind === 'editFeed') && pane.id === f.id} class:off={!f.enabled} onclick={() => showFeed(f.id)} title={f.error || f.url}>
            <Icon name="rss" size={14} />
            <span class="nm">{f.name || 'Feed'}</span>
            {#if f.error}<span class="dot err" title={f.error}></span>{/if}
            <span class="n">{f.count}</span>
          </button>
        </li>
      {:else}
        <li class="none muted small">No feeds yet</li>
      {/each}
    </ul>

    <div class="head"><span>Download rules</span><button class="btn sm ghost" title="Add a rule" onclick={() => openRule(null)}><Icon name="plus" size={14} /></button></div>
    <ul class="side">
      {#each rules as r (r.id)}
        <li>
          <div class="row rule" class:on={pane.kind === 'rule' && pane.id === r.id} class:off={!r.enabled}>
            <button class="pick" onclick={() => openRule(r)} title={r.must || 'Matches everything'}>
              <span class="nm">{r.name}</span>
              {#if r.matched}<span class="n" title="Downloaded by this rule">{r.matched}</span>{/if}
            </button>
            <Switch checked={r.enabled} label="Rule on" onchange={(v) => toggleRule(r, v)} />
          </div>
        </li>
      {:else}
        <li class="none muted small">No rules yet. A rule picks what to download.</li>
      {/each}
    </ul>
  </aside>

  <section>
    {#if pane.kind === 'add' || pane.kind === 'editFeed'}
      {@const editing = pane.kind === 'editFeed' ? pane.id : null}
      <div class="form">
        <h2>{editing ? 'Edit feed' : 'Add a feed'}</h2>
        <p class="muted small">The RSS link from a tracker, an indexer (Prowlarr, Jackett) or a release site. Items already in the feed aren't downloaded on their own; rules act on what comes after.</p>
        <label class="lbl">Feed address<input class="input" bind:value={fUrl} placeholder="https://…/rss" spellcheck="false" /></label>
        <label class="lbl">Name<input class="input" bind:value={fName} placeholder={editing ? '' : 'Taken from the feed'} /></label>
        <label class="lbl">Check every
          <select class="select" bind:value={fRefresh}>
            <option value={0}>30 minutes (default)</option>
            <option value={5}>5 minutes</option>
            <option value={10}>10 minutes</option>
            <option value={15}>15 minutes</option>
            <option value={60}>Hour</option>
            <option value={180}>3 hours</option>
            <option value={720}>12 hours</option>
            <option value={1440}>Day</option>
          </select>
        </label>
        {#if editing}
          <label class="inline"><Switch bind:checked={fEnabled} label="Check this feed" /><span>Check this feed</span></label>
        {/if}
        {#if fError}<p class="err small">{fError}</p>{/if}
        <div class="acts">
          {#if editing}
            <button class="btn ghost danger" onclick={() => removeFeed(editing)}><Icon name="trash" size={13} />{confirmDelete ? 'Remove it?' : 'Remove feed'}</button>
            <span class="grow"></span>
            <button class="btn ghost" onclick={() => showFeed(editing)}>Cancel</button>
            <button class="btn primary" disabled={fBusy || !fUrl.trim()} onclick={() => saveFeed(editing)}>Save</button>
          {:else}
            <span class="grow"></span>
            {#if feeds.length}<button class="btn ghost" onclick={() => showFeed(null)}>Cancel</button>{/if}
            <button class="btn primary" disabled={fBusy || !fUrl.trim()} onclick={addFeed}>{#if fBusy}<span class="spinner"></span>Checking…{:else}Add feed{/if}</button>
          {/if}
        </div>
      </div>
    {:else if pane.kind === 'rule' && draft}
      <div class="editor">
        <div class="form rule-form">
          <div class="titlebar">
            <input class="input name" bind:value={draft.name} placeholder="Rule name" />
            <label class="inline"><Switch bind:checked={draft.enabled} label="Rule on" /><span>On</span></label>
          </div>
          <label class="lbl">Must contain
            <input class="input" bind:value={draft.must} oninput={changed} placeholder={draft.regex ? 'Regular expression' : 'e.g. show name 1080p'} spellcheck="false" />
          </label>
          <label class="lbl">Must not contain
            <input class="input" bind:value={draft.mustNot} oninput={changed} placeholder={draft.regex ? 'Regular expression' : 'e.g. 720p hevc cam'} spellcheck="false" />
          </label>
          <div class="pair">
            <label class="inline"><input type="checkbox" bind:checked={draft.regex} onchange={changed} />Regular expressions</label>
            <button class="link small" onclick={() => (showHelp = !showHelp)}>{showHelp ? 'Hide tips' : 'How matching works'}</button>
          </div>
          {#if showHelp}
            <div class="help small">
              <p><b>Must contain:</b> every word must be in the title, as a whole word. Dots, dashes and brackets count as spaces, and case doesn't matter.</p>
              <p><b>|</b> means or: <code>show a 1080p | show b</code>. <b>"Quotes"</b> keep words together. <b>*</b> and <b>?</b> are wildcards: <code>x26*</code>.</p>
              <p><b>Must not contain:</b> any one of these words rules a title out.</p>
              <p><b>Episodes:</b> <code>S02</code>, <code>S01E05-</code> (that episode on), <code>S01E05-S01E10</code>, <code>1x01-12; 2x03</code>.</p>
            </div>
          {/if}
          <div class="pair">
            <label class="lbl">Episodes<input class="input" bind:value={draft.episodes} oninput={changed} placeholder="Any" spellcheck="false" /></label>
            <label class="lbl">Size, MB
              <span class="range">
                <input class="input" type="number" min="0" bind:value={draft.minSizeMb} oninput={changed} placeholder="Min" />
                <span class="muted">to</span>
                <input class="input" type="number" min="0" bind:value={draft.maxSizeMb} oninput={changed} placeholder="Max" />
              </span>
            </label>
          </div>
          <label class="inline" title="The first release of each episode wins; a REPACK or PROPER can replace it once">
            <Switch bind:checked={draft.smart} label="One copy of each episode" onchange={changed} /><span>One copy of each episode</span>
          </label>
          {#if feeds.length > 1}
            <div class="lbl">Watches
              <div class="chips">
                <button class="chip" class:on={!draft.feeds.length} onclick={() => { draft!.feeds = []; changed(); }}>All feeds</button>
                {#each feeds as f (f.id)}
                  <button class="chip" class:on={draft.feeds.includes(f.id)} onclick={() => toggleRuleFeed(f.id)}>{f.name}</button>
                {/each}
              </div>
            </div>
          {/if}
          <div class="pair">
            <label class="lbl">Category
              <select class="select" bind:value={draft.category}>
                <option value="">Sorted as usual</option>
                {#each categories as c (c)}<option value={c}>{c}</option>{/each}
              </select>
            </label>
            <label class="lbl">Save to
              <span class="range">
                <input class="input" bind:value={draft.folder} placeholder={draft.category ? `${draft.category}'s folder` : 'Usual folder'} spellcheck="false" />
                <button class="btn sm ghost" title="Choose a folder" onclick={browse}><Icon name="folder" size={14} /></button>
              </span>
            </label>
          </div>
          <div class="pair">
            {#if s.debridEnabled}
              <label class="lbl">Through {debridName(s.debridService)}
                <select class="select" bind:value={draft.debrid}>
                  <option value="settings">As in Settings</option>
                  <option value="always">Always</option>
                  <option value="never">Never</option>
                </select>
              </label>
            {/if}
            <label class="inline"><Switch bind:checked={draft.paused} label="Add paused" /><span>Add paused</span></label>
          </div>
          {#if ruleError}<p class="err small">{ruleError}</p>{/if}
          <div class="acts">
            <button class="btn ghost danger" onclick={removeRule}><Icon name="trash" size={13} />{draft.id ? (confirmDelete ? 'Delete it?' : 'Delete') : 'Discard'}</button>
            {#if draft.id && draft.smart}<button class="btn ghost" title="Let this rule download episodes it already got" onclick={forgetEpisodes}>Forget episodes</button>{/if}
            <span class="grow"></span>
            {#if draft.lastMatch}<span class="muted small">Last download {when(draft.lastMatch)}</span>{/if}
            <button class="btn primary" disabled={!dirty} onclick={saveRule}>{draft.id ? 'Save' : 'Create rule'}</button>
          </div>
        </div>

        <div class="preview">
          <div class="phead">
            <span><b>Preview</b>
              {#if previewing}<span class="spinner"></span>{:else if preview}<span class="muted small"> · {preview.hits.length} of {preview.checked} items match{#if newHits.length}, {newHits.length} would download{/if}</span>{/if}
            </span>
            {#if newHits.length}
              <button class="btn sm" title="Download what this rule matches that Haul doesn't have yet" onclick={downloadMatches}><Icon name="download" size={13} />Download {newHits.length > 50 ? 50 : newHits.length}</button>
            {/if}
          </div>
          {#if preview?.takesAll && preview.checked}<p class="warn small">With nothing in Must contain, this rule downloads everything new in {draft.feeds.length === 1 ? 'its feed' : 'its feeds'}.</p>{/if}
          {#if !feeds.length}
            <p class="muted small pad">Add a feed to see what this rule would pick.</p>
          {:else if preview && !preview.hits.length}
            <p class="muted small pad">Nothing in your feeds matches yet. New items are checked as they arrive.</p>
          {:else if preview}
            <ul class="rows">
              {#each preview.hits as h (h.article.feed + '|' + h.article.key)}
                <li>
                  <span class="name" title={h.article.title}>{h.article.title}</span>
                  <span class="meta">
                    {#if h.episode}{h.episode} · {/if}{#if h.article.size}{bytes(h.article.size)} · {/if}{#if feeds.length > 1}{h.feedName} · {/if}{when(h.article.date)}
                  </span>
                  <span class="v {h.verdict}">{VERDICT[h.verdict]}</span>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      </div>
    {:else}
      {@const f = currentFeed}
      <div class="bar">
        <div class="field"><Icon name="search" size={15} /><input class="input" bind:value={filter} placeholder={f ? `Filter ${f.name}` : 'Filter all feeds'} spellcheck="false" /></div>
        {#if f}
          <button class="btn ghost" disabled={refreshing.has(f.id)} onclick={() => refresh(f.id)}>{#if refreshing.has(f.id)}<span class="spinner"></span>{:else}<Icon name="refresh" size={14} />{/if}Check now</button>
          <button class="btn ghost" title="Edit this feed" onclick={() => openEditFeed(f)}><Icon name="settings" size={14} /></button>
        {/if}
      </div>
      {#if f}
        <p class="muted small status">
          {#if !f.enabled}Paused · {/if}
          {#if f.error}<span class="err">{f.error}</span> · {/if}
          {#if f.lastOk}Checked {when(f.lastOk)}{:else}Not checked yet{/if}
          · every {f.refresh || 30} min · {f.downloaded} downloaded
        </p>
      {/if}
      {#if !feeds.length}
        <div class="empty"><Icon name="rss" size={28} /><p>Add a feed, then a rule, and Haul downloads new episodes and releases as they come out.</p><button class="btn primary" onclick={openAdd}>Add a feed</button></div>
      {:else if !shown.length}
        <div class="empty"><Icon name="rss" size={26} /><p>{filter ? 'Nothing here matches that filter.' : 'Nothing in this feed yet.'}</p></div>
      {:else}
        {#if !rules.length}<p class="tip small">Nothing downloads until you add a rule. <button class="link" onclick={() => openRule(null)}>Add a rule</button></p>{/if}
        <ul class="rows">
          {#each shown as a (a.feed + '|' + a.key)}
            <li>
              <span class="ic {a.state}"><Icon name={a.state === 'downloaded' ? 'check' : a.state === 'failed' ? 'alert' : a.state === '' ? 'sparkle' : 'rss'} size={13} stroke={2.2} /></span>
              <span class="body">
                <span class="name" title={a.title}>{a.title}</span>
                <span class="meta">
                  {#if a.size}{bytes(a.size)} · {/if}{#if a.seeders >= 0}{a.seeders} seeds · {/if}{#if pane.kind === 'feed' && pane.id === null}{feedName(a.feed)} · {/if}{when(a.date || a.seen)}
                  {#if STATE[a.state]} · <span class="st {a.state}">{STATE[a.state]}</span>{/if}
                  {#if a.note} · <span title={a.note}>{a.note}</span>{/if}
                </span>
              </span>
              <span class="acts">
                {#if a.state === 'downloaded'}
                  <span class="chip">In Haul</span>
                {:else}
                  <button class="btn sm" disabled={getting.has(`${a.feed}|${a.key}`)} onclick={() => download(a)}><Icon name="download" size={13} />Download</button>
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
  .feeds { flex: 1; min-height: 0; display: grid; grid-template-columns: 250px 1fr; overflow: hidden; }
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
  .row.rule { cursor: default; padding-right: 6px; }
  .pick { flex: 1; min-width: 0; display: flex; align-items: center; gap: 8px; border: 0; background: none; color: inherit; font: inherit; text-align: left; cursor: pointer; padding: 0; }
  .nm { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .n { font-size: 11px; color: var(--text-3); }
  .dot { width: 7px; height: 7px; border-radius: 50%; }
  .dot.err { background: var(--danger); }
  .bar { display: flex; gap: 8px; }
  .field { flex: 1; display: flex; align-items: center; gap: 8px; padding: 0 10px; border: 1px solid var(--line); border-radius: 9px; background: var(--surface); color: var(--text-3); }
  .field .input { border: 0; background: none; padding-left: 0; flex: 1; box-shadow: none; }
  .status, .tip { margin: 0; }
  .tip { padding: 8px 12px; border-radius: 9px; background: color-mix(in srgb, var(--accent) 10%, transparent); }
  .rows { list-style: none; margin: 0; padding: 0; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
  .rows li { display: grid; grid-template-columns: 24px 1fr auto; gap: 10px; align-items: center; padding: 7px 12px; border-bottom: 1px solid var(--line); }
  .preview .rows li { grid-template-columns: 1fr auto auto; }
  .rows li:last-child { border-bottom: 0; }
  .rows li:hover { background: var(--surface-strong); }
  .body { min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .ic { width: 22px; height: 22px; border-radius: 6px; display: grid; place-items: center; background: var(--surface-strong); color: var(--text-3); }
  .ic.downloaded { background: color-mix(in srgb, var(--ok) 20%, transparent); color: var(--ok); }
  .ic.failed { background: color-mix(in srgb, var(--danger) 20%, transparent); color: var(--danger); }
  .ic:not(.downloaded):not(.failed):not(.old):not(.seen):not(.skipped) { color: var(--accent); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; font-size: 13px; }
  .meta { font-size: 12px; color: var(--text-3); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .st.downloaded { color: var(--ok); }
  .st.failed, .err { color: var(--danger); }
  .acts { display: flex; align-items: center; gap: 6px; }
  .grow { flex: 1; }
  .danger { color: var(--text-3); }
  .danger:hover { color: var(--danger); }
  .chip { font-size: 11px; padding: 3px 8px; border-radius: 99px; background: var(--surface-strong); color: var(--text-2); border: 1px solid transparent; }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; }
  .chips .chip { cursor: pointer; font: inherit; font-size: 12px; }
  .chips .chip.on { border-color: var(--accent); color: var(--text); background: color-mix(in srgb, var(--accent) 16%, transparent); }
  .empty { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; color: var(--text-3); text-align: center; }
  .empty p { margin: 0; max-width: 420px; }
  .form { display: flex; flex-direction: column; gap: 10px; max-width: 620px; }
  .form h2 { margin: 0; font-size: 16px; }
  .form p { margin: 0; }
  .lbl { display: flex; flex-direction: column; gap: 4px; font-size: 12px; color: var(--text-2); flex: 1; min-width: 0; }
  .pair { display: flex; gap: 12px; align-items: flex-end; flex-wrap: wrap; }
  .range { display: flex; align-items: center; gap: 6px; }
  .range .input { min-width: 0; flex: 1; }
  .link { border: 0; background: none; padding: 0; color: var(--accent); cursor: pointer; font: inherit; }
  .help { padding: 8px 12px; border-radius: 9px; background: var(--surface-strong); display: flex; flex-direction: column; gap: 4px; }
  .help code { font-size: 11px; }
  .editor { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(300px, 1fr) minmax(280px, 1fr); gap: 16px; overflow: hidden; }
  .rule-form { overflow: auto; padding-right: 4px; }
  .titlebar { display: flex; gap: 10px; align-items: center; }
  .titlebar .name { flex: 1; font-weight: 600; }
  .preview { min-height: 0; display: flex; flex-direction: column; gap: 8px; }
  .phead { display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 13px; min-height: 28px; }
  .pad { margin: 0; padding: 8px 0; }
  .warn { margin: 0; color: var(--warn); }
  .v { font-size: 11px; padding: 2px 8px; border-radius: 99px; white-space: nowrap; background: var(--surface-strong); color: var(--text-3); }
  .v.new { background: color-mix(in srgb, var(--accent) 18%, transparent); color: var(--text); }
  .v.downloaded { color: var(--ok); }
  @media (max-width: 900px) {
    .editor { grid-template-columns: 1fr; overflow: auto; }
  }
</style>
