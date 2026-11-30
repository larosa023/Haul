<script lang="ts">
  // A download the safety scan flagged and Haul paused: what was found, links to research each
  // file, and the choice to continue or delete. Nothing in it has been opened or run.
  import Modal from './Modal.svelte';
  import Icon from './Icon.svelte';
  import { api, type ScanFile } from '../api';
  import { app, ui, toast, errorText } from '../state.svelte';
  import { bytes } from '../format.js';

  let { id }: { id: number } = $props();
  const it = $derived(app.items[id]);
  const r = $derived(it?.safety);
  const flagged = $derived((r?.files ?? []).filter((f) => f.verdict === 'malicious' || f.verdict === 'suspicious'));
  const label = $derived(r?.verdict === 'malicious' ? 'Malicious' : 'Suspicious');
  let confirmDelete = $state(false);
  let busy = $state(false);

  function close() {
    ui.dialog = null;
  }
  async function cont() {
    busy = true;
    try {
      await api.safetyRelease(id);
      toast('Continuing. Haul still won’t run anything for you.', 'info');
      close();
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      busy = false;
    }
  }
  async function del() {
    if (!confirmDelete) {
      confirmDelete = true;
      return;
    }
    busy = true;
    try {
      await api.remove([id], true);
      toast('Deleted the download and its files', 'success');
      close();
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      busy = false;
    }
  }
  function copy(text: string) {
    void navigator.clipboard.writeText(text).then(() => toast('Copied', 'success', 1500));
  }
  const base = (f: ScanFile) => f.path.split(/[\/›]/).pop()?.trim() ?? f.path;
  const vt = (sha: string) => api.openLink(`https://www.virustotal.com/gui/file/${sha}`);
  const web = (f: ScanFile) => api.openLink(`https://duckduckgo.com/?q=${encodeURIComponent(`"${base(f)}"${f.sha256 ? ` ${f.sha256}` : ''} malware`)}`);
  const reasons = (f: ScanFile) => f.findings.filter((x) => x.level === 'bad' || x.level === 'warn');
</script>

{#if it && r}
  <Modal title="Held for review" width={680} onclose={close}>
    <div class="rv">
      <div class="top {r.verdict}">
        <span class="badge"><Icon name="shield" size={18} stroke={2.2} /></span>
        <div class="txt">
          <b>{label} · {it.name}</b>
          <span>Haul paused this download before extracting, opening{it.kind === 'torrent' ? ' or seeding' : ''} it. Nothing in it has been run. Look into it, then choose.</span>
        </div>
        <span class="grade g{r.grade}">{r.grade}</span>
      </div>

      {#if r.defender === 'threat'}
        <p class="note bad"><Icon name="alert" size={14} />Microsoft Defender found a threat. Defender may already have quarantined the file; check Windows Security › Protection history.</p>
      {/if}

      <h4>Flagged {flagged.length === 1 ? 'file' : `files (${flagged.length})`}</h4>
      <ul class="files">
        {#each flagged.slice(0, 30) as f (f.path)}
          <li class={f.verdict}>
            <div class="fh">
              <span class="pill {f.verdict}">{f.verdict === 'malicious' ? 'Malicious' : 'Suspicious'}</span>
              <span class="path" title={f.path}>{f.path}</span>
              {#if f.size}<span class="size">{bytes(f.size)}</span>{/if}
            </div>
            <ul class="why">
              {#each reasons(f) as x, i (i)}<li class={x.level}>{x.text}</li>{/each}
              {#if f.signature === 'Valid'}<li class="info">Signed by {f.signer || 'a trusted publisher'}</li>{/if}
            </ul>
            <div class="acts">
              {#if f.sha256}
                <button class="sha mono" title="Copy SHA-256" onclick={() => copy(f.sha256)}>SHA-256 {f.sha256.slice(0, 16)}…<Icon name="copy" size={12} /></button>
                <button class="btn sm ghost" title="Look the file's SHA-256 up on VirusTotal (the file isn't uploaded)" onclick={() => vt(f.sha256)}>VirusTotal</button>
              {/if}
              <button class="btn sm ghost" onclick={() => web(f)}><Icon name="search" size={13} />Search the web</button>
            </div>
          </li>
        {:else}
          <li class="suspicious"><ul class="why">{#each r.findings.filter((x) => x.level === 'bad') as x, i (i)}<li class="bad">{x.text}</li>{/each}</ul></li>
        {/each}
      </ul>
      {#if flagged.length > 30}<p class="muted small">…and {flagged.length - 30} more in the download's security report.</p>{/if}

      <p class="faint small">“Search the web” and VirusTotal only send the file's name and fingerprint (SHA-256), never the file. Continuing doesn't make a file safe: it only lets Haul carry on (extract{it.kind === 'torrent' ? ', seed' : ''} and notify). Haul never runs downloads by itself.</p>
    </div>
    {#snippet footer()}
      <button class="btn danger" disabled={busy} onclick={del}>{#if confirmDelete}Click again to delete the files{:else}<Icon name="trash" size={14} />Delete download and files{/if}</button>
      <button class="btn ghost" onclick={() => api.reveal(id)}><Icon name="folder" size={14} />Show in folder</button>
      <span class="grow"></span>
      <!-- svelte-ignore a11y_autofocus -->
      <button class="btn ghost" autofocus onclick={close}>Keep held</button>
      <button class="btn primary" disabled={busy} onclick={cont}>Continue</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .rv { display: flex; flex-direction: column; gap: 10px; }
  .top { --c: var(--warn); display: flex; align-items: center; gap: 12px; padding: 12px 14px; border-radius: 10px; border: 1px solid color-mix(in srgb, var(--c) 45%, var(--line)); background: color-mix(in srgb, var(--c) 9%, transparent); }
  .top.malicious { --c: var(--danger); }
  .badge { width: 34px; height: 34px; border-radius: 9px; display: grid; place-items: center; background: var(--c); color: #fff; flex-shrink: 0; box-shadow: 0 0 14px color-mix(in srgb, var(--c) 45%, transparent); }
  .txt { flex: 1; display: flex; flex-direction: column; gap: 3px; min-width: 0; font-size: 12.5px; color: var(--text-2); }
  .txt b { color: var(--text); font-size: 13.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .grade { font: 700 20px var(--font-display); color: var(--c); }
  h4 { margin: 4px 0 0; font-size: 12px; font-weight: 600; color: var(--text-2); text-transform: uppercase; letter-spacing: 0.04em; }
  .files { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 8px; max-height: 46vh; overflow: auto; }
  .files > li { border: 1px solid var(--line); border-radius: 9px; padding: 9px 11px; background: var(--surface); display: flex; flex-direction: column; gap: 6px; }
  .files > li.malicious { border-color: color-mix(in srgb, var(--danger) 45%, var(--line)); }
  .fh { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .path { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; font-size: 12.5px; }
  .size { font-size: 11.5px; color: var(--text-3); }
  .pill { font-size: 10.5px; font-weight: 700; padding: 2px 7px; border-radius: 99px; background: color-mix(in srgb, var(--warn) 22%, transparent); color: var(--warn); flex-shrink: 0; }
  .pill.malicious { background: color-mix(in srgb, var(--danger) 22%, transparent); color: var(--danger); }
  .why { margin: 0; padding-left: 18px; display: flex; flex-direction: column; gap: 2px; font-size: 12px; color: var(--text-2); }
  .why li.bad { color: var(--text); }
  .acts { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .sha { display: inline-flex; align-items: center; gap: 5px; font-size: 11px; color: var(--text-3); background: var(--surface-strong); border: 0; border-radius: 6px; padding: 3px 7px; cursor: pointer; }
  .sha:hover { color: var(--text); }
  .note { display: flex; gap: 6px; align-items: center; margin: 0; font-size: 12.5px; }
  .note.bad { color: var(--danger); }
  .grow { flex: 1; }
  .btn.danger { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 40%, var(--line)); background: transparent; }
  .btn.danger:hover { background: color-mix(in srgb, var(--danger) 12%, transparent); }
</style>
