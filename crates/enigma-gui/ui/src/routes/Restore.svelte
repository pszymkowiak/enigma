<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import { api } from "../lib/invoke";
  import type { BackupInfo } from "../lib/types";

  let backups: BackupInfo[] = [];
  let selectedId = "";
  let dest = "";
  let passphrase = "";
  let busy = false;
  let error: string | null = null;
  let success = false;

  async function load() {
    try {
      backups = await api.list("");
    } catch (e) {
      error = String(e);
    }
  }

  onMount(load);

  async function pickDest() {
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected === "string") {
      dest = selected;
    }
  }

  async function run() {
    error = null;
    success = false;
    if (!selectedId) {
      error = "Choose a backup to restore.";
      return;
    }
    if (!dest) {
      error = "Choose a destination directory.";
      return;
    }
    if (!passphrase) {
      error = "Enter your passphrase.";
      return;
    }
    busy = true;
    try {
      await api.restore(selectedId, dest, passphrase);
      success = true;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<h2>Restore</h2>
<div class="card">
  <label>Backup</label>
  <select bind:value={selectedId} style="width:100%; padding: 8px 12px; background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 4px; margin-bottom: 12px;">
    <option value="">— Choose a backup —</option>
    {#each backups as b}
      <option value={b.id}>{b.id.slice(0, 8)} · {b.source_path} · {b.created_at}</option>
    {/each}
  </select>

  <label>Destination directory</label>
  <input type="text" bind:value={dest} placeholder="/restore/here" />
  <button class="secondary" on:click={pickDest} style="margin-bottom: 12px;">Choose folder…</button>

  <label>Passphrase</label>
  <input type="password" bind:value={passphrase} />

  {#if error}<div class="error">{error}</div>{/if}
  {#if success}<div class="success">Restore complete.</div>{/if}

  <button on:click={run} disabled={busy}>
    {busy ? "Restoring…" : "Run restore"}
  </button>
</div>
