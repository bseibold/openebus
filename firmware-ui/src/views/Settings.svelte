<script lang="ts">
  import Card from "../components/Card.svelte";
  import LoginForm from "../components/LoginForm.svelte";
  import { api, ApiError } from "../lib/api";
  import { device } from "../lib/device.svelte";
  import { session } from "../lib/session.svelte";
  import { isMasterAddress, parseHexByte } from "../lib/format";
  import { t } from "../lib/i18n.svelte";

  type Message = { ok: boolean; text: string } | null;

  // --- eBUS settings, filled from the status once ---
  let address = $state("");
  let txEnabled = $state(false);
  let lockout = $state(3);
  let retries = $state(3);
  let loaded = false;
  $effect(() => {
    const c = device.status?.config;
    if (c && !loaded) {
      loaded = true;
      address = c.address;
      txEnabled = c.tx_enabled;
      lockout = c.lockout;
      retries = c.retries;
    }
  });
  let ebusMessage = $state<Message>(null);
  const addressValue = $derived(parseHexByte(address));
  const addressOk = $derived(addressValue !== null && isMasterAddress(addressValue));

  // --- WiFi ---
  let ssid = $state("");
  let wifiPassword = $state("");
  let wifiMessage = $state<Message>(null);

  // --- password ---
  let newPassword = $state("");
  let repeat = $state("");
  let passwordMessage = $state<Message>(null);

  function failure(e: unknown): Message {
    if (e instanceof ApiError && e.status === 401) session.logout();
    return { ok: false, text: t("error.request", { error: e instanceof Error ? e.message : String(e) }) };
  }

  async function saveEbus(e: SubmitEvent) {
    e.preventDefault();
    if (addressValue === null) return;
    try {
      const c = await api.setConfig(session.password, {
        address: addressValue.toString(16).padStart(2, "0"),
        tx_enabled: txEnabled,
        lockout,
        retries,
      });
      address = c.address;
      ebusMessage = { ok: true, text: t("settings.saved") };
      await device.refresh();
    } catch (err) {
      ebusMessage = failure(err);
    }
  }

  async function connectWifi(e: SubmitEvent) {
    e.preventDefault();
    if (!confirm(t("settings.connect_confirm", { ssid }))) return;
    try {
      await api.setWifi(session.password, ssid, wifiPassword);
      wifiMessage = { ok: true, text: t("settings.restarting") };
    } catch (err) {
      wifiMessage = failure(err);
    }
  }

  async function forgetWifi() {
    if (!confirm(t("settings.forget_confirm"))) return;
    try {
      await api.forgetWifi(session.password);
      wifiMessage = { ok: true, text: t("settings.restarting") };
    } catch (err) {
      wifiMessage = failure(err);
    }
  }

  async function setPassword(e: SubmitEvent) {
    e.preventDefault();
    if (newPassword !== repeat) {
      passwordMessage = { ok: false, text: t("settings.mismatch") };
      return;
    }
    try {
      await api.setPassword(session.password, newPassword);
      // stay logged in with the new password
      session.remember(newPassword);
      newPassword = repeat = "";
      passwordMessage = { ok: true, text: t("settings.password_set") };
      await device.refresh();
    } catch (err) {
      passwordMessage = failure(err);
    }
  }

  async function removePassword() {
    if (!confirm(t("settings.remove_confirm"))) return;
    try {
      await api.setPassword(session.password, null);
      session.logout();
      passwordMessage = { ok: true, text: t("settings.password_removed") };
      await device.refresh();
    } catch (err) {
      passwordMessage = failure(err);
    }
  }
</script>

{#snippet message(m: Message)}
  {#if m}<p class="banner {m.ok ? 'ok' : 'bad'}" role={m.ok ? "status" : "alert"}>{m.text}</p>{/if}
{/snippet}

{#if device.locked}
  <Card title={t("auth.login")}><LoginForm /></Card>
{:else if device.status}
  <div class="grid">
    <Card title={t("settings.ebus")}>
      <form class="stack form" onsubmit={saveEbus}>
        <label>
          {t("settings.address")}
          <input class="mono" size="4" bind:value={address} aria-invalid={!addressOk} />
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={txEnabled} />
          {t("settings.sending")}
        </label>
        <p class="muted hint">{t("settings.sending_hint")}</p>
        <label>
          {t("settings.lockout")}
          <input type="number" min="0" max="25" bind:value={lockout} />
        </label>
        <label>
          {t("settings.retries")}
          <input type="number" min="0" max="25" bind:value={retries} />
        </label>
        <div><button type="submit" class="primary" disabled={!addressOk}>{t("settings.save")}</button></div>
        {@render message(ebusMessage)}
      </form>
    </Card>

    <Card title={t("settings.wifi")}>
      <form class="stack form" onsubmit={connectWifi}>
        <p class="muted hint">{t("settings.current", { ssid: device.status.wifi.ssid ?? "–" })}</p>
        <label>
          {t("settings.ssid")}
          <input bind:value={ssid} maxlength="32" required autocomplete="off" />
        </label>
        <label>
          {t("settings.wifi_password")}
          <input type="password" bind:value={wifiPassword} maxlength="63" autocomplete="new-password" />
        </label>
        <div class="row">
          <button type="submit" class="primary" disabled={!ssid}>{t("settings.connect")}</button>
          <button type="button" class="danger" onclick={forgetWifi}>{t("settings.forget")}</button>
        </div>
        {@render message(wifiMessage)}
      </form>
    </Card>

    <Card title={t("settings.password")}>
      <form class="stack form" onsubmit={setPassword}>
        <p class="muted hint">{t("settings.password_hint")}</p>
        <label>
          {t("settings.new_password")}
          <input type="password" bind:value={newPassword} minlength="8" maxlength="64" required autocomplete="new-password" />
        </label>
        <label>
          {t("settings.repeat_password")}
          <input type="password" bind:value={repeat} minlength="8" maxlength="64" required autocomplete="new-password" />
        </label>
        <div class="row">
          <button type="submit" class="primary" disabled={newPassword.length < 8}>{t("settings.set_password")}</button>
          {#if device.status.password_set}
            <button type="button" class="danger" onclick={removePassword}>{t("settings.remove_password")}</button>
          {/if}
        </div>
        {@render message(passwordMessage)}
      </form>
    </Card>
  </div>
{/if}

<style>
  .form label {
    display: grid;
    gap: 4px;
  }
  .form label.check {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .hint {
    margin: 0;
    font-size: 0.9rem;
  }
  .form {
    gap: 12px;
  }
</style>
