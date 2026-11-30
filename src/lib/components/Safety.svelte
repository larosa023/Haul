<script lang="ts">
  // The security report: a result (no threats found, suspicious, malicious, unknown, partly
  // scanned, failed), an A–F grade, the reasons, which scanners ran, and every checked file.
  import Icon from './Icon.svelte';
  import { api, type Item, type SafetyReport, type ScanFile } from '../api';
  import { openReview, toast, errorText } from '../state.svelte';
  import { bytes } from '../format.js';

  let {
    report,
    item = undefined,
    open = false,
    compact = false,
    scanning = false,
    onrescan,
  }: { report: SafetyReport; item?: Item; open?: boolean; compact?: boolean; scanning?: boolean; onrescan?: () => void } = $props();
  // svelte-ignore state_referenced_locally
  let expanded = $state(open);
  let showFiles = $state(false);
  let openFile = $state<string | null>(null);

  const progress = $derived(item?.scanning ?? null);
  const busy = $derived(scanning || !!progress);
  const LABEL: Record<string, string> = {
    clean: 'No threats found',
    suspicious: 'Suspicious',
    malicious: 'Malicious',
    unknown: 'Unknown',
    partial: 'Partly scanned',
    failed: 'Scan failed',
  };
  const GRADE_TEXT: Record<string, string> = { A: 'Looks safe', B: 'Probably safe', C: 'Be careful', D: 'Risky', F: 'Likely dangerous' };
  const label = $derived(report.stage === 'file' && report.verdict ? LABEL[report.verdict] : GRADE_TEXT[report.grade] ?? '');
  const tone = $derived(
    report.verdict === 'malicious' || report.verdict === 'suspicious'
      ? 'bad'
      : report.verdict === 'unknown' || report.verdict === 'partial' || report.verdict === 'failed'
        ? 'mid'
        : report.grade === 'A' || report.grade === 'B'
          ? 'ok'
          : report.grade === 'C'
            ? 'mid'
            : 'bad',
  );
  const stage = $derived.by(() => {
    if (progress) return `Checking… ${progress[0]} of ${progress[1]} file${progress[1] === 1 ? '' : 's'}`;
    if (report.stage !== 'file') return 'Link checked · the file is checked when it finishes';
    const bits = [];
    if (report.filesTotal > 1) bits.push(`${report.filesChecked} of ${report.filesTotal} files checked`);
    const ran = report.scanners?.filter((s) => s.status === 'ok' || s.status === 'found').map((s) => s.name.replace('Microsoft ', '')) ?? [];
    if (ran.length) bits.push(ran.join(', '));
    if (report.durationMs) bits.push(`${(report.durationMs / 1000).toFixed(1)}s`);
    return bits.join(' · ') || 'File checked';
  });
  const files = $derived(
    [...(report.files ?? [])].sort((a, b) => order(a) - order(b) || a.path.localeCompare(b.path)),
  );
  function order(f: ScanFile) {
    return { malicious: 0, suspicious: 1, unknown: 2, clean: 3 }[f.verdict] ?? 4;
  }
  const ICON: Record<string, string> = { good: 'check', info: 'info', warn: 'alert', bad: 'x' };
  const SICON: Record<string, string> = { ok: 'check', found: 'x', failed: 'alert', partial: 'alert', skipped: 'info', off: 'info' };

  async function cancel() {
    if (item) await api.safetyCancel(item.id).catch(() => {});
  }
  async function exportReport() {
    if (!item) return;
    try {
      await api.safetyExport(item.id);
      toast('Saved the security report next to the download', 'success');
    } catch (e) {
      toast(errorText(e), 'error');
    }
  }
  function copy(text: string) {
    void navigator.clipboard.writeText(text).then(() => toast('Copied', 'success', 1500));
  }
</script>

<div class="safety {tone}" class:compact>
  <button class="head" onclick={() => (expanded = !expanded)} aria-expanded={expanded} title="Why this result?">
    <span class="grade">{#if busy && report.stage !== 'file'}<span class="spinner"></span>{:else}{report.grade}{/if}</span>
    <span class="txt">
      <span class="verdict">{label} <span class="score">{report.grade} · {report.score}/100</span>{#if item?.held}<span class="held">Held for review</span>{/if}</span>
      {#if !compact}<span class="stage">{stage}</span>{/if}
    </span>
    <span class="why">{expanded ? 'Hide' : 'Why?'}<Icon name={expanded ? 'up' : 'down'} size={13} /></span>
  </button>
  {#if progress}
    <div class="prog"><span style="width:{progress[1] ? Math.min(100, (progress[0] / progress[1]) * 100) : 0}%"></span></div>
  {/if}
  {#if expanded}
    {#if item?.held}
      <button class="btn sm review" onclick={() => openReview(item!.id)}><Icon name="shield" size={13} />Review and decide</button>
    {/if}
    <ul class="list">
      {#each report.findings as f, i (i)}
        <li class={f.level}><span class="ic"><Icon name={ICON[f.level]} size={13} stroke={2.4} /></span><span class="ft">{f.text}</span>{#if f.points}<span class="pts">−{f.points}</span>{/if}</li>
      {/each}
    </ul>
    {#if report.scanners?.length}
      <div class="sec">Scanners</div>
      <ul class="scanners">
        {#each report.scanners as s, i (i)}
          <li class={s.status}><span class="ic"><Icon name={SICON[s.status] ?? 'info'} size={12} stroke={2.4} /></span><b>{s.name}</b><span class="d">{s.detail}</span></li>
        {/each}
      </ul>
    {/if}
    {#if report.sha256}
      <button class="sha mono" title="Copy SHA-256" onclick={() => copy(report.sha256)}>SHA-256 {report.sha256}<Icon name="copy" size={12} /></button>
    {/if}
    {#if files.length > 1 || (files.length === 1 && report.filesTotal > 1)}
      <button class="sec toggle" onclick={() => (showFiles = !showFiles)}>
        Files ({files.length}{report.filesTotal > files.length ? ` listed of ${report.filesTotal}` : ''})<Icon name={showFiles ? 'up' : 'down'} size={12} />
      </button>
      {#if showFiles}
        <ul class="files">
          {#each files.slice(0, 400) as f (f.path)}
            <li class={f.verdict}>
              <button class="fr" onclick={() => (openFile = openFile === f.path ? null : f.path)}>
                <span class="dot"></span>
                <span class="p" title={f.path}>{f.path}</span>
                <span class="k">{f.kind === 'other' ? '' : f.kind}</span>
                <span class="v">{LABEL[f.verdict] ?? f.verdict}</span>
              </button>
              {#if openFile === f.path}
                <div class="fd">
                  {#if f.size}<span>{bytes(f.size)}</span>{/if}
                  {#if f.signature}<span>Signature: {f.signature === 'Valid' ? `valid${f.signer ? ` (${f.signer})` : ''}` : f.signature === 'NotSigned' ? 'not signed' : f.signature}</span>{/if}
                  {#if f.sha256}<button class="sha mono" onclick={() => copy(f.sha256)}>SHA-256 {f.sha256}<Icon name="copy" size={11} /></button>{/if}
                  {#each f.findings as x, i (i)}<span class="x {x.level}">{x.text}</span>{/each}
                  {#if f.sha256}<button class="link" onclick={() => api.openLink(`https://www.virustotal.com/gui/file/${f.sha256}`)}>Look it up on VirusTotal</button>{/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
    <div class="actions">
      {#if progress}
        <button class="btn sm ghost" onclick={cancel}><Icon name="x" size={13} />Stop scan</button>
      {:else if onrescan}
        <button class="btn sm ghost" disabled={busy} onclick={onrescan}>{#if busy}<span class="spinner"></span>Checking…{:else}<Icon name="refresh" size={13} />Scan again{/if}</button>
      {/if}
      {#if item && report.stage === 'file'}
        <button class="btn sm ghost" onclick={exportReport}><Icon name="file" size={13} />Save report</button>
      {/if}
    </div>
    {#if report.stage === 'file'}<p class="disclaim">No scanner can promise a file is safe. This is what Haul's checks found.</p>{/if}
  {/if}
</div>

<style>
  .safety { --c: var(--ok); border: 1px solid color-mix(in srgb, var(--c) 35%, var(--line)); border-radius: 9px; background: color-mix(in srgb, var(--c) 7%, transparent); user-select: none; overflow: hidden; }
  .safety.mid { --c: var(--warn); }
  .safety.bad { --c: var(--danger); }
  .head { display: flex; align-items: center; gap: 10px; width: 100%; padding: 7px 10px; border: 0; background: none; cursor: pointer; text-align: left; color: var(--text); }
  .grade { width: 30px; height: 30px; display: grid; place-items: center; border-radius: 8px; flex-shrink: 0; font: 700 17px var(--font-display); color: #fff; background: var(--c); box-shadow: 0 0 12px color-mix(in srgb, var(--c) 45%, transparent); }
  .mid .grade { color: #1a1300; }
  .compact .grade { width: 24px; height: 24px; font-size: 14px; border-radius: 6px; }
  .compact .head { padding: 5px 8px; }
  .txt { flex: 1; display: flex; flex-direction: column; min-width: 0; }
  .verdict { font-weight: 600; font-size: 13px; display: flex; align-items: baseline; gap: 6px; flex-wrap: wrap; }
  .score { font-weight: 400; color: var(--text-3); font-size: 12px; font-variant-numeric: tabular-nums; }
  .held { font-size: 10.5px; font-weight: 700; padding: 1px 7px; border-radius: 99px; background: var(--c); color: #fff; }
  .stage { font-size: 11.5px; color: var(--text-3); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .why { display: flex; align-items: center; gap: 3px; font-size: 12px; color: var(--text-2); }
  .prog { height: 3px; margin: 0 10px 6px; border-radius: 3px; background: var(--surface-strong); overflow: hidden; }
  .prog span { display: block; height: 100%; background: var(--accent); transition: width 0.4s; }
  .review { margin: 0 10px 6px; }
  .list { list-style: none; margin: 0; padding: 2px 10px 8px 10px; display: flex; flex-direction: column; gap: 5px; user-select: text; }
  .list li { display: grid; grid-template-columns: 18px 1fr auto; gap: 6px; align-items: start; font-size: 12.5px; line-height: 1.35; }
  .ic { width: 17px; height: 17px; border-radius: 50%; display: grid; place-items: center; margin-top: 1px; }
  .good .ic, .scanners .ok .ic { background: color-mix(in srgb, var(--ok) 22%, transparent); color: var(--ok); }
  .info .ic, .scanners .off .ic, .scanners .skipped .ic { background: var(--surface-strong); color: var(--text-2); }
  .warn .ic, .scanners .failed .ic, .scanners .partial .ic { background: color-mix(in srgb, var(--warn) 22%, transparent); color: var(--warn); }
  .bad .ic, .scanners .found .ic { background: color-mix(in srgb, var(--danger) 22%, transparent); color: var(--danger); }
  .list .bad .ft { color: var(--text); font-weight: 600; }
  .pts { font-size: 11px; color: var(--text-3); font-variant-numeric: tabular-nums; }
  .sec { display: flex; align-items: center; gap: 4px; margin: 2px 10px 4px; font-size: 11px; font-weight: 600; color: var(--text-3); text-transform: uppercase; letter-spacing: 0.04em; background: none; border: 0; padding: 0; }
  .sec.toggle { cursor: pointer; }
  .sec.toggle:hover { color: var(--text); }
  .scanners { list-style: none; margin: 0 0 6px; padding: 0 10px; display: flex; flex-direction: column; gap: 4px; user-select: text; }
  .scanners li { display: grid; grid-template-columns: 18px auto 1fr; gap: 6px; align-items: center; font-size: 12px; }
  .scanners b { font-weight: 600; white-space: nowrap; }
  .scanners .d { color: var(--text-2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sha { display: flex; align-items: center; gap: 5px; max-width: calc(100% - 20px); margin: 0 10px 6px; font-size: 11px; color: var(--text-3); background: var(--surface-strong); border: 0; border-radius: 6px; padding: 3px 7px; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sha:hover { color: var(--text); }
  .files { list-style: none; margin: 0 10px 6px; padding: 0; max-height: 260px; overflow: auto; border: 1px solid var(--line); border-radius: 7px; user-select: text; }
  .files li { border-bottom: 1px solid var(--line); }
  .files li:last-child { border-bottom: 0; }
  .fr { display: grid; grid-template-columns: 8px 1fr auto auto; gap: 8px; align-items: center; width: 100%; padding: 5px 8px; background: none; border: 0; color: var(--text); text-align: left; cursor: pointer; font-size: 12px; }
  .fr:hover { background: var(--surface-strong); }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--ok); }
  .unknown .dot { background: var(--warn); }
  .suspicious .dot, .malicious .dot { background: var(--danger); }
  .p { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .k { color: var(--text-3); font-size: 11px; }
  .v { font-size: 11px; color: var(--text-2); }
  .malicious .v, .suspicious .v { color: var(--danger); font-weight: 600; }
  .fd { display: flex; flex-direction: column; gap: 3px; padding: 2px 10px 8px 24px; font-size: 11.5px; color: var(--text-2); }
  .fd .sha { margin: 0; }
  .fd .x.bad { color: var(--danger); }
  .fd .x.warn { color: var(--warn); }
  .fd .link { align-self: flex-start; }
  .actions { display: flex; gap: 6px; padding: 0 10px 8px; }
  .disclaim { margin: 0 10px 8px; font-size: 11px; color: var(--text-3); }
</style>
