<script lang="ts">
  import Card from "../components/Card.svelte";
  import Definitions from "../components/Definitions.svelte";
  import LoginForm from "../components/LoginForm.svelte";
  import { api, ApiError, upload } from "../lib/api";
  import { crc32 } from "../lib/crc32";
  import { device } from "../lib/device.svelte";
  import { onRestart, trackDirty } from "../lib/restart.svelte";
  import { t, i18n } from "../lib/i18n.svelte";
  import { uptime } from "../lib/format";
  import type { Updates } from "../lib/api";

  let files = $state<FileList | null>(null);
  let sent = $state(0);
  let total = $state(0);
  let busy = $state(false);
  let skipSignature = $state(false);
  let result = $state<{ ok: boolean; text: string } | null>(null);
  /** The adapter waits for its button to confirm the upload. */
  let confirming = $state(false);

  async function install(e: SubmitEvent) {
    e.preventDefault();
    const file = files?.[0];
    if (!file) return;
    busy = true;
    result = null;
    confirming = false;
    try {
      const image = new Uint8Array(await file.arrayBuffer());
      total = image.length;
      sent = 0;
      const outcome = await upload(
        image,
        crc32(image),
        (s, n) => {
          sent = s;
          total = n;
        },
        skipSignature,
        () => (confirming = true),
      );
      result = outcome.ok
        ? { ok: true, text: t("update.done") }
        : { ok: false, text: t("update.failed", { error: outcome.message }) };
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) void device.refresh();
      result = { ok: false, text: t("update.failed", { error: err instanceof Error ? err.message : String(err) }) };
    } finally {
      busy = false;
      confirming = false;
    }
  }

  // --- automatic updates ---
  const CHANNELS = ["release", "beta", "dev"];
  let auto = $state(false);
  let channelChoice = $state("release");
  let customChannel = $state("");
  let server = $state("");
  let intervalH = $state(24);
  let loaded = false;
  let updMessage = $state<{ ok: boolean; text: string } | null>(null);
  let updBusy = $state(false);
  const up = $derived(device.status?.updates ?? null);
  const channel = $derived(channelChoice === "custom" ? customChannel.trim() : channelChoice);
  const channelOk = $derived(/^[a-z0-9-]{1,15}$/.test(channel));
  const effectiveServer = $derived(server.trim() || up?.default_server || "");
  const serverOk = $derived(server.trim() === "" || /^https?:\/\/[^\s/?#@]+(\/[^\s?#]*)?$/i.test(server.trim()));
  const intervalOk = $derived(Number.isInteger(intervalH) && intervalH >= 1 && intervalH <= 168);
  const working = $derived(updBusy || !!up?.busy);

  /** The form as last filled from the adapter. */
  let filled = $state("");
  let stale = $state(false);
  const fields = () => JSON.stringify([auto, channelChoice, customChannel, server, intervalH]);
  const dirty = $derived(filled !== "" && fields() !== filled);
  function fill(u: Updates) {
    auto = u.auto;
    if (CHANNELS.includes(u.channel)) channelChoice = u.channel;
    else {
      channelChoice = "custom";
      customChannel = u.channel;
    }
    server = u.server_setting;
    intervalH = u.interval_h;
    filled = fields();
    stale = false;
  }
  $effect(() => {
    const u = up;
    if (u && !loaded) {
      loaded = true;
      fill(u);
    }
  });
  onRestart(() => {
    if (dirty) stale = true;
    else if (up) fill(up);
  });
  trackDirty("update.auto", () => dirty);
  // an upload running, or a file chosen for one
  trackDirty("update.firmware", () => busy || !!files?.length);

  function fail(e: unknown) {
    if (e instanceof ApiError && e.status === 401) void device.refresh();
    updMessage = { ok: false, text: t("error.request", { error: e instanceof Error ? e.message : String(e) }) };
  }

  async function saveUpdates(e: SubmitEvent) {
    e.preventDefault();
    if (!channelOk || !serverOk || !intervalOk) return;
    updBusy = true;
    try {
      await api.setUpdates({
        auto,
        // the build's own channel is stored as "no choice", so it follows the build
        channel: channel === up?.default_channel ? "" : channel,
        server: server.trim(),
        interval_h: intervalH,
      });
      updMessage = { ok: true, text: t("updates.saved") };
      await device.refresh();
      if (device.status) fill(device.status.updates);
    } catch (err) {
      fail(err);
      auto = up?.auto ?? false;
    } finally {
      updBusy = false;
    }
  }

  async function checkNow() {
    updBusy = true;
    updMessage = null;
    try {
      await api.checkUpdates();
      await device.refresh();
    } catch (err) {
      fail(err);
    } finally {
      updBusy = false;
    }
  }

  async function installNow() {
    updBusy = true;
    updMessage = null;
    try {
      await api.installUpdates();
      updMessage = { ok: true, text: t("updates.installing") };
      await device.refresh();
    } catch (err) {
      fail(err);
    } finally {
      updBusy = false;
    }
  }

  function lastCheck(u: Updates): string {
    if (u.last_check === null) return t("updates.never");
    if (u.clock === "unix") return new Date(u.last_check * 1000).toLocaleString(i18n.lang);
    return t("updates.uptime_at", { time: uptime(u.last_check, i18n.lang) });
  }

  async function reboot() {
    if (!confirm(t("update.reboot_confirm"))) return;
    try {
      await api.reboot();
      result = { ok: true, text: t("settings.restarting") };
    } catch (err) {
      result = { ok: false, text: t("error.request", { error: err instanceof Error ? err.message : String(err) }) };
    }
  }

  /** `0.2.0 (34cad8f3, committed …)`; the commit only if the version does not contain it. */
  function running(fw: { version: string; commit: string; time_kind: string; build: string }): string {
    const commit = fw.version.includes(fw.commit.replace(/-dirty$/, "")) ? "" : `${fw.commit}, `;
    return `${fw.version} (${commit}${t(fw.time_kind === "build" ? "update.built" : "update.committed")} ${fw.build})`;
  }
</script>

{#if device.locked}
  <Card title={t("auth.login")}><LoginForm /></Card>
{:else if device.status}
  <Card title={t("update.title")}>
    <form class="stack form" onsubmit={install}>
      <p class="muted" style="margin:0">
        {t("update.current", {
          version: running(device.status.firmware),
        })}
      </p>
      <p class="muted" style="margin:0">{t("update.hint")}</p>
      <label>
        {t("update.file")}
        <input type="file" accept=".bin,application/octet-stream" bind:files disabled={busy} />
      </label>
      <label class="check">
        <input type="checkbox" bind:checked={skipSignature} disabled={busy} />
        {t("update.skip_signature")}
      </label>
      {#if skipSignature}<p class="banner bad" role="alert" style="margin:0">{t("update.skip_warning")}</p>{/if}
      <div class="row">
        <button type="submit" class="primary" disabled={busy || !files?.length}>{t("update.start")}</button>
        <button type="button" onclick={reboot} disabled={busy}>{t("update.reboot")}</button>
      </div>
      {#if busy || sent > 0}
        <div>
          <progress max={total || 1} value={sent}></progress>
          <span class="num muted"
            >{t("update.progress", { done: Math.round(sent / 1024), total: Math.round(total / 1024) })}</span
          >
        </div>
      {/if}
      {#if confirming}<p class="banner" role="alert">{t("update.press_button")}</p>{/if}
      {#if result}<p class="banner {result.ok ? 'ok' : 'bad'}" role={result.ok ? "status" : "alert"}>
          {result.text}
        </p>{/if}
    </form>
  </Card>

  {#if up}
    <Card title={t("updates.title")}>
      <form class="stack form" onsubmit={saveUpdates}>
        <p class="muted" style="margin:0">{t("updates.hint")}</p>
        {#if !effectiveServer}<p class="banner" role="status" style="margin:0">{t("updates.no_server")}</p>{/if}
        <label class="check">
          <input type="checkbox" bind:checked={auto} disabled={working || (!effectiveServer && !auto)} />
          {t("updates.auto")}
        </label>
        <label>
          {t("updates.channel")}
          <select bind:value={channelChoice} disabled={working}>
            {#each CHANNELS as c}<option value={c}>{c}</option>{/each}
            <option value="custom">{t("updates.channel_custom")}</option>
          </select>
        </label>
        {#if channelChoice === "custom"}
          <label>
            {t("updates.channel_name")}
            <input
              type="text"
              bind:value={customChannel}
              maxlength="15"
              spellcheck="false"
              autocapitalize="none"
              aria-invalid={!channelOk}
              disabled={working}
            />
            <span class="muted">{t("updates.channel_hint")}</span>
          </label>
        {/if}
        <label>
          {t("updates.server")}
          <input
            type="text"
            bind:value={server}
            placeholder={up.default_server || "https://updates.example/openebus"}
            maxlength="128"
            spellcheck="false"
            aria-invalid={!serverOk}
            disabled={working}
          />
          <span class="muted">
            {t("updates.server_hint")}
            {t("updates.server_default", { server: up.default_server || t("updates.server_none") })}
          </span>
        </label>
        <label>
          {t("updates.interval")}
          <input
            type="number"
            min="1"
            max="168"
            step="1"
            bind:value={intervalH}
            aria-invalid={!intervalOk}
            disabled={working}
          />
        </label>
        <div class="row">
          <button type="submit" class="primary" disabled={working || !channelOk || !serverOk || !intervalOk}>
            {t("updates.save")}
          </button>
          <button type="button" onclick={checkNow} disabled={working || !effectiveServer}>{t("updates.check")}</button>
          {#if up.available}
            <button type="button" onclick={installNow} disabled={working}>
              {t("updates.install", { version: up.available.version })}
            </button>
          {/if}
        </div>
        {#if up.busy}
          <p class="muted" style="margin:0" role="status">
            {up.busy === "downloading" ? t("updates.downloading") : t("updates.checking")}
          </p>
        {/if}
        {#if stale}<p class="banner" role="status">{t("app.stale_form")}</p>{/if}
        {#if updMessage}<p class="banner {updMessage.ok ? 'ok' : 'bad'}" role={updMessage.ok ? "status" : "alert"}>
            {updMessage.text}
          </p>{/if}
        <dl class="kv">
          <dt>{t("updates.last_check")}</dt>
          <dd>{lastCheck(up)}</dd>
          {#if up.last_result}
            <dt>{t("updates.result")}</dt>
            <dd>{t(`updates.result.${up.last_result}`)}</dd>
          {/if}
          {#if up.available}
            <dt>{t("updates.available")}</dt>
            <dd>
              {t(up.available.time_kind === "build" ? "updates.available_built" : "updates.available_value", {
                version: up.available.version,
                channel: up.available.channel,
                time: new Date(up.available.build_time * 1000).toLocaleString(i18n.lang),
              })}
            </dd>
          {/if}
          {#if up.last_error}
            <dt>{t("updates.error")}</dt>
            <dd>{up.last_error}</dd>
          {/if}
        </dl>
      </form>
    </Card>
  {/if}

  <Definitions />
{/if}

<style>
  .form {
    gap: 12px;
  }
  .form label {
    display: grid;
    gap: 4px;
  }
  .form label.check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  progress {
    width: min(100%, 420px);
    vertical-align: middle;
  }
</style>
