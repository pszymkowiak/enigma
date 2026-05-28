<script lang="ts">
  import { createEventDispatcher } from "svelte";
  const dispatch = createEventDispatcher();
</script>

<h2>Welcome to Enigma</h2>
<div class="card">
  <p>
    Enigma is a multi-cloud encrypted backup tool. To get started, you'll need to
    initialize a local keystore with a passphrase. The passphrase protects your
    encryption keys at rest and is required to back up or restore data.
  </p>
  <p>
    <strong>You will not be able to recover encrypted data if you forget your passphrase.</strong>
  </p>
  <button on:click={() => dispatch("start")}>Get started</button>
</div>
