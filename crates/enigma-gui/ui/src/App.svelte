<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "./lib/invoke";
  import Welcome from "./routes/Welcome.svelte";
  import Init from "./routes/Init.svelte";
  import Backup from "./routes/Backup.svelte";
  import Restore from "./routes/Restore.svelte";
  import BackupList from "./routes/BackupList.svelte";
  import Status from "./routes/Status.svelte";
  import ConfigView from "./routes/ConfigView.svelte";

  let route: string = "welcome";
  let initialized = false;
  let loading = true;

  onMount(async () => {
    try {
      initialized = await api.isInitialized();
      route = initialized ? "backup" : "init";
    } catch (e) {
      console.error("Failed to check init state:", e);
    } finally {
      loading = false;
    }
  });

  function nav(target: string) {
    route = target;
  }

  function onInitialized() {
    initialized = true;
    route = "backup";
  }
</script>

<div class="layout">
  <aside class="sidebar">
    <h1>Enigma</h1>
    {#if initialized}
      <a class="nav-item" class:active={route === "backup"} on:click={() => nav("backup")}>Backup</a>
      <a class="nav-item" class:active={route === "restore"} on:click={() => nav("restore")}>Restore</a>
      <a class="nav-item" class:active={route === "list"} on:click={() => nav("list")}>Backups</a>
      <a class="nav-item" class:active={route === "status"} on:click={() => nav("status")}>Status</a>
      <a class="nav-item" class:active={route === "config"} on:click={() => nav("config")}>Config</a>
    {:else}
      <a class="nav-item" class:active={route === "welcome"} on:click={() => nav("welcome")}>Welcome</a>
      <a class="nav-item" class:active={route === "init"} on:click={() => nav("init")}>Initialize</a>
    {/if}
  </aside>

  <main class="main">
    {#if loading}
      <p>Loading…</p>
    {:else if route === "welcome"}
      <Welcome on:start={() => nav("init")} />
    {:else if route === "init"}
      <Init on:initialized={onInitialized} />
    {:else if route === "backup"}
      <Backup />
    {:else if route === "restore"}
      <Restore />
    {:else if route === "list"}
      <BackupList />
    {:else if route === "status"}
      <Status />
    {:else if route === "config"}
      <ConfigView />
    {/if}
  </main>
</div>

<style>
  .nav-item {
    user-select: none;
  }
</style>
