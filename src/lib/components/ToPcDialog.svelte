<script lang="ts">
  // "Download to this PC" for cloud-only debrid downloads: pick where they go first.
  import Modal from './Modal.svelte';
  import SpaceNote from './SpaceNote.svelte';
  import { api, isTauri } from '../api';
  import { app, ui, toast, errorText } from '../state.svelte';
  import { bytes, debridName } from '../format.js';

  let { ids }: { ids: number[] } = $props();
  const items = $derived(ids.map((id) => app.items[id]).filter((i) => i && i.cloudOnly));
  // svelte-ignore state_referenced_locally
  let folder = $state(app.items[ids[0]]?.saveDir || app.settings?.downloadDir || '');
  let busy = $state(false);
  const total = $derived(items.reduce((s, i) => s + (i.size || 0), 0));
  const svc = $derived(debridName(app.settings?.debridService));
  // Several downloads saved to different folders: keep each one's own unless a folder is picked.
  // svelte-ignore state_referenced_locally
  const mixed = new Set(ids.map((id) => app.items[id]?.saveDir)).size > 1;
  let changed = $state(false);

  async function browse() {
    if (!isTauri) return;
    const { open } = await import('@tauri-apps/plugin-dialog');
    const picked = await open({ directory: true, defaultPath: folder });
    if (typeof picked === 'string') {
      folder = picked;
      changed = true;
    }
  }

  async function tonight() {
    busy = true;
    try {
      const n = await api.downloadTonight(items.map((i) => i.id), true);
      toast(`${n === 1 ? items[0].name : `${n} downloads`} will download tonight`, 'success');
      ui.dialog = null;
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      busy = false;
    }
  }

  async function go() {
    if (busy || !folder.trim()) return;
    busy = true;
    try {
      for (const it of items) await api.debridDownloadToPc(it.id, mixed && !changed ? undefined : folder.trim());
      toast(items.length === 1 ? `Downloading ${items[0].name}` : `Downloading ${items.length} downloads`, 'success');
      ui.dialog = null;
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Download to this PC" width={520} onclose={() => (ui.dialog = null)}>
  <div class="topc">
    <p class="muted">
      {#if items.length === 1}<b>{items[0].name}</b>{:else}<b>{items.length} downloads</b>{/if}
      {#if total} · {bytes(total)}{/if} comes down from your {svc} cloud at full speed.
    </p>
    <label class="field">
      <span>Save in</span>
      <span class="row">
        <input class="input" bind:value={folder} oninput={() => (changed = true)} spellcheck="false" />
        <button class="btn" onclick={browse}>Browse</button>
      </span>
      {#if mixed && !changed}<small class="faint">They're going to their own folders. Pick a folder to put them all here instead.</small>
      {:else if items.length === 1 && items[0].size}<small class="faint">Multi-file downloads get their own folder inside this one.</small>{/if}
    </label>
    {#if !(mixed && !changed)}<SpaceNote dir={folder} size={total} name="" />{/if}
  </div>
  {#snippet footer()}
    <span class="grow"></span>
    <button class="btn ghost" onclick={() => (ui.dialog = null)}>Cancel</button>
    <button class="btn" disabled={busy || !items.length} title="Start between 1 and 6 am, while you sleep (into the folder chosen when it was added)" onclick={tonight}>Tonight</button>
    <button class="btn primary" disabled={busy || !folder.trim() || !items.length} onclick={go}>{#if busy}<span class="spinner"></span>{/if}Download</button>
  {/snippet}
</Modal>

<style>
  .topc { display: flex; flex-direction: column; gap: 12px; }
  .topc p { margin: 0; font-size: 13px; }
  .field { display: flex; flex-direction: column; gap: 6px; font-size: 12.5px; }
  .row { display: flex; gap: 6px; }
  .row .input { flex: 1; }
  .grow { flex: 1; }
</style>
