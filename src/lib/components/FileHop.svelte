<script lang="ts">
  // File hop (from the animation hub): files hopping from one folder into another, for
  // extracting and moving. Tiny, so it fits next to a label.
</script>

<span class="hop" aria-hidden="true"><b></b><b></b><i></i><i></i><i></i></span>

<style>
  .hop { position: relative; display: inline-block; width: 34px; height: 16px; flex: none; }
  b { position: absolute; bottom: 0; width: 11px; height: 8px; border-radius: 1px 3px 3px 3px; background: color-mix(in srgb, var(--text-2) 70%, transparent); z-index: 1; }
  b::before { content: ''; position: absolute; left: 0; top: -2px; width: 5px; height: 3px; border-radius: 2px 2px 0 0; background: inherit; }
  b:nth-child(2) { right: 0; }
  i { position: absolute; left: 3px; bottom: 3px; width: 5px; height: 6px; border-radius: 1px; background: var(--accent); opacity: 0; }
  @media (prefers-reduced-motion: no-preference) {
    i { animation: hx 1.5s linear infinite, hy 1.5s infinite; }
    i:nth-child(4) { animation-delay: 0.5s; }
    i:nth-child(5) { animation-delay: 1s; }
  }
  @media (prefers-reduced-motion: reduce) {
    i:nth-child(3) { opacity: 1; left: 14px; }
  }
  @keyframes hx { 0% { transform: translateX(0); opacity: 0; } 10% { opacity: 1; } 90% { opacity: 1; } 100% { transform: translateX(23px); opacity: 0; } }
  @keyframes hy { 0%, 100% { bottom: 3px; animation-timing-function: cubic-bezier(0.2, 0.8, 0.4, 1); } 50% { bottom: 14px; animation-timing-function: cubic-bezier(0.6, 0, 0.8, 0.2); } }
</style>
