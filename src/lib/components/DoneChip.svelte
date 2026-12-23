<script lang="ts">
  // "In Haul" chip. `fresh` (just added) plays the hub's Download button: the accent sweeps
  // across, then a check draws itself.
  let { fresh = false, label = 'In Haul' }: { fresh?: boolean; label?: string } = $props();
</script>

<span class="done" class:fresh>
  <i class="sweep"></i>
  <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M5 13l5 5L19 7" pathLength="1" /></svg>
  <span class="t">{label}</span>
</span>

<style>
  .done {
    position: relative; display: inline-flex; align-items: center; gap: 4px; height: 24px; padding: 0 9px 0 7px;
    border-radius: 12px; overflow: hidden; font-size: 11.5px; font-weight: 600; color: var(--ok);
    background: color-mix(in srgb, var(--ok) 14%, transparent);
  }
  svg { width: 13px; height: 13px; fill: none; stroke: currentColor; stroke-width: 3; stroke-linecap: round; stroke-linejoin: round; stroke-dasharray: 1; stroke-dashoffset: 0; position: relative; }
  .t { position: relative; }
  .sweep { position: absolute; inset: 0; background: var(--accent); transform: translateX(-101%); }
  @media (prefers-reduced-motion: no-preference) {
    .fresh .sweep { animation: sweep 700ms cubic-bezier(0.6, 0, 0.2, 1) both; }
    .fresh svg { animation: draw 420ms 520ms cubic-bezier(0.3, 0.7, 0.4, 1) both; }
    .fresh { animation: settle 360ms 620ms ease both; }
  }
  @keyframes sweep { 0% { transform: translateX(-101%); } 55% { transform: none; } 100% { transform: translateX(101%); } }
  @keyframes draw { from { stroke-dashoffset: 1; } }
  @keyframes settle { 0% { transform: scale(0.94); } 60% { transform: scale(1.04); } 100% { transform: none; } }
</style>
