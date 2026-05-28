<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { api } from "../lib/invoke";
  import type { BackupResult } from "../lib/types";

  let path = "";
  let passphrase = "";
  let busy = false;
  let error: string | null = null;
  let result: BackupResult | null = null;

  async function pick() {
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected === "string") {
      path = selected;
    }
  }

  async function pickFile() {
    const selected = await open({ multiple: false });
    if (typeof selected === "string") {
      path = selected;
    }
  }

  async function run() {
    error = null;
    result = null;
    if (!path) {
      error = "Choose a file or folder to back up.";
      return;
    }
    if (!passphrase) {
      error = "Enter your passphrase.";
      return;
    }
    busy = true;
    try {
      result = await api.backup(path, passphrase);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<h2>Backup</h2>
<div class="card">
  <label>Source path</label>
  <input type="text" bind:value={path} placeholder="/path/to/file or folder" />
  <div style="display: flex; gap: 8px; margin-bottom: 12px;">
    <button class="secondary" on:click={pickFile}>Choose file…</button>
    <button class="secondary" on:click={pick}>Choose folder…</button>
  </div>

  <label>Passphrase</label>
  <input type="password" bind:value={passphrase} />

  {#if error}<div class="error">{error}</div>{/if}

  {#if result}
    <div class="success">
      <strong>Backup complete</strong>
      <ul style="margin: 6px 0 0; padding-left: 20px;">
        <li>ID: <code>{result.backup_id}</code></li>
        <li>{result.files} files, {result.total_bytes.toLocaleString()} bytes</li>
        <li>{result.total_chunks} chunks ({result.dedup_chunks} deduped)</li>
      </ul>
    </div>
  {/if}

  <button on:click={run} disabled={busy}>
    {busy ? "Backing up…" : "Run backup"}
  </button>
</div>
