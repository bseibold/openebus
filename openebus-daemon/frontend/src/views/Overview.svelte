<script lang="ts">
  import { live } from "../lib/live.svelte";
  import { age, dateTime, formatValue } from "../lib/format";
  import { groupByCategory, heatingCop, valueLabel } from "../lib/values";
  import { i18n, t } from "../lib/i18n.svelte";

  /** Values older than this are shown dimmed (the controller reads some only now and then). */
  const STALE_MS = 15 * 60 * 1000;

  const groups = $derived(groupByCategory(live.values, live.categories, i18n.lang));
  const cop = $derived(heatingCop(live.values));
  /** True if all items of a group come from one device: then it is named once in the heading. */
  const singleDevice = (items: { device: string }[]) => items.every((i) => i.device === items[0]?.device);

  /** Open/closed state chosen by the user per category; the category default applies otherwise. */
  const STORAGE_KEY = "openebus-daemon.overview.open";
  function loadOpen(): Record<string, boolean> {
    try {
      const parsed: unknown = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}");
      return parsed && typeof parsed === "object" ? (parsed as Record<string, boolean>) : {};
    } catch {
      return {};
    }
  }
  const userOpen = $state<Record<string, boolean>>(loadOpen());
  const isOpen = (group: { name: string; collapsed: boolean }) => userOpen[group.name] ?? !group.collapsed;
  function toggled(name: string, event: Event) {
    const open = (event.currentTarget as HTMLDetailsElement).open;
    if (userOpen[name] === open) return;
    userOpen[name] = open;
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(userOpen));
    } catch {
      // storage unavailable: the choice holds until reload
    }
  }
</script>

<h1>{t("route.overview")}</h1>
{#if groups.length === 0}
  <p class="muted">{t("overview.no_values")}</p>
{/if}
<div class="grid">
  {#each groups as group (group.name)}
    <section class="card">
      <details open={isOpen(group)} ontoggle={(e) => toggled(group.name, e)}>
        <summary>
          <h2>{group.title}</h2>
          <span class="muted small">{group.items.length}{singleDevice(group.items) ? ` · ${group.items[0]?.device}` : ""}</span>
        </summary>
        <table class="values">
          <tbody>
            {#if group.name === "power" && cop}
              <tr>
                <th scope="row">{t("overview.cop")} <span class="muted small">{t("overview.computed")}</span></th>
                <td class="num">{formatValue(cop.cop, null, null, i18n.lang)}</td>
                <td class="muted small" title={dateTime(cop.time, i18n.lang)}>{age(cop.time, live.now, i18n.lang)}</td>
              </tr>
            {/if}
            {#each group.items as item (item.device + "." + item.value.name)}
              <tr class:stale={live.now - item.value.time > STALE_MS}>
                <th scope="row" title={t("overview.technical_name", { name: item.value.name })}>
                  {item.title}
                  {#if !singleDevice(group.items)}<span class="muted small">{item.device}</span>{/if}
                </th>
                <td class="num">{formatValue(item.value.value, item.value.unit, valueLabel(item.value, i18n.lang), i18n.lang)}</td>
                <td class="muted small" title={dateTime(item.value.time, i18n.lang)}>{age(item.value.time, live.now, i18n.lang)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </details>
    </section>
  {/each}
</div>

<style>
  summary {
    display: flex;
    align-items: baseline;
    gap: 10px;
    cursor: pointer;
    list-style: none;
  }
  summary::-webkit-details-marker {
    display: none;
  }
  summary::before {
    content: "▸";
    color: var(--text-muted);
    transition: transform 0.15s;
  }
  details[open] > summary::before {
    transform: rotate(90deg);
  }
  details[open] > summary {
    margin-bottom: 8px;
  }
  .values {
    width: 100%;
  }
  .values th {
    font-weight: normal;
    text-align: left;
    word-break: break-word;
  }
  .values th .small {
    margin-left: 4px;
  }
  .values td.num {
    text-align: right;
    white-space: nowrap;
  }
  .values td.small {
    text-align: right;
    white-space: nowrap;
    width: 4.5em;
  }
  tr.stale {
    opacity: 0.55;
  }
</style>
