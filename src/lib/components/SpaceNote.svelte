<script lang="ts">
  // Will this fit? Free space on the target drive, and a warning when the download (or
  // extracting it afterwards) won't fit, before anything starts.
  import Icon from './Icon.svelte';
  import { api, isTauri, type SpaceForecast } from '../api';
  import { bytes } from '../format.js';

  let { dir, size, name = '' }: { dir: string; size: number; name?: string } = $props();
  let fc = $state<SpaceForecast | null>(null);
  let seq = 0;
  $effect(() => {
    const [d, sz, n] = [dir, size, name];
    if (!isTauri || !sz) {
      fc = null;
      return;
    }
    const my = ++seq;
    const t = setTimeout(() => void api.spaceForecast(d, sz, n).then((f) => { if (my === seq) fc = f; }).catch(() => {}), 250);
    return () => clearTimeout(t);
  });
</script>

{#if fc}
  {#if !fc.fits}
    <p class="sp bad"><Icon name="alert" size={14} />Not enough space: this needs {bytes(size)} and the drive has {bytes(fc.free)} free. Haul won't start it until there's room.</p>
  {:else if !fc.extractFits}
    <p class="sp warn"><Icon name="alert" size={14} />It fits ({bytes(fc.free)} free), but there won't be room to extract it afterwards. Turn on “Extract in place when space is short” in Settings › Sorting, or free up {bytes(size)} more.</p>
  {:else if fc.inPlaceNeeded}
    <p class="sp info"><Icon name="info" size={14} />{bytes(fc.free)} free: enough to download it, then Haul extracts it in place (freeing the archive as it goes).</p>
  {:else}
    <p class="sp ok">{bytes(fc.free)} free on this drive</p>
  {/if}
{/if}

<style>
  .sp { display: flex; align-items: flex-start; gap: 6px; margin: 0; font-size: 12px; line-height: 1.4; }
  .sp :global(svg) { flex-shrink: 0; margin-top: 1px; }
  .ok { color: var(--text-3); }
  .info { color: var(--text-2); }
  .warn { color: var(--warn); }
  .bad { color: var(--danger); font-weight: 600; }
</style>
