<script lang="ts">
  /** The owner's signing keys (`/api/owner-keys`): trusted besides the built-in keys. */
  import { onMount } from "svelte";
  import Card from "./Card.svelte";
  import { api, WaitError, type OwnerKeys } from "../lib/api";
  import { t } from "../lib/i18n.svelte";
  import { onRestart, trackDirty } from "../lib/restart.svelte";

  let keys = $state<OwnerKeys | null>(null);
  let id = $state("");
  let name = $state("");
  let busy = $state(false);
  /** The adapter waits for its button to confirm the new key. */
  let pressing = $state(false);
  let message = $state<{ ok: boolean; text: string } | null>(null);

  const idOk = $derived(/^[0-9a-fA-F]{64}$/.test(id.trim()));
  const nameOk = $derived(/^[\x20-\x7e]{1,24}$/.test(name) && name.trim() === name);
  const full = $derived(!!keys && keys.keys.length >= keys.slots);

  async function load() {
    try {
      keys = await api.ownerKeys();
    } catch (err) {
      message = { ok: false, text: t("error.request", { error: err instanceof Error ? err.message : String(err) }) };
    }
  }

  onMount(load);
  onRestart(() => void load());
  trackDirty("owner-keys", () => busy || id !== "" || name !== "");

  async function add(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    message = null;
    // the request returns after the press (or 60 s), unless the button is busy
    pressing = true;
    try {
      await api.addOwnerKey(id.trim().toLowerCase(), name);
      message = { ok: true, text: t("keys.added", { name }) };
      id = "";
      name = "";
    } catch (err) {
      const text = err instanceof Error ? err.message : String(err);
      message = {
        ok: false,
        text:
          err instanceof WaitError ? t("auth.button_busy", { wait: err.wait_s }) : t("keys.failed", { error: text }),
      };
    } finally {
      pressing = false;
      busy = false;
      await load();
    }
  }

  async function remove(slot: number, keyName: string) {
    if (!confirm(t("keys.remove_confirm", { name: keyName }))) return;
    message = null;
    try {
      await api.removeOwnerKey(slot);
      message = { ok: true, text: t("keys.removed", { name: keyName }) };
    } catch (err) {
      message = { ok: false, text: t("keys.failed", { error: err instanceof Error ? err.message : String(err) }) };
    }
    await load();
  }
</script>

<Card title={t("keys.title")}>
  <div class="stack form">
    <p class="muted hint">{t("keys.hint")}</p>
    {#if keys}
      <dl class="kv">
        <dt>{t("keys.builtin")}</dt>
        <dd>{keys.builtin.join(", ")}</dd>
        {#each keys.keys as k (k.slot)}
          <dt>{k.name}</dt>
          <dd class="key">
            <span class="mono id">{k.id}</span>
            <button type="button" class="danger" onclick={() => remove(k.slot, k.name)}>{t("keys.remove")}</button>
          </dd>
        {/each}
      </dl>
    {/if}
    {#if full}
      <p class="muted hint">{t("keys.full")}</p>
    {:else}
      <form class="stack" onsubmit={add}>
        <label>
          {t("keys.id")}
          <input
            class="mono"
            bind:value={id}
            placeholder="openebus image key-id key.pem"
            disabled={busy}
            autocomplete="off"
            spellcheck="false"
          />
        </label>
        <label>
          {t("keys.name")}
          <input bind:value={name} maxlength="24" disabled={busy} autocomplete="off" />
        </label>
        <div><button type="submit" class="primary" disabled={busy || !idOk || !nameOk}>{t("keys.add")}</button></div>
      </form>
    {/if}
    {#if pressing}<p class="banner" role="alert">{t("keys.press_button")}</p>{/if}
    {#if message}<p class="banner {message.ok ? 'ok' : 'bad'}" role={message.ok ? "status" : "alert"}>
        {message.text}
      </p>{/if}
  </div>
</Card>

<style>
  .key {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
  }
  .id {
    overflow-wrap: anywhere;
    font-size: 0.8rem;
    flex: 1 1 12rem;
  }
</style>
