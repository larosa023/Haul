<script lang="ts">
  // Asks for an archive's password, then extracts with it. The password isn't saved.
  import Modal from './Modal.svelte';
  import { api } from '../api';
  import { ui, toast, errorText } from '../state.svelte';

  let { id, wrong, name }: { id: number; wrong: boolean; name: string } = $props();
  let pw = $state('');
  let show = $state(false);
  let busy = $state(false);

  async function go() {
    if (!pw) return;
    busy = true;
    try {
      await api.extractNow(id, pw);
      ui.dialog = null;
    } catch (e) {
      toast(errorText(e), 'error');
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="Archive password" width={440} onclose={() => (ui.dialog = null)}>
  <div class="pw">
    <p class="muted">{#if wrong}<b class="bad">That password didn't work.</b> {/if}<b>{name}</b> is password-protected. Enter its password to extract it. Haul doesn't save it.</p>
    <div class="row">
      <!-- svelte-ignore a11y_autofocus -->
      <input class="input" type={show ? 'text' : 'password'} bind:value={pw} placeholder="Password" autofocus autocomplete="off" spellcheck="false" onkeydown={(e) => e.key === 'Enter' && go()} />
      <button class="btn ghost sm" onclick={() => (show = !show)}>{show ? 'Hide' : 'Show'}</button>
    </div>
    <p class="faint small">Nothing in the archive is touched until the password is confirmed. Files inside password-protected archives get scanned once they're extracted.</p>
  </div>
  {#snippet footer()}
    <span class="grow"></span>
    <button class="btn ghost" onclick={() => (ui.dialog = null)}>Cancel</button>
    <button class="btn primary" disabled={!pw || busy} onclick={go}>{#if busy}<span class="spinner"></span>{/if}Extract</button>
  {/snippet}
</Modal>

<style>
  .pw { display: flex; flex-direction: column; gap: 10px; }
  .pw p { margin: 0; font-size: 13px; }
  .row { display: flex; gap: 6px; }
  .row .input { flex: 1; }
  .bad { color: var(--danger); }
  .grow { flex: 1; }
</style>
