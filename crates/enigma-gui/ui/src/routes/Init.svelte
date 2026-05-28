<script lang="ts">
  import { createEventDispatcher } from "svelte";
  import { api } from "../lib/invoke";

  const dispatch = createEventDispatcher();
  let passphrase = "";
  let confirm = "";
  let busy = false;
  let error: string | null = null;

  async function submit() {
    error = null;
    if (passphrase.length < 8) {
      error = "Passphrase must be at least 8 characters.";
      return;
    }
    if (passphrase !== confirm) {
      error = "Passphrases do not match.";
      return;
    }
    busy = true;
    try {
      await api.init(passphrase);
      dispatch("initialized");
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<h2>Initialize Enigma</h2>
<div class="card">
  <label for="pp">Passphrase</label>
  <input id="pp" type="password" bind:value={passphrase} autocomplete="new-password" />

  <label for="pp2">Confirm passphrase</label>
  <input id="pp2" type="password" bind:value={confirm} autocomplete="new-password" />

  {#if error}<div class="error">{error}</div>{/if}

  <button on:click={submit} disabled={busy}>
    {busy ? "Initializing…" : "Initialize"}
  </button>
</div>
