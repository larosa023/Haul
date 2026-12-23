<script lang="ts">
  // Storage: the drives Haul saves to, what each category of finished downloads takes, and
  // what's safe to clean up (extracted archives, extra copies, entries whose files are gone).
  // Nothing is deleted without a second click.
  import { onMount } from 'svelte';
  import Icon from '../lib/components/Icon.svelte';
  import { api, type StorageReport, type StorageEntry } from '../lib/api';
  import { app, ui, toast, errorText, selectOnly } from '../lib/state.svelte';
  import { bytes, CATEGORY_ICON, debridName } from '../lib/format.js';

  let r = $state<StorageReport | null>(null);
  let busy = $state(false);
  let error = $state('');
  // Which clean-up button is waiting for its second click.
  let armed = $state<string | null>(null);
  const svc = $derived(debridName(app.settings?.debridService));

  async function load() {
    busy = true;
    error = '';
    try {
      r = await api.storageReport();
    } catch (e) {
      error = errorText(e);
    } finally {
      busy = false;
    }
  }
  onMount(load);

  function twice(key: string, run: () => Promise<void>) {
    if (armed !== key) {
      armed = key;
      setTimeout(() => armed === key && (armed = null), 4000);
      return;
    }
    armed = null;
    void run();
  }

  async function deleteArchives(list: StorageEntry[]) {
    try {
      const res = await api.storageDeleteArchives(list.map((e) => e.id));
      toast(res.failed.length ? `Freed ${bytes(res.bytes)} · ${res.failed.length} couldn't be deleted (${res.failed[0]})` : `Freed ${bytes(res.bytes)}`, res.failed.length ? 'error' : 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
    await load();
  }

  async function deleteCopies(list: StorageEntry[]) {
    try {
      await api.remove(list.map((e) => e.id), true);
      toast(`Deleted ${list.length === 1 ? 'the extra copy' : `${list.length} extra copies`} · freed ${bytes(list.reduce((s, e) => s + e.bytes, 0))}`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
    await load();
  }

  async function forget(list: StorageEntry[]) {
    try {
      await api.remove(list.map((e) => e.id), false);
      toast(`Removed ${list.length} from the list`, 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
    await load();
  }

  function show(id: number) {
    ui.view = 'list';
    ui.filter = 'all';
    selectOnly(id);
  }

  const pct = (a: number, b: number) => (b > 0 ? Math.min(100, (a / b) * 100) : 0);
  const sum = (l: StorageEntry[]) => l.reduce((s, e) => s + e.bytes, 0);
  const dupExtra = $derived(r ? r.duplicates.flatMap((g) => g.extra) : []);
  const cleanable = $derived(r ? sum(r.archives) + sum(dupExtra) : 0);
  const catMax = $derived(r?.categories[0]?.bytes ?? 0);
</script>

<div class="storage">
  <header class="bar">
    <div>
      {#if r}<p class="muted small">Haul's finished downloads take <b>{bytes(r.total)}</b> on this PC{#if r.cloudCount}<span class="sep">·</span>{r.cloudCount} more ({bytes(r.cloud)}) kept in your {svc} cloud, taking no space here{/if}{#if cleanable}<span class="sep">·</span><b class="okc">{bytes(cleanable)}</b> can be freed{/if}</p>{/if}
    </div>
    <button class="btn ghost" disabled={busy} onclick={load}>{#if busy}<span class="spinner"></span>{:else}<Icon name="refresh" size={14} />{/if}Refresh</button>
  </header>

  {#if error}
    <div class="empty"><Icon name="alert" size={26} /><p>{error}</p><button class="btn" onclick={load}>Try again</button></div>
  {:else if !r}
    <div class="empty"><span class="spinner"></span><p>Adding it up…</p></div>
  {:else}
    <div class="scroll">
      <section class="drives">
        {#each r.drives as d, di (d.root)}
          {@const used = d.total - d.free}
          <div class="card drive" class:low={d.free < d.total * 0.1}>
            <div class="dh"><Icon name="hdd" size={16} /><b>{d.root}</b><span class="muted small">{bytes(d.free)} free of {bytes(d.total)}</span></div>
            <div class="meter fill" style="--d: {di * 90}ms" title="Haul's downloads {bytes(d.haul)} · everything else {bytes(Math.max(0, used - d.haul))} · free {bytes(d.free)}">
              <span class="other" style="width: {pct(Math.max(0, used - d.haul), d.total)}%"></span>
              <span class="haul" style="width: {pct(d.haul, d.total)}%"></span>
            </div>
            <div class="legend small"><span><i class="haul"></i>Haul {bytes(d.haul)}</span><span><i class="other"></i>Everything else</span><span><i></i>Free</span></div>
            {#if d.folders.length}<p class="faint small folders" title={d.folders.join('\n')}>{d.folders.length === 1 ? d.folders[0] : `${d.folders.length} folders Haul saves to`}</p>{/if}
            {#if d.free < d.total * 0.1}<p class="warn small"><Icon name="alert" size={13} /> Almost full. Big downloads and extracting won't fit.</p>{/if}
          </div>
        {/each}
      </section>

      <div class="cols">
        <section class="card">
          <h3>By category</h3>
          {#if !r.categories.length}<p class="muted small">Nothing finished on this PC yet.</p>{/if}
          {#each r.categories as c, ci (c.name)}
            <button class="catrow" onclick={() => { ui.view = 'list'; ui.filter = `cat:${c.name}`; }} title="Show them in the list">
              <Icon name={(CATEGORY_ICON as Record<string, string>)[c.name] ?? 'folder'} size={15} />
              <span class="cn">{c.name}</span>
              <span class="cbar fill" style="--d: {120 + ci * 45}ms"><span style="width: {pct(c.bytes, catMax)}%"></span></span>
              <span class="cv">{bytes(c.bytes)}</span>
              <span class="faint small cc">{c.count}</span>
            </button>
          {/each}
        </section>

        <section class="card">
          <h3>Biggest downloads</h3>
          {#each r.biggest as e (e.id)}
            <button class="biggie" onclick={() => show(e.id)} title="Show it in the list">
              <span class="bn">{e.name}</span>
              <span class="faint small">{e.category}</span>
              <span class="cv">{bytes(e.bytes)}</span>
            </button>
          {/each}
        </section>
      </div>

      <section class="card clean">
        <div class="ch">
          <div><h3>Extracted archives</h3><p class="muted small">Games and other archives that are already extracted. What came out stays; only the archive files go. Torrents keep theirs so they can seed.</p></div>
          {#if r.archives.length > 1}<button class="btn sm danger" onclick={() => twice('arch-all', () => deleteArchives(r!.archives))}>{armed === 'arch-all' ? `Delete ${r.archives.length} archives?` : `Free ${bytes(sum(r.archives))}`}</button>{/if}
        </div>
        {#if !r.archives.length}<p class="ok small"><Icon name="check" size={13} /> Nothing to clean.</p>{/if}
        {#each r.archives as e (e.id)}
          <div class="row">
            <span class="rn"><b>{e.name}</b><span class="faint small">{e.note}</span></span>
            <span class="cv">{bytes(e.bytes)}</span>
            <button class="btn sm ghost" onclick={() => show(e.id)}>Show</button>
            <button class="btn sm danger" onclick={() => twice(`arch-${e.id}`, () => deleteArchives([e]))}>{armed === `arch-${e.id}` ? 'Delete?' : 'Delete archive'}</button>
          </div>
        {/each}
      </section>

      <section class="card clean">
        <div class="ch">
          <div><h3>Duplicates</h3><p class="muted small">The same download saved twice in different places. The first copy you got is kept.</p></div>
          {#if dupExtra.length > 1}<button class="btn sm danger" onclick={() => twice('dup-all', () => deleteCopies(dupExtra))}>{armed === 'dup-all' ? `Delete ${dupExtra.length} copies?` : `Free ${bytes(sum(dupExtra))}`}</button>{/if}
        </div>
        {#if !r.duplicates.length}<p class="ok small"><Icon name="check" size={13} /> No duplicates.</p>{/if}
        {#each r.duplicates as g (g.keep.id)}
          {#each g.extra as e (e.id)}
            <div class="row">
              <span class="rn"><b>{e.name}</b><span class="faint small">Extra copy in {e.note} · keeping the one in {g.keep.note}</span></span>
              <span class="cv">{bytes(e.bytes)}</span>
              <button class="btn sm ghost" onclick={() => show(e.id)}>Show</button>
              <button class="btn sm danger" onclick={() => twice(`dup-${e.id}`, () => deleteCopies([e]))}>{armed === `dup-${e.id}` ? 'Delete?' : 'Delete copy'}</button>
            </div>
          {/each}
        {/each}
      </section>

      {#if r.missing.length}
        <section class="card clean">
          <div class="ch">
            <div><h3>Gone from disk</h3><p class="muted small">Finished downloads whose files were moved or deleted outside Haul. Removing them only tidies the list.</p></div>
            <button class="btn sm" onclick={() => twice('miss', () => forget(r!.missing))}>{armed === 'miss' ? `Remove ${r.missing.length}?` : 'Remove all from the list'}</button>
          </div>
          {#each r.missing as e (e.id)}
            <div class="row"><span class="rn"><b>{e.name}</b><span class="faint small">{e.note}</span></span><span class="cv faint">{bytes(e.bytes)}</span><span></span><button class="btn sm ghost" onclick={() => forget([e])}>Remove</button></div>
          {/each}
        </section>
      {/if}
    </div>
  {/if}
</div>

<style>
  .storage { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 10px; padding: 12px 16px 16px; overflow: hidden; }
  .bar { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  h3 { margin: 0 0 8px; font-size: 13.5px; }
  .bar p { margin: 0; }
  .okc { color: var(--ok); }
  .sep { margin: 0 6px; }
  .scroll { flex: 1; min-height: 0; overflow: auto; display: flex; flex-direction: column; gap: 12px; padding-right: 2px; }
  .card { border: 1px solid var(--line); border-radius: 10px; background: var(--surface); padding: 12px 14px; }
  .drives { display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: 12px; }
  .drive { display: flex; flex-direction: column; gap: 8px; }
  .drive.low { border-color: color-mix(in srgb, var(--danger) 55%, var(--line)); }
  .dh { display: flex; align-items: center; gap: 8px; }
  .dh .small { margin-left: auto; }
  .meter { display: flex; height: 10px; border-radius: 6px; overflow: hidden; background: var(--surface-strong); }
  .meter .other { background: color-mix(in srgb, var(--text-2) 45%, transparent); }
  .meter .haul { background: var(--accent); }
  .legend { display: flex; gap: 12px; color: var(--text-2); }
  .legend i { display: inline-block; width: 8px; height: 8px; border-radius: 2px; margin-right: 5px; background: var(--surface-strong); border: 1px solid var(--line); }
  .legend i.haul { background: var(--accent); border: 0; }
  .legend i.other { background: color-mix(in srgb, var(--text-2) 45%, transparent); border: 0; }
  .folders { margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .warn { margin: 0; color: var(--danger); display: flex; align-items: center; gap: 5px; }
  .cols { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  @media (max-width: 900px) { .cols { grid-template-columns: 1fr; } }
  .catrow, .biggie { width: 100%; display: grid; align-items: center; gap: 10px; padding: 6px 6px; border: 0; border-radius: 7px; background: none; color: var(--text); cursor: pointer; text-align: left; }
  .catrow { grid-template-columns: 16px 90px 1fr 74px 28px; }
  .biggie { grid-template-columns: 1fr auto 74px; }
  .catrow:hover, .biggie:hover { background: var(--surface-strong); }
  .cbar { height: 6px; border-radius: 4px; background: var(--surface-strong); overflow: hidden; }
  .cbar span { display: block; height: 100%; background: var(--accent); }
  .cv { text-align: right; font-variant-numeric: tabular-nums; }
  .cc { text-align: right; }
  .bn { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .clean .ch { display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; margin-bottom: 6px; }
  .clean .ch p { margin: 0; max-width: 640px; }
  .row { display: grid; grid-template-columns: 1fr 80px auto auto; align-items: center; gap: 10px; padding: 7px 0; border-top: 1px solid var(--line); }
  .rn { display: flex; flex-direction: column; min-width: 0; }
  .rn b, .rn span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
  .ok { margin: 4px 0 0; color: var(--ok); display: flex; align-items: center; gap: 5px; }
  .empty { flex: 1; display: grid; place-content: center; justify-items: center; gap: 10px; color: var(--text-2); }
  /* Liquid fill (from the animation hub): the bars fill up when the page opens. */
  @media (prefers-reduced-motion: no-preference) {
    .fill > span { animation: fillup 900ms var(--d, 0ms) cubic-bezier(0.25, 0.9, 0.3, 1) both; }
    .meter.fill > .haul { animation-delay: calc(var(--d, 0ms) + 250ms); }
  }
  @keyframes fillup { from { width: 0; } }
</style>
