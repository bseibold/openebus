<script lang="ts">
  import type { Snippet } from "svelte";

  let { kind = "neutral", children }: { kind?: "neutral" | "ok" | "warn" | "bad"; children: Snippet } = $props();
</script>

<span class="badge {kind === 'neutral' ? '' : kind}">{@render children()}</span>
