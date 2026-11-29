<script lang="ts">
  import { onDestroy } from "svelte";
  import { session } from "../lib/session.svelte";
  import { device } from "../lib/device.svelte";
  import { api, WaitError } from "../lib/api";
  import { minutesSeconds } from "../lib/format";
  import { t } from "../lib/i18n.svelte";

  let password = $state("");
  let wrong = $state(false);
  let error = $state<string | null>(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    error = null;
    try {
      wrong = !(await session.login(password));
      if (!wrong) {
        password = "";
        await device.refresh();
      }
    } catch (err) {
      error = err instanceof Error ? err.message : String(err);
    }
  }

  // --- button login ---
  type ButtonState = "idle" | "waiting" | "late" | "busy";
  let button = $state<ButtonState>("idle");
  let left = $state(0);
  let waitS = $state(0);
  let timer: ReturnType<typeof setInterval> | null = null;

  function stop() {
    if (timer) clearInterval(timer);
    timer = null;
  }
  onDestroy(stop);

  async function buttonLogin() {
    error = null;
    stop();
    try {
      const r = await api.buttonLogin();
      left = r.pending_s;
      button = "waiting";
      timer = setInterval(() => void poll(), 1000);
    } catch (err) {
      if (err instanceof WaitError) {
        waitS = err.wait_s;
        button = "busy";
      } else {
        error = err instanceof Error ? err.message : String(err);
      }
    }
  }

  async function poll() {
    left -= 1;
    await device.refresh();
    const s = device.status?.session;
    if (s && !s.pending) {
      stop();
      button = "idle";
    } else if (left <= 0) {
      stop();
      button = "late";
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
    <button type="submit" class="primary" disabled={session.busy || !password}>
      {session.busy ? t("auth.checking") : t("auth.login")}
    </button>
  </div>
  {#if wrong}<p class="banner bad" role="alert">{t("auth.wrong")}</p>{/if}
  {#if error}<p class="banner bad" role="alert">{t("error.request", { error })}</p>{/if}
</form>

<div class="login">
  <div>
    <button type="button" onclick={buttonLogin} disabled={button === "waiting"}>{t("auth.button")}</button>
  </div>
  {#if button === "waiting"}
    <p class="banner" role="status">{t("auth.button_press", { time: minutesSeconds(Math.max(0, left)) })}</p>
  {:else if button === "late"}
    <p class="banner bad" role="alert">{t("auth.button_late")}</p>
  {:else if button === "busy"}
    <p class="banner bad" role="alert">{t("auth.button_busy", { wait: waitS })}</p>
  {/if}
</div>

<style>
  .row {
    align-items: end;
  }
  .login {
    display: grid;
    gap: 8px;
    margin-top: 8px;
  }
  label {
    display: grid;
    gap: 4px;
  }
</style>
