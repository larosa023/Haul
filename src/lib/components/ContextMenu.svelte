<script lang="ts">
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import { api, canExtract } from '../api';
  import { ui, selection, selectedItems, refreshOrder, toast, errorText, play, extractNow, selectOnly } from '../state.svelte';

  let pos: { x: number; y: number } | null = $state(null);
  let el: HTMLDivElement | undefined = $state();
  const sel = $derived(selectedItems());
  const one = $derived(sel.length === 1 ? sel[0] : null);

  onMount(() => {
    const open = (e: Event) => (pos = (e as CustomEvent<{ x: number; y: number }>).detail);
    const close = () => (pos = null);
    window.addEventListener('haul:menu', open);
    window.addEventListener('blur', close);
    return () => {
      window.removeEventListener('haul:menu', open);
      window.removeEventListener('blur', close);
    };
  });

  $effect(() => {
    if (pos && el) {
      const r = el.getBoundingClientRect();
      if (r.right > innerWidth) pos.x = Math.max(4, innerWidth - r.width - 4);
      if (r.bottom > innerHeight) pos.y = Math.max(4, innerHeight - r.height - 4);
      el.querySelector<HTMLElement>('button')?.focus();
    }
  });

  async function act(fn: () => Promise<unknown> | void) {
    pos = null;
    try {
      await fn();
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }

  const ids = () => [...selection];
  // Finished direct, debrid and video downloads (torrents use Force recheck).
  const verifiable = $derived(sel.filter((i) => i.status === 'completed' && (i.kind === 'http' || i.kind === 'media')));
  // Download again deletes the file, so it takes a second click.
  let again = $state(false);
  $effect(() => {
    if (!pos) again = false;
  });
  function key(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      pos = null;
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const b = [...(el?.querySelectorAll<HTMLElement>('button:not(:disabled)') ?? [])];
      const i = b.indexOf(document.activeElement as HTMLElement);
      b[(i + (e.key === 'ArrowDown' ? 1 : b.length - 1)) % b.length]?.focus();
    }
  }
</script>

{#if pos}
  <div class="scrim" role="presentation" onmousedown={() => (pos = null)} oncontextmenu={(e) => { e.preventDefault(); pos = null; }}></div>
  <div class="menu" role="menu" tabindex="-1" bind:this={el} style="left: {pos.x}px; top: {pos.y}px" onkeydown={key}>
    {#if one && one.kind === 'debrid' && one.status === 'error'}
      <button role="menuitem" title="Download it with Haul's own torrent engine instead of the debrid service" onclick={() => act(async () => { const nid = await api.debridAsTorrent(one.id); selectOnly(nid); })}><Icon name="magnet" size={15} />Download as a normal torrent</button>
      <hr />
    {/if}
    {#if sel.length && sel.every((i) => (i.kind === 'debrid' && i.cloudOnly) || (i.status === 'paused' && i.kind !== 'debrid'))}
      {#if sel.every((i) => i.tonight)}
        <button role="menuitem" onclick={() => act(() => api.downloadTonight(sel.map((i) => i.id), false))}><Icon name="x" size={15} />Don't wait for tonight</button>
      {:else}
        <button role="menuitem" title="Start between 1 and 6 am, while you sleep" onclick={() => act(async () => { const n = await api.downloadTonight(sel.map((i) => i.id), true); toast(`${n} download${n === 1 ? '' : 's'} will start tonight`, 'success'); })}><Icon name="clock" size={15} />Download tonight</button>
      {/if}
    {/if}
    {#if sel.length > 1 && sel.every((i) => i.cloudOnly)}
      <button role="menuitem" onclick={() => act(async () => { ui.dialog = { kind: 'topc', ids: sel.map((i) => i.id) }; })}><Icon name="download" size={15} />Download {sel.length} to this PC…</button>
      <hr />
    {/if}
    {#if one && one.cloudOnly}
      <button role="menuitem" disabled={one.status === 'error'} title="Download it from your debrid cloud into the folder you chose" onclick={() => act(async () => { ui.dialog = { kind: 'topc', ids: [one.id] }; })}><Icon name="download" size={15} />Download to this PC…</button>
      <button role="menuitem" onclick={() => act(async () => { ui.view = 'cloud'; })}><Icon name="cloud" size={15} />Show in Cloud (stream)</button>
      <hr />
    {:else if one}
      <button role="menuitem" disabled={!(one.status === 'completed' || one.status === 'seeding')} onclick={() => act(() => api.open(one.id))}><Icon name="open" size={15} />Open</button>
      {#if !one.held && one.status !== 'error' && one.status !== 'metadata' && (one.kind === 'torrent' || (one.kind === 'http' && /\.(mp4|m4v|mkv|webm|avi|mov|ts|m2ts|wmv|flv|mpg|mpeg|mp3|flac|m4a|aac|ogg|opus|wav)$/i.test(one.fileName || one.name)))}
        <button role="menuitem" onclick={() => act(() => play(one.id))}><Icon name="play" size={15} />{one.status === 'completed' || one.status === 'seeding' ? 'Play' : 'Play while downloading'}</button>
      {/if}
      <button role="menuitem" onclick={() => act(() => api.reveal(one.id))}><Icon name="folder" size={15} />Show in folder</button>
      {#if one.extracting}
        <button role="menuitem" onclick={() => act(() => api.extractStop(one.id))}><Icon name="pause" size={15} />Stop extracting</button>
      {:else if canExtract(one)}
        <button role="menuitem" onclick={() => act(() => extractNow(one.id))}><Icon name="archive" size={15} />{one.extractState === 'stopped' || one.extractState === 'running' || one.extractState === 'nospace' || one.extractState === 'waiting' ? 'Continue extracting' : 'Extract'}</button>
      {/if}
      <hr />
    {/if}
    <button role="menuitem" onclick={() => act(() => api.resume(ids()))}><Icon name="play" size={15} />Resume</button>
    <button role="menuitem" onclick={() => act(() => api.pause(ids()))}><Icon name="pause" size={15} />Pause</button>
    {#if sel.some((i) => i.status === 'error' || i.hashState === 'mismatch')}
      <button role="menuitem" onclick={() => act(() => api.retry(ids()))}><Icon name="refresh" size={15} />Retry</button>
    {/if}
    {#if sel.length && sel.every((i) => i.kind === 'torrent')}
      <button
        role="menuitem"
        disabled={sel.every((i) => i.status === 'checking' || i.status === 'metadata')}
        title="Verify the files on disk against the torrent's piece hashes; missing or damaged pieces are downloaded again"
        onclick={() => act(() => Promise.all(sel.filter((i) => i.status !== 'checking' && i.status !== 'metadata').map((i) => api.forceRecheck(i.id))))}
      ><Icon name="check" size={15} />Force recheck</button>
    {/if}
    {#if verifiable.length && verifiable.length === sel.length}
      {#if verifiable.every((i) => i.verifying)}
        <button role="menuitem" onclick={() => act(() => Promise.all(verifiable.map((i) => api.verifyCancel(i.id))))}><Icon name="x" size={15} />Stop verifying</button>
      {:else}
        <button
          role="menuitem"
          title="Check the file isn't damaged: archives are tested against the checksums stored inside them, like WinRAR's Test"
          onclick={() => act(() => Promise.all(verifiable.filter((i) => !i.verifying).map((i) => api.verify(i.id))))}
        ><Icon name="check" size={15} />Verify files</button>
      {/if}
    {/if}
    {#if one && one.kind === 'http' && one.verifyState === 'damaged' && !one.verifying}
      <button
        role="menuitem"
        class:danger={again}
        title="Delete this file and download it again from scratch{one.debrid ? ' (with a fresh link)' : ''}"
        onclick={() => (again ? act(() => api.redownload(one.id)) : (again = true))}
      ><Icon name="refresh" size={15} />{again ? 'Click again to delete and download again' : 'Download again'}</button>
    {/if}
    <hr />
    <button role="menuitem" onclick={() => act(async () => refreshOrder(await api.move(ids(), 'top')))}><Icon name="top" size={15} />Move to top</button>
    <button role="menuitem" onclick={() => act(async () => refreshOrder(await api.move(ids(), 'bottom')))}><Icon name="bottom" size={15} />Move to bottom</button>
    <button role="menuitem" onclick={() => act(() => { ui.details = true; ui.detailsTab = 'options'; })}><Icon name="gauge" size={15} />Speed limit and options…</button>
    {#if one}
      <button role="menuitem" onclick={() => act(() => navigator.clipboard.writeText(one.kind === 'torrent' ? `magnet:?xt=urn:btih:${one.infoHash}&dn=${encodeURIComponent(one.name)}` : one.source))}><Icon name="copy" size={15} />Copy {one.kind === 'torrent' ? 'magnet link' : 'link'}</button>
    {/if}
    <hr />
    <button role="menuitem" class="danger" onclick={() => act(() => { ui.dialog = { kind: 'remove', ids: ids() }; })}><Icon name="trash" size={15} />Remove…</button>
  </div>
{/if}

<style>
  .scrim { position: fixed; inset: 0; z-index: 60; }
  .menu {
    position: fixed; z-index: 61; min-width: 220px; padding: 5px; border-radius: 8px; display: flex; flex-direction: column;
    background: var(--solid-bg, #1d1d22); border: 1px solid var(--line); box-shadow: 0 14px 40px rgb(0 0 0 / 0.4); outline: none;
  }
  button { display: flex; align-items: center; gap: 10px; height: 32px; padding: 0 10px; border: 0; border-radius: 5px; background: none; cursor: pointer; text-align: left; color: var(--text); }
  button:hover, button:focus-visible { background: var(--surface-hover); outline: none; }
  button:disabled { color: var(--text-3); cursor: default; background: none; }
  button :global(svg) { color: var(--text-2); }
  .danger { color: var(--danger); }
  .danger :global(svg) { color: var(--danger); }
  hr { border: 0; border-top: 1px solid var(--line); margin: 4px 2px; }
</style>
