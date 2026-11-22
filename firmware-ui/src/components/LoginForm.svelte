<script lang="ts">
  import { session } from "../lib/session.svelte";
  import { device } from "../lib/device.svelte";
  import { t } from "../lib/i18n.svelte";

  let password = $state("");
  let wrong = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = null;
    try {
      wrong = !(await session.login(password));
      if (!wrong) {
        password = "";
        await device.refresh();
      }
    } catch (err) {
      error = err instanceof Error ? err.message : String(err);
    } finally {
      busy = false;
    }
  }
</script>

<form class="login" onsubmit={submit}>
  <p class="muted" style="margin:0">{t("auth.needed")}</p>
  <div class="row">
    <label>
      {t("auth.password")}
      <input type="password" autocomplete="current-password" bind:value={password} required />
    </label>
    <button type="submit" class="primary" disabled={busy || !password}>{t("auth.login")}</button>
  </div>
  {#if wrong}<p class="banner bad" role="alert">{t("auth.wrong")}</p>{/if}
  {#if error}<p class="banner bad" role="alert">{t("error.request", { error })}</p>{/if}
</form>

<style>
  .row {
    align-items: end;
  }
  .login {
    display: grid;
    gap: 8px;
  }
  label {
    display: grid;
    gap: 4px;
  }
</style>
