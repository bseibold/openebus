<script lang="ts">
  /** Device definitions on the adapter: list, upload, download again, remove. */
  import { onMount } from "svelte";
  import Card from "./Card.svelte";
  import { api, ApiError, type Definitions } from "../lib/api";
  import { device } from "../lib/device.svelte";
  import { onRestart, trackDirty } from "../lib/restart.svelte";
  import { bytes } from "../lib/format";
  import { t, i18n } from "../lib/i18n.svelte";

  let defs = $state<Definitions | null>(null);
  let files = $state<FileList | null>(null);
  let busy = $state(false);
  /** A download from the server runs in the background. */
  let downloading = $state(false);
  let message = $state<{ ok: boolean; text: string } | null>(null);

  async function load() {
    try {
      defs = await api.definitions();
    } catch (e) {
      fail(e);
    }
  }

  onMount(load);
  // a factory reset removes them all, a restart frees removed ones' space
  onRestart(() => void load());
  trackDirty("definitions", () => busy || !!files?.length);

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) void device.refresh();
    message = { ok: false, text: t("error.request", { error: e instanceof Error ? e.message : String(e) }) };
  }

  async function upload(e: SubmitEvent) {
    e.preventDefault();
    const file = files?.[0];
    if (!file) return;
    busy = true;
    message = null;
    try {
      const r = await api.uploadDefinition(new Uint8Array(await file.arrayBuffer()));
      message = r.unchanged
        ? { ok: true, text: t("defs.unchanged", { name: r.name }) }
        : { ok: true, text: t("defs.installed", { name: r.name, size: bytes(r.bytes ?? 0, i18n.lang) }) };
      files = null;
      await load();
    } catch (err) {
      fail(err);
    } finally {
      busy = false;
    }
  }

  /** Starts the download and follows it until the types are installed or failed (at most 30 s). */
  async function download(types: string[]) {
    busy = true;
    downloading = true;
    message = null;
    try {
      await api.downloadDefinitions(types);
      for (let i = 0; i < 15; i++) {
        await new Promise((r) => setTimeout(r, 2000));
        await load();
        const pending = defs?.missing.some((m) => types.includes(m) && !defs?.problems.some((p) => p.name === m));
        if (!pending && i >= 1) break;
      }
    } catch (err) {
      fail(err);
    } finally {
      busy = false;
      downloading = false;
    }
  }

  async function remove(name: string) {
    if (!confirm(t("defs.remove_confirm", { name }))) return;
    busy = true;
    message = null;
    try {
      await api.removeDefinition(name);
      message = { ok: true, text: t("defs.removed", { name }) };
      await load();
    } catch (err) {
      fail(err);
    } finally {
      busy = false;
    }
  }
</script>

<Card title={t("defs.title")}>
  <div class="stack form">
    <p class="muted" style="margin:0">{t("defs.hint")}</p>
    {#if defs && !defs.available}
      <p class="banner" role="status" style="margin:0">{t("defs.unavailable")}</p>
    {:else if defs}
      <p class="muted" style="margin:0">
        {t("defs.space", {
          used: bytes(defs.size - defs.free, i18n.lang),
          size: bytes(defs.size, i18n.lang),
          free: bytes(defs.free, i18n.lang),
        })}
      </p>
      {#if defs.installed.length === 0}
        <p class="muted" style="margin:0">{t("defs.none")}</p>
      {:else}
        <div class="table-wrap">
          <table>
            <thead>
              <tr><th>{t("defs.type")}</th><th>{t("defs.size")}</th><th></th></tr>
            </thead>
            <tbody>
              {#each defs.installed as d (d.name)}
                <tr>
                  <td>{d.title || d.name}<br /><span class="muted small">{d.name}</span></td>
                  <td class="num">{bytes(d.bytes, i18n.lang)}</td>
                  <td class="actions">
                    <button type="button" class="small" onclick={() => download([d.name])} disabled={busy}>
                      {t("defs.download")}
                    </button>
                    <button type="button" class="small" onclick={() => remove(d.name)} disabled={busy}>
                      {t("defs.remove")}
                    </button>
                  </td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
      {#if defs.missing.length > 0}
        <div class="row">
          <span>{t("defs.missing", { names: defs.missing.join(", ") })}</span>
          <button type="button" class="small" onclick={() => download(defs?.missing ?? [])} disabled={busy}>
            {t("defs.download_missing")}
          </button>
        </div>
      {/if}
      {#each defs.problems as p (p.name)}
        <p class="banner bad" role="alert" style="margin:0">{t("defs.problem", { name: p.name, error: p.error })}</p>
      {/each}
      {#if downloading}<p class="muted" role="status" style="margin:0">{t("defs.downloading")}</p>{/if}
      <form class="stack form" onsubmit={upload}>
        <label>
          {t("defs.file")}
          <input type="file" accept=".oedf,application/octet-stream" bind:files disabled={busy} />
        </label>
        <div class="row">
          <button type="submit" class="primary" disabled={busy || !files?.length}>{t("defs.upload")}</button>
        </div>
      </form>
    {/if}
    {#if message}<p class="banner {message.ok ? 'ok' : 'bad'}" role={message.ok ? "status" : "alert"}>
        {message.text}
      </p>{/if}
  </div>
</Card>

<style>
  .form {
    gap: 12px;
  }
  .form label {
    display: grid;
    gap: 4px;
  }
  .actions {
    white-space: nowrap;
    text-align: right;
  }
  .actions button + button {
    margin-left: 6px;
  }
</style>
