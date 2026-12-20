<script lang="ts">
  import Card from "../components/Card.svelte";
  import LoginForm from "../components/LoginForm.svelte";
  import OwnerKeys from "../components/OwnerKeys.svelte";
  import { onMount } from "svelte";
  import Badge from "../components/Badge.svelte";
  import { api, ApiError, type Mqtt, type MqttUpdate } from "../lib/api";
  import { validCaCert, validClientId, validHost, validPort, validTopic } from "../lib/mqtt";
  import { uptime } from "../lib/format";
  import { i18n } from "../lib/i18n.svelte";
  import { device } from "../lib/device.svelte";
  import { onRestart, trackDirty } from "../lib/restart.svelte";
  import { keyFor, proofFor } from "../lib/session.svelte";
  import {
    DEFAULT_ITERATIONS,
    changeMac,
    derive,
    hex,
    randomBytes,
    sealKey,
    unhex,
    validatePassword,
  } from "../lib/auth";
  import { isMasterAddress, parseHexByte } from "../lib/format";
  import { t } from "../lib/i18n.svelte";

  type Message = { ok: boolean; text: string } | null;

  // --- eBUS settings, filled from the status once (and after a restart) ---
  let address = $state("");
  let txEnabled = $state(false);
  let lockout = $state(3);
  let retries = $state(3);
  let loaded = false;
  /** The form as last filled from the adapter. */
  let ebusFilled = $state("");
  const ebusFields = () => JSON.stringify([address, txEnabled, lockout, retries]);
  const ebusDirty = $derived(ebusFilled !== "" && ebusFields() !== ebusFilled);
  let ebusStale = $state(false);
  function fillEbus(c: { address: string; tx_enabled: boolean; lockout: number; retries: number }) {
    address = c.address;
    txEnabled = c.tx_enabled;
    lockout = c.lockout;
    retries = c.retries;
    ebusFilled = ebusFields();
    ebusStale = false;
  }
  $effect(() => {
    const c = device.status?.config;
    if (c && !loaded) {
      loaded = true;
      fillEbus(c);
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
  let currentPassword = $state("");
  let passwordBusy = $state(false);
  let newPassword = $state("");
  let repeat = $state("");
  let passwordMessage = $state<Message>(null);

  // --- factory reset ---
  let keepWifi = $state(false);
  let resetMessage = $state<Message>(null);

  // --- MQTT ---
  const MQTT_REFRESH_MS = 5000;
  let mqtt = $state<Mqtt | null>(null);
  let mqttForm = false;
  /** The form as last filled from the adapter. */
  let mqttFilled = $state("");
  let mqttStale = $state(false);
  let mqttEnabled = $state(false);
  let mqttHost = $state("");
  let mqttPort = $state(1883);
  let mqttUser = $state("");
  let mqttPassword = $state("");
  let mqttRemovePassword = $state(false);
  let mqttBase = $state("");
  let mqttDiscovery = $state(true);
  let mqttPrefix = $state("");
  let mqttClientId = $state("");
  let mqttTls = $state(false);
  let mqttCa = $state("");
  let mqttMessage = $state<Message>(null);
  let mqttBusy = $state(false);
  const mqttHostOk = $derived(validHost(mqttHost) && (!mqttEnabled || mqttHost !== ""));
  const mqttPortOk = $derived(validPort(mqttPort));
  const mqttUserOk = $derived(mqttUser.length <= 64);
  const mqttPasswordOk = $derived(mqttPassword.length <= 64);
  const mqttBaseOk = $derived(validTopic(mqttBase));
  const mqttPrefixOk = $derived(validTopic(mqttPrefix));
  const mqttClientOk = $derived(validClientId(mqttClientId));
  const mqttCaOk = $derived(validCaCert(mqttCa));
  const mqttOk = $derived(
    mqttCaOk && mqttHostOk && mqttPortOk && mqttUserOk && mqttPasswordOk && mqttBaseOk && mqttPrefixOk && mqttClientOk,
  );

  function fillMqtt(m: Mqtt) {
    mqttEnabled = m.enabled;
    mqttHost = m.host;
    mqttPort = m.port;
    mqttUser = m.username;
    mqttBase = m.base_topic;
    mqttDiscovery = m.discovery;
    mqttPrefix = m.discovery_prefix;
    mqttClientId = m.client_id;
    mqttTls = m.tls;
    mqttCa = "";
    mqttPassword = "";
    mqttRemovePassword = false;
    mqttFilled = mqttFields();
    mqttStale = false;
  }
  function mqttFields(): string {
    return JSON.stringify([
      mqttEnabled,
      mqttHost,
      mqttPort,
      mqttUser,
      mqttPassword,
      mqttRemovePassword,
      mqttBase,
      mqttDiscovery,
      mqttPrefix,
      mqttClientId,
      mqttTls,
      mqttCa,
    ]);
  }
  const mqttDirty = $derived(mqttFilled !== "" && mqttFields() !== mqttFilled);

  // a restart (a factory reset, say) may have changed the settings: fill the
  // forms again, unless they hold unsaved changes
  onRestart(() => {
    const c = device.status?.config;
    if (ebusDirty) ebusStale = true;
    else if (c) fillEbus(c);
    if (mqttDirty) mqttStale = true;
    else {
      mqttForm = false;
      void loadMqtt();
    }
  });
  trackDirty("settings.ebus", () => ebusDirty);
  trackDirty("settings.mqtt", () => mqttDirty);
  trackDirty("settings.wifi", () => ssid !== "" || wifiPassword !== "");
  trackDirty("settings.password", () => currentPassword !== "" || newPassword !== "" || repeat !== "");

  async function loadMqtt() {
    if (device.locked) return;
    try {
      const m = await api.mqtt();
      mqtt = m;
      if (!mqttForm) {
        mqttForm = true;
        fillMqtt(m);
      }
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) void device.refresh();
    }
  }

  onMount(() => {
    void loadMqtt();
    const timer = setInterval(() => void loadMqtt(), MQTT_REFRESH_MS);
    return () => clearInterval(timer);
  });

  async function saveMqtt(e: SubmitEvent) {
    e.preventDefault();
    if (!mqtt || !mqttOk) return;
    const m = mqtt;
    const update: MqttUpdate = {};
    if (mqttEnabled !== m.enabled) update.enabled = mqttEnabled;
    if (mqttHost !== m.host) update.host = mqttHost;
    if (mqttPort !== m.port) update.port = mqttPort;
    if (mqttUser !== m.username) update.username = mqttUser;
    if (mqttRemovePassword) update.password = "";
    else if (mqttPassword !== "") update.password = mqttPassword;
    if (mqttBase !== m.base_topic) update.base_topic = mqttBase;
    if (mqttDiscovery !== m.discovery) update.discovery = mqttDiscovery;
    if (mqttPrefix !== m.discovery_prefix) update.discovery_prefix = mqttPrefix;
    if (mqttClientId !== m.client_id) update.client_id = mqttClientId;
    if (mqttTls !== m.tls) update.tls = mqttTls;
    if (mqttTls && mqttCa.trim() !== "") update.ca_cert = mqttCa.trim();
    mqttBusy = true;
    try {
      const saved = await api.setMqtt(update);
      mqtt = saved;
      fillMqtt(saved);
      mqttMessage = { ok: true, text: t("settings.saved") };
    } catch (err) {
      mqttMessage = failure(err);
    } finally {
      mqttBusy = false;
    }
  }

  function mqttTlsChanged() {
    if (mqttTls && mqttPort === 1883) mqttPort = 8883;
    else if (!mqttTls && mqttPort === 8883) mqttPort = 1883;
  }

  async function removeMqttCa() {
    if (!mqtt || mqttBusy) return;
    mqttBusy = true;
    try {
      mqtt = await api.setMqtt({ ca_cert: "" });
      mqttMessage = { ok: true, text: t("settings.saved") };
    } catch (err) {
      mqttMessage = failure(err);
    } finally {
      mqttBusy = false;
    }
  }

  function failure(e: unknown): Message {
    if (e instanceof ApiError && e.status === 401) void device.refresh();
    return { ok: false, text: t("error.request", { error: e instanceof Error ? e.message : String(e) }) };
  }

  async function saveEbus(e: SubmitEvent) {
    e.preventDefault();
    if (addressValue === null) return;
    try {
      const c = await api.setConfig({
        address: addressValue.toString(16).padStart(2, "0"),
        tx_enabled: txEnabled,
        lockout,
        retries,
      });
      fillEbus(c);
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
      await api.setWifi(ssid, wifiPassword);
      wifiMessage = { ok: true, text: t("settings.restarting") };
    } catch (err) {
      wifiMessage = failure(err);
    }
  }

  async function forgetWifi() {
    if (!confirm(t("settings.forget_confirm"))) return;
    try {
      await api.forgetWifi();
      wifiMessage = { ok: true, text: t("settings.restarting") };
    } catch (err) {
      wifiMessage = failure(err);
    }
  }

  /** Where the password stands: none set, a password session or a button session. */
  const passwordMode = $derived(
    !device.status?.password_set ? "first" : device.status.session?.via === "button" ? "button" : "password",
  );

  function passwordError(p: string): string | null {
    const e = validatePassword(p);
    return e ? t(`settings.password_${e}`) : null;
  }

  async function setPassword(e: SubmitEvent) {
    e.preventDefault();
    const invalid = passwordError(newPassword);
    if (invalid) {
      passwordMessage = { ok: false, text: invalid };
      return;
    }
    if (newPassword !== repeat) {
      passwordMessage = { ok: false, text: t("settings.mismatch") };
      return;
    }
    passwordBusy = true;
    try {
      if (passwordMode === "password") {
        const c = await api.challenge();
        const old = await keyFor(currentPassword, c);
        const nonce = unhex(c.nonce)!;
        const salt = randomBytes(16);
        const neu = await derive("pbkdf2", newPassword, salt, DEFAULT_ITERATIONS);
        const sealed = sealKey(old, nonce, neu);
        await api.changePassword({
          nonce: c.nonce,
          iterations: DEFAULT_ITERATIONS,
          salt: hex(salt),
          key: hex(sealed),
          mac: hex(changeMac(old, nonce, DEFAULT_ITERATIONS, salt, sealed)),
        });
      } else {
        const salt = randomBytes(16);
        const neu = await derive("pbkdf2", newPassword, salt, DEFAULT_ITERATIONS);
        await api.setKey({ iterations: DEFAULT_ITERATIONS, salt: hex(salt), key: hex(neu) });
      }
      newPassword = repeat = currentPassword = "";
      passwordMessage = { ok: true, text: t("settings.password_set") };
      await device.refresh();
    } catch (err) {
      passwordMessage = wrongCurrent(err) ?? failure(err);
    } finally {
      passwordBusy = false;
    }
  }

  function wrongCurrent(err: unknown): Message {
    if (passwordMode === "password" && err instanceof ApiError && (err.status === 401 || err.status === 403)) {
      return { ok: false, text: t("auth.wrong") };
    }
    return null;
  }

  async function setAllowPlain(e: Event) {
    const box = e.currentTarget as HTMLInputElement;
    try {
      await api.setAllowPlain(box.checked);
    } catch (err) {
      passwordMessage = failure(err);
    }
    await device.refresh();
    box.checked = device.status?.allow_plain ?? box.checked;
  }

  async function factoryReset() {
    const text = t("settings.reset_confirm") + (keepWifi ? "" : " " + t("settings.reset_confirm_wifi"));
    if (!confirm(text)) return;
    try {
      await api.factoryReset(keepWifi);
      resetMessage = { ok: true, text: t(keepWifi ? "settings.reset_done_kept" : "settings.reset_done") };
    } catch (err) {
      resetMessage = failure(err);
    }
  }

  async function removePassword() {
    if (!confirm(t("settings.remove_confirm"))) return;
    passwordBusy = true;
    try {
      if (passwordMode === "password") await api.removePassword(await proofFor(currentPassword));
      else await api.removePassword();
      currentPassword = "";
      passwordMessage = { ok: true, text: t("settings.password_removed") };
      await device.refresh();
    } catch (err) {
      passwordMessage = wrongCurrent(err) ?? failure(err);
    } finally {
      passwordBusy = false;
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
        {#if ebusStale}<p class="banner" role="status">{t("app.stale_form")}</p>{/if}
        {@render message(ebusMessage)}
      </form>
    </Card>

    <Card title={t("mqtt.title")}>
      <form class="stack form" onsubmit={saveMqtt}>
        <p class="muted hint">{t("mqtt.hint")}</p>
        {#if mqtt}
          <p class="hint" role="status">
            <Badge
              kind={mqtt.state === "connected"
                ? "ok"
                : mqtt.state === "error"
                  ? "bad"
                  : mqtt.state === "connecting"
                    ? "warn"
                    : "neutral"}
            >
              {t(`mqtt.state.${mqtt.state}`)}
            </Badge>
            {#if mqtt.state === "connected" && mqtt.connected_s !== undefined}
              {t("mqtt.connected_since", { time: uptime(mqtt.connected_s, i18n.lang) })}
            {/if}
            {#if mqtt.state === "error" && mqtt.last_error}{mqtt.last_error}{/if}
            <span class="muted">{t("mqtt.published", { n: mqtt.published })}</span>
          </p>
        {/if}
        <label class="check">
          <input type="checkbox" bind:checked={mqttEnabled} />
          {t("mqtt.enabled")}
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={mqttTls} onchange={mqttTlsChanged} />
          {t("mqtt.tls")}
        </label>
        <label>
          {t("mqtt.host")}
          <input
            bind:value={mqttHost}
            maxlength="64"
            spellcheck="false"
            autocapitalize="none"
            autocomplete="off"
            aria-invalid={!mqttHostOk}
          />
        </label>
        <label>
          {t("mqtt.port")}
          <input type="number" min="1" max="65535" step="1" bind:value={mqttPort} aria-invalid={!mqttPortOk} />
        </label>
        <label>
          {t("mqtt.username")}
          <input bind:value={mqttUser} maxlength="64" autocomplete="off" aria-invalid={!mqttUserOk} />
        </label>
        <label>
          {t("mqtt.password")}
          <input
            type="password"
            bind:value={mqttPassword}
            maxlength="64"
            autocomplete="new-password"
            placeholder={mqtt?.password_set ? t("mqtt.unchanged") : ""}
            disabled={mqttRemovePassword}
            aria-invalid={!mqttPasswordOk}
          />
        </label>
        {#if mqtt?.password_set}
          <label class="check">
            <input type="checkbox" bind:checked={mqttRemovePassword} />
            {t("mqtt.remove_password")}
          </label>
        {/if}
        <label>
          {t("mqtt.base_topic")}
          <input
            bind:value={mqttBase}
            maxlength="64"
            spellcheck="false"
            autocapitalize="none"
            aria-invalid={!mqttBaseOk}
          />
        </label>
        <label class="check">
          <input type="checkbox" bind:checked={mqttDiscovery} />
          {t("mqtt.discovery")}
        </label>
        <label>
          {t("mqtt.discovery_prefix")}
          <input
            bind:value={mqttPrefix}
            maxlength="64"
            spellcheck="false"
            autocapitalize="none"
            aria-invalid={!mqttPrefixOk}
          />
        </label>
        <label>
          {t("mqtt.client_id")}
          <input
            bind:value={mqttClientId}
            maxlength="23"
            spellcheck="false"
            autocapitalize="none"
            placeholder={t("mqtt.automatic")}
            aria-invalid={!mqttClientOk}
          />
        </label>
        {#if mqttTls}
          <label>
            {t("mqtt.ca_cert")}
            <textarea
              class="mono"
              rows="6"
              bind:value={mqttCa}
              spellcheck="false"
              autocapitalize="none"
              autocomplete="off"
              aria-invalid={!mqttCaOk}
            ></textarea>
          </label>
          {#if mqtt?.ca_fingerprint}
            <p class="muted hint">
              {t("mqtt.ca_stored")} <span class="mono" style="overflow-wrap: anywhere">{mqtt.ca_fingerprint}</span>
            </p>
            <div>
              <button type="button" class="danger" disabled={mqttBusy} onclick={removeMqttCa}
                >{t("mqtt.ca_remove")}</button
              >
            </div>
          {/if}
          <p class="muted hint">{t("mqtt.ca_hint")}</p>
          {#if !mqtt?.ca_fingerprint && mqttCa.trim() === ""}<p class="banner" role="status">
              {t("mqtt.ca_none")}
            </p>{/if}
        {/if}
        {#if !mqttCaOk}<p class="muted hint" role="status">{t("mqtt.ca_invalid")}</p>{/if}
        {#if !mqttOk && mqttCaOk}<p class="muted hint" role="status">
            {mqttEnabled && mqttHost === "" ? t("mqtt.need_host") : t("mqtt.invalid")}
          </p>{/if}
        <div>
          <button type="submit" class="primary" disabled={!mqtt || mqttBusy || !mqttOk}>{t("settings.save")}</button>
        </div>
        {#if mqttStale}<p class="banner" role="status">{t("app.stale_form")}</p>{/if}
        {@render message(mqttMessage)}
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
        {#if passwordMode === "password"}
          <label>
            {t("settings.current_password")}
            <input type="password" bind:value={currentPassword} required autocomplete="current-password" />
          </label>
        {/if}
        <label>
          {t("settings.new_password")}
          <input type="password" bind:value={newPassword} required autocomplete="new-password" />
        </label>
        <label>
          {t("settings.repeat_password")}
          <input type="password" bind:value={repeat} required autocomplete="new-password" />
        </label>
        {#if passwordMode !== "password"}<p class="muted hint">{t("settings.unprotected_note")}</p>{/if}
        <div class="row">
          <button type="submit" class="primary" disabled={passwordBusy || !newPassword}>
            {passwordBusy ? t("auth.checking") : t("settings.set_password")}
          </button>
          {#if device.status.password_set}
            <button
              type="button"
              class="danger"
              disabled={passwordBusy || (passwordMode === "password" && !currentPassword)}
              onclick={removePassword}>{t("settings.remove_password")}</button
            >
          {/if}
        </div>
        {@render message(passwordMessage)}
        {#if device.status.password_set}
          <label class="check">
            <input type="checkbox" checked={device.status.allow_plain} onchange={setAllowPlain} />
            {t("settings.allow_plain")}
          </label>
          <p class="muted hint">{t("settings.allow_plain_hint")}</p>
        {/if}
      </form>
    </Card>

    <OwnerKeys />

    <Card title={t("settings.reset")}>
      <div class="stack form">
        <p class="muted hint">{t("settings.reset_hint")}</p>
        <label class="check">
          <input type="checkbox" bind:checked={keepWifi} />
          {t("settings.reset_keep_wifi")}
        </label>
        <div><button type="button" class="danger" onclick={factoryReset}>{t("settings.reset_button")}</button></div>
        {@render message(resetMessage)}
      </div>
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
  .form textarea {
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 6px 8px;
    width: 100%;
    max-width: 100%;
    box-sizing: border-box;
    resize: vertical;
  }
  .form textarea[aria-invalid="true"] {
    border-color: var(--bad);
  }
  .hint {
    margin: 0;
    font-size: 0.9rem;
  }
  .form {
    gap: 12px;
  }
</style>
