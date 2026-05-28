<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/invoke";
  import type { BackupInfo } from "../lib/types";

  let backups: BackupInfo[] = [];
  let error: string | null = null;

  onMount(async () => {
    try {
      backups = await api.list("");
    } catch (e) {
      error = String(e);
    }
  });
</script>

<h2>Backups</h2>
<div class="card">
  {#if error}<div class="error">{error}</div>{/if}
  {#if backups.length === 0}
    <p>No backups yet.</p>
  {:else}
    <table>
      <thead>
        <tr>
          <th>ID</th>
          <th>Source</th>
          <th>Status</th>
          <th>Files</th>
          <th>Bytes</th>
          <th>Chunks (dedup)</th>
          <th>Created</th>
        </tr>
      </thead>
      <tbody>
        {#each backups as b}
          <tr>
            <td><code>{b.id.slice(0, 8)}</code></td>
            <td>{b.source_path}</td>
            <td>{b.status}</td>
            <td>{b.total_files}</td>
            <td>{b.total_bytes.toLocaleString()}</td>
            <td>{b.total_chunks} ({b.dedup_chunks})</td>
            <td>{b.created_at}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</div>
