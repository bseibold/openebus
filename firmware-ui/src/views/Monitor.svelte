<script lang="ts">
  import { onMount } from "svelte";
  import { monitor } from "../lib/monitor.svelte";
  import { matches, type Entry, type Filter } from "../lib/monitor";
  import { spacedHex, timeOfDay } from "../lib/format";
  import { i18n, t } from "../lib/i18n.svelte";

  let filter = $state<Filter>({ address: "", command: "" });
  let paused = $state(false);
  let frozen = $state<Entry[]>([]);

  // the connection takes one of the adapter's few slots: only while shown
  onMount(() => {
    monitor.start();
    return () => monitor.stop();
  });

  $effect(() => {
    if (!paused) frozen = monitor.entries;
  });

  const source = $derived(paused ? frozen : monitor.entries);
  const shown = $derived(source.filter((e) => matches(e, filter)).reverse());
</script>

<section class="card">
  <div class="row filters">
    <label>
      {t("monitor.address")}
      <input size="4" bind:value={filter.address} placeholder="08" />
    </label>
    <label>
      {t("monitor.command")}
      <input size="6" bind:value={filter.command} placeholder="5022" />
    </label>
    <button type="button" onclick={() => (paused = !paused)}>{t(paused ? "monitor.resume" : "monitor.pause")}</button>
    <button type="button" onclick={() => monitor.clear()}>{t("monitor.clear")}</button>
    {#if monitor.state !== "open"}
      <span class="muted" aria-live="polite"
        >{t(monitor.state === "connecting" ? "monitor.connecting" : "monitor.closed")}</span
      >
    {/if}
  </div>
</section>

<p class="muted small">{t("monitor.shown", { shown: shown.length, total: source.length })}</p>

<div class="table-wrap">
  <table>
    <thead>
      <tr>
        <th>{t("monitor.time")}</th><th>{t("monitor.from_to")}</th><th>{t("monitor.cmd")}</th><th
          >{t("monitor.data_response")}</th
        ><th>{t("monitor.note")}</th>
      </tr>
    </thead>
    <tbody>
      {#each shown as e, i (e.time + ":" + i)}
        <tr>
          <td class="num">{timeOfDay(e.time, i18n.lang)}</td>
          {#if e.kind === "telegram"}
            <td class="mono">{e.src} → {e.dst}</td>
            <td class="mono">{e.pb}{e.sb}</td>
            <td class="mono">
              {spacedHex(e.data ?? "")}{#if e.response != null}<br /><span class="muted">/ {spacedHex(e.response)}</span
                >{/if}
            </td>
            <td>
              {#if e.unanswered}<span class="muted" title={t("status.unanswered_hint")}>{t("monitor.unanswered")}</span
                >{/if}
              {#if e.rejected}<span class="muted" title={t("status.rejected_hint")}>{t("monitor.rejected")}</span>{/if}
            </td>
          {:else}
            <td colspan="2"></td>
            <td class="mono">{e.raw ? spacedHex(e.raw) : ""}</td>
            <td><span class="bad-text">{t("monitor.error")}: {e.error}</span></td>
          {/if}
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .filters {
    align-items: end;
  }
  label {
    display: grid;
    gap: 2px;
  }
  .small {
    font-size: 0.85rem;
    margin: 0;
  }
  .bad-text {
    color: var(--bad);
  }
  td {
    white-space: nowrap;
  }
  td.mono {
    white-space: normal;
  }
</style>
