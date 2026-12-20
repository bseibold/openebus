<script lang="ts">
  import { onMount } from "svelte";
  import { onRestart, trackDirty } from "../lib/restart.svelte";
  import Card from "../components/Card.svelte";
  import LoginForm from "../components/LoginForm.svelte";
  import { api, ApiError } from "../lib/api";
  import { device } from "../lib/device.svelte";
  import { parseHexByte } from "../lib/format";
  import { i18n, t } from "../lib/i18n.svelte";
  import {
    age,
    groupValues,
    validDeviceName,
    valueText,
    type DeviceSetting,
    type LibraryType,
    type ValuesResponse,
  } from "../lib/values";

  const REFRESH_MS = 10_000;

  let response = $state<ValuesResponse | null>(null);
  let loadError = $state<string | null>(null);
  let types = $state<LibraryType[]>([]);
  /** The update server's list of types could not be fetched. */
  let noCatalog = $state(false);

  // --- the device bindings being edited ---
  type Row = { address: string; name: string; type: string };
  let rows = $state<Row[]>([]);
  let editing = $state(false);
  let message = $state<{ ok: boolean; text: string } | null>(null);

  const groups = $derived(response ? groupValues(response) : []);

  const rowsValid = $derived.by(() => {
    const seen = new Set<number>();
    for (const r of rows) {
      const a = parseHexByte(r.address);
      if (a === null || seen.has(a) || !validDeviceName(r.name)) return false;
      seen.add(a);
    }
    return true;
  });

  function rowsFrom(devices: DeviceSetting[]): Row[] {
    return devices.map((d) => ({ address: d.address, name: d.name, type: d.type ?? "" }));
  }

  async function load() {
    try {
      response = await api.values(i18n.lang);
      loadError = null;
      if (!editing) rows = rowsFrom(response.devices);
    } catch (e) {
      loadError = e instanceof Error ? e.message : String(e);
    }
  }

  function loadLibrary() {
    api
      .library()
      .then((l) => {
        types = l.types;
        noCatalog = l.catalog === false;
      })
      .catch(() => {});
  }
  // after a restart the adapter may know other types (definitions removed or installed)
  onRestart(loadLibrary);
  trackDirty("values.devices", () => editing);

  onMount(() => {
    void load();
    loadLibrary();
    const timer = setInterval(() => void load(), REFRESH_MS);
    return () => clearInterval(timer);
  });

  // texts follow the interface language
  $effect(() => {
    void i18n.lang;
    void load();
  });

  function addRow() {
    editing = true;
    rows.push({ address: "", name: "", type: "" });
  }

  function removeRow(i: number) {
    editing = true;
    rows.splice(i, 1);
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!rowsValid) {
      message = { ok: false, text: t("values.invalid") };
      return;
    }
    const devices: DeviceSetting[] = rows.map((r) => ({
      address: parseHexByte(r.address)!.toString(16).padStart(2, "0"),
      name: r.name,
      ...(r.type ? { type: r.type } : {}),
    }));
    try {
      rows = rowsFrom(await api.setDevices(devices));
      editing = false;
      message = { ok: true, text: t("values.saved") };
      await load();
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) void device.refresh();
      message = { ok: false, text: t("error.request", { error: err instanceof Error ? err.message : String(err) }) };
    }
  }

  function typeTitle(name: string): string {
    const type = types.find((x) => x.name === name);
    const title = type?.title || name;
    return type?.installed === false ? `${title} ${t("values.not_installed")}` : title;
  }
</script>

<div class="stack">
  {#if loadError}<p class="banner bad" role="alert">{t("error.request", { error: loadError })}</p>{/if}

  <Card title={t("values.devices")}>
    <p class="muted hint">{t("values.devices_hint")}</p>
    {#if device.locked}
      <LoginForm />
    {:else}
      <form class="stack" onsubmit={save}>
        {#if rows.length > 0}
          <div class="table-wrap">
            <table>
              <thead>
                <tr><th>{t("values.address")}</th><th>{t("values.name")}</th><th>{t("values.type")}</th><th></th></tr>
              </thead>
              <tbody>
                {#each rows as row, i (i)}
                  <tr>
                    <td>
                      <input
                        class="mono"
                        size="3"
                        aria-label={t("values.address")}
                        bind:value={row.address}
                        oninput={() => (editing = true)}
                        aria-invalid={parseHexByte(row.address) === null}
                      />
                    </td>
                    <td>
                      <input
                        size="14"
                        aria-label={t("values.name")}
                        bind:value={row.name}
                        oninput={() => (editing = true)}
                        aria-invalid={!validDeviceName(row.name)}
                      />
                    </td>
                    <td>
                      <select aria-label={t("values.type")} bind:value={row.type} onchange={() => (editing = true)}>
                        <option value="">{t("values.no_type")}</option>
                        {#each types as type (type.name)}
                          <option value={type.name}>{type.title || type.name}</option>
                        {/each}
                      </select>
                    </td>
                    <td
                      ><button type="button" class="small" onclick={() => removeRow(i)}>{t("values.remove")}</button
                      ></td
                    >
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
        {#if noCatalog}
          <p class="muted">{t("values.no_catalog")}</p>
        {/if}
        <div class="row">
          <button type="button" onclick={addRow}>{t("values.add")}</button>
          <button type="submit" disabled={!editing || !rowsValid}>{t("values.save")}</button>
        </div>
        {#if message}<p class="banner {message.ok ? 'ok' : 'bad'}" role={message.ok ? "status" : "alert"}>
            {message.text}
          </p>{/if}
      </form>
    {/if}
  </Card>

  {#if response}
    {#if response.dropped > 0}<p class="banner bad" role="alert">{t("values.dropped", { n: response.dropped })}</p>{/if}
    {#if groups.length === 0}
      <p class="muted">{t("values.none")}</p>
    {/if}
    {#each groups as group (group.device)}
      {@const bound = response.devices.find((d) => d.name === group.device)}
      <Card title={bound?.type ? `${group.device} · ${typeTitle(bound.type)}` : group.device}>
        {#each group.categories as cat (cat.category?.name ?? "")}
          <details open={!cat.category?.collapsed}>
            <summary
              >{cat.category?.title ?? t("values.other")} <span class="muted">({cat.values.length})</span></summary
            >
            <div class="table-wrap">
              <table class="values">
                <colgroup><col /><col class="value" /><col class="seen" /></colgroup>
                <thead>
                  <tr><th>{t("values.name")}</th><th>{t("values.value")}</th><th>{t("values.seen")}</th></tr>
                </thead>
                <tbody>
                  {#each cat.values as v, i (i)}
                    <tr>
                      <td title={v.name}>{v.text ?? v.name}</td>
                      <td class="num">{valueText(v, i18n.lang)}</td>
                      <td class="muted">{age(v.age_s)}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          </details>
        {/each}
      </Card>
    {/each}
    <p class="muted">{t("values.count", { n: response.count })}</p>
  {/if}
</div>

<style>
  /* one table per category: fixed column widths, so the columns of all
     categories line up */
  table.values {
    table-layout: fixed;
  }
  col.value {
    width: 35%;
  }
  col.seen {
    width: 4.5rem;
  }
  table.values td {
    overflow-wrap: anywhere;
  }
</style>
