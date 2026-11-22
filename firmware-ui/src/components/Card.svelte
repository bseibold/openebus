<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, actions, children }: { title: string; actions?: Snippet; children: Snippet } = $props();
</script>

<section class="card">
  <header>
    <h2>{title}</h2>
    {#if actions}{@render actions()}{/if}
  </header>
  {@render children()}
</section>
