<script lang="ts">
  import Card from "../components/Card.svelte";
  import { live } from "../lib/live.svelte";
  import { formatValue, spacedHex, timeOfDay } from "../lib/format";
  import { matches, valueLabel, type TelegramFilter } from "../lib/values";
  import { i18n, t } from "../lib/i18n.svelte";
  import type { TelegramInfo } from "../lib/api/types";

  let filter = $state<TelegramFilter>({ address: "", command: "", text: "", decoded: "all" });
  let paused = $state(false);
  let frozen = $state<TelegramInfo[]>([]);

  function togglePause() {
    if (!paused) frozen = live.telegrams;
    paused = !paused;
  }

  const shown = $derived(
    (paused ? frozen : live.telegrams)
      .filter((t) => matches(t, filter))
      .slice(-200)
      .reverse(),
  );
</script>

<h1>{t("route.monitor")}</h1>
<Card title={t("monitor.filter")}>
  <div class="row filters">
    <label>{t("monitor.address")} <input type="text" size="4" placeholder="08" bind:value={filter.address} /></label>
    <label>{t("monitor.command")} <input type="text" size="6" placeholder="5022" bind:value={filter.command} /></label>
    <label>{t("monitor.device_value")} <input type="text" size="14" bind:value={filter.text} /></label>
    <label>
      {t("monitor.decoded")}
      <select bind:value={filter.decoded}>
        <option value="all">{t("monitor.all")}</option>
        <option value="yes">{t("monitor.only_decoded")}</option>
        <option value="no">{t("monitor.not_decoded")}</option>
      </select>
    </label>
    <button type="button" onclick={togglePause} aria-pressed={paused}>{paused ? t("monitor.resume") : t("monitor.pause")}</button>
  </div>
</Card>
<p class="muted small">{t("monitor.shown", { shown: shown.length, total: live.telegrams.length })}</p>
<div class="table-wrap">
  <table class="telegrams">
    <thead>
      <tr>
        <th>{t("monitor.time")}</th><th>{t("monitor.from_to")}</th><th>{t("monitor.cmd")}</th><th>{t("monitor.data_response")}</th><th
          >{t("monitor.decoded")}</th
        >
      </tr>
    </thead>
    <tbody>
      {#each shown as tg, i (tg.time + ":" + i)}
        <tr>
          <td class="num">{timeOfDay(tg.time, i18n.lang)}</td>
          <td class="mono">{tg.src} → {tg.dst}</td>
          <td class="mono">{tg.pb}{tg.sb}</td>
          <td class="mono">
            {spacedHex(tg.data)}{#if tg.response != null}<br /><span class="muted">/ {spacedHex(tg.response)}</span>{/if}
          </td>
          <td>
            {#if tg.unanswered}
              <span class="muted" title={t("system.unanswered_hint")}>{t("monitor.unanswered")}</span>
            {/if}
            {#if tg.rejected}
              <span class="muted" title={t("system.rejected_hint")}>{t("monitor.rejected")}</span>
            {/if}
            {#if tg.device}
              <span class="muted">{tg.device}:</span>
              {#each tg.readings as r, j (j)}{j > 0 ? ", " : ""}<span title={r.text ? (r.text[i18n.lang] ?? r.text.en) : undefined}>{r.name}</span> = {formatValue(r.value, r.unit, valueLabel(r, i18n.lang), i18n.lang)}{/each}
            {/if}
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .filters {
    flex-wrap: wrap;
    gap: 12px;
    align-items: end;
  }
  .telegrams td {
    vertical-align: top;
  }
</style>
