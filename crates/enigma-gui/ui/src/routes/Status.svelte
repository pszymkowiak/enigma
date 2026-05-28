<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/invoke";
  import type { StatusInfo } from "../lib/types";

  let status: StatusInfo | null = null;
  let error: string | null = null;

  onMount(async () => {
    try {
      status = await api.status("");
    } catch (e) {
      error = String(e);
    }
  });
</script>

<h2>Status</h2>
{#if error}
  <div class="error">{error}</div>
{:else if status}
  <div class="card">
    <h3>Latest backup</h3>
    {#if status.latest}
      <ul>
        <li>ID: <code>{status.latest.id}</code></li>
        <li>Source: {status.latest.source_path}</li>
        <li>Status: <strong>{status.latest.status}</strong></li>
        <li>Files: {status.latest.total_files}</li>
        <li>Bytes: {status.latest.total_bytes.toLocaleString()}</li>
        <li>Chunks: {status.latest.total_chunks} ({status.latest.dedup_chunks} deduped)</li>
        <li>Created: {status.latest.created_at}</li>
      </ul>
    {:else}
      <p>No backups yet.</p>
    {/if}
  </div>

  <div class="card">
    <h3>Storage providers</h3>
    {#if status.providers.length === 0}
      <p>No providers configured.</p>
    {:else}
      <table>
        <thead>
          <tr>
            <th>Name</th>
            <th>Type</th>
            <th>Bucket</th>
            <th>Region</th>
            <th>Weight</th>
          </tr>
        </thead>
        <tbody>
          {#each status.providers as p}
            <tr>
              <td>{p.name}</td>
              <td><code>{p.provider_type}</code></td>
              <td>{p.bucket}</td>
              <td>{p.region ?? "—"}</td>
              <td>{p.weight}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  </div>
{/if}
