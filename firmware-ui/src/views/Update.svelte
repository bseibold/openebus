<script lang="ts">
  import Card from "../components/Card.svelte";
  import LoginForm from "../components/LoginForm.svelte";
  import { api, ApiError, upload } from "../lib/api";
  import { crc32 } from "../lib/crc32";
  import { device } from "../lib/device.svelte";
  import { session } from "../lib/session.svelte";
  import { t } from "../lib/i18n.svelte";

  let files = $state<FileList | null>(null);
  let sent = $state(0);
  let total = $state(0);
  let busy = $state(false);
  let skipSignature = $state(false);
  let result = $state<{ ok: boolean; text: string } | null>(null);

  async function install(e: SubmitEvent) {
    e.preventDefault();
    const file = files?.[0];
    if (!file) return;
    busy = true;
    result = null;
    try {
      const image = new Uint8Array(await file.arrayBuffer());
      total = image.length;
      sent = 0;
      const outcome = await upload(image, crc32(image), session.password, (s, n) => {
        sent = s;
        total = n;
      }, skipSignature);
      result = outcome.ok
        ? { ok: true, text: t("update.done") }
        : { ok: false, text: t("update.failed", { error: outcome.message }) };
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) session.logout();
      result = { ok: false, text: t("update.failed", { error: err instanceof Error ? err.message : String(err) }) };
    } finally {
      busy = false;
    }
  }

  async function reboot() {
    if (!confirm(t("update.reboot_confirm"))) return;
    try {
      await api.reboot(session.password);
      result = { ok: true, text: t("settings.restarting") };
    } catch (err) {
      result = { ok: false, text: t("error.request", { error: err instanceof Error ? err.message : String(err) }) };
    }
  }
</script>

{#if device.locked}
  <Card title={t("auth.login")}><LoginForm /></Card>
{:else if device.status}
  <Card title={t("update.title")}>
    <form class="stack form" onsubmit={install}>
      <p class="muted" style="margin:0">
        {t("update.current", {
          version: `${device.status.firmware.version} (${device.status.firmware.commit}, ${device.status.firmware.build})`,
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
          <span class="num muted">{t("update.progress", { done: Math.round(sent / 1024), total: Math.round(total / 1024) })}</span>
        </div>
      {/if}
      {#if result}<p class="banner {result.ok ? 'ok' : 'bad'}" role={result.ok ? "status" : "alert"}>{result.text}</p>{/if}
    </form>
  </Card>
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
