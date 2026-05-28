<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/invoke";
  import type { ConfigView } from "../lib/types";

  let config: ConfigView | null = null;
  let error: string | null = null;

  onMount(async () => {
    try {
      config = await api.getConfig();
    } catch (e) {
      error = String(e);
    }
  });
</script>

<h2>Configuration</h2>
{#if error}
  <div class="error">{error}</div>
{:else if config}
  <div class="card">
    <h3>Summary</h3>
    <ul>
      <li>Config path: <code>{config.config_path}</code></li>
      <li>Database: <code>{config.db_path}</code></li>
      <li>Key provider: <code>{config.key_provider}</code></li>
      <li>Keyfile: <code>{config.keyfile_path}</code></li>
      <li>Chunk strategy: <code>{config.chunk_strategy}</code></li>
      <li>Distribution: <code>{config.distribution}</code></li>
      <li>
        Compression:
        {config.compression_enabled ? `on (level ${config.compression_level})` : "off"}
      </li>
      <li>Replication factor: {config.replication_factor}</li>
    </ul>
  </div>

  <div class="card">
    <h3>Raw TOML</h3>
    <pre>{config.raw_toml}</pre>
  </div>
{/if}
