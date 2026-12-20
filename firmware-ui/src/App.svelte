<script lang="ts">
  import { onMount } from "svelte";
  import Badge from "./components/Badge.svelte";
  import Status from "./views/Status.svelte";
  import Monitor from "./views/Monitor.svelte";
  import Values from "./views/Values.svelte";
  import Settings from "./views/Settings.svelte";
  import Update from "./views/Update.svelte";
  import { router } from "./lib/router.svelte";
  import { ROUTES, hrefFor, type RouteName } from "./lib/router";
  import { device } from "./lib/device.svelte";
  import { session } from "./lib/session.svelte";
  import { i18n, t } from "./lib/i18n.svelte";
  import { minutesSeconds } from "./lib/format";
  import { LANGUAGES, LANGUAGE_NAMES } from "./lib/i18n";

  /** The language the switch changes to (the next one). */
  const nextLanguage = $derived(LANGUAGES[(LANGUAGES.indexOf(i18n.lang) + 1) % LANGUAGES.length]!);

  const routeLabel = (r: RouteName) => t(`route.${r}`);
  const signal = $derived(device.status?.bus.signal ?? false);

  // Seconds left of a button session: counted down locally, resynchronised with every status.
  let sessionLeft = $state<number | null>(null);
  $effect(() => {
    const s = device.status?.session;
    sessionLeft = s && s.via === "button" && !s.pending ? s.expires_s : null;
  });
  onMount(() => {
    const tick = setInterval(() => {
      if (sessionLeft !== null) sessionLeft = Math.max(0, sessionLeft - 1);
    }, 1000);
    return () => clearInterval(tick);
  });

  onMount(() => {
    device.start();
    return () => device.stop();
  });

  // A new firmware brings its own web interface: load it, unless a form has unsaved changes.
  $effect(() => {
    if (device.newFirmware && !device.editing) location.reload();
  });

  $effect(() => {
    document.title = `${routeLabel(router.route.name)} · openebus`;
  });

  let main: HTMLElement;
  // Move focus to the content after navigation (screen readers, keyboard users).
  let first = true;
  $effect(() => {
    void router.route.name;
    if (first) first = false;
    else main?.focus();
  });

  async function logout() {
    try {
      await session.logout();
    } catch {
      /* the status refresh shows the state */
    }
  }
</script>

<a
  class="skip"
  href="#content"
  onclick={(e) => {
    e.preventDefault();
    main.focus();
  }}>{t("app.skip")}</a
>

<header class="top">
  <div class="inner">
    <span class="brand">openebus-<strong>adapter</strong></span>
    <nav aria-label={t("nav.main")}>
      <ul>
        {#each ROUTES as r (r)}
          <li>
            <a href={hrefFor(r)} aria-current={router.route.name === r ? "page" : undefined}>{routeLabel(r)}</a>
          </li>
        {/each}
      </ul>
    </nav>
    <div class="status" aria-live="polite">
      {#if device.status}
        <Badge kind={signal ? "ok" : "warn"}>{t(signal ? "badge.signal" : "badge.no_signal")}</Badge>
        {#if device.status.password_set && device.status.authorized && device.status.session}
          <Badge>{t("auth.logged_in")}</Badge>
          <button type="button" class="small" onclick={logout}>{t("auth.logout")}</button>
        {/if}
      {/if}
      <button
        type="button"
        class="language"
        lang={nextLanguage}
        title={`${t("app.language")}: ${LANGUAGE_NAMES[nextLanguage]}`}
        aria-label={`${t("app.language")}: ${LANGUAGE_NAMES[nextLanguage]}`}
        onclick={() => i18n.set(nextLanguage)}>{nextLanguage.toUpperCase()}</button
      >
    </div>
  </div>
</header>

<main id="content" tabindex="-1" bind:this={main}>
  {#if device.error}
    <p class="banner bad" role="alert">{t("app.unreachable", { error: device.error })}</p>
  {/if}
  {#if device.newFirmware}
    <p class="banner" role="status">
      {t("app.new_firmware")}
      <button type="button" class="small" onclick={() => location.reload()}>{t("app.reload")}</button>
    </p>
  {/if}
  {#if sessionLeft !== null}
    <p class="banner" role="status">{t("app.button_session", { time: minutesSeconds(sessionLeft) })}</p>
  {/if}
  {#if device.status && !device.status.password_set}
    <p class="banner">
      {t("app.no_password")}
      {#if router.route.name !== "settings"}<a href={hrefFor("settings")}>{t("app.set_password")}</a>{/if}
    </p>
  {/if}
  {#if !router.route.known}
    <p class="banner">{t("app.unknown_page")}</p>
  {/if}
  {#if router.route.name === "status"}
    <Status />
  {:else if router.route.name === "values"}
    <Values />
  {:else if router.route.name === "monitor"}
    <Monitor />
  {:else if router.route.name === "settings"}
    <Settings />
  {:else}
    <Update />
  {/if}
</main>

<style>
  .top {
    background: var(--surface);
    border-bottom: 1px solid var(--border);
    position: sticky;
    top: 0;
    z-index: 5;
  }
  .inner {
    max-width: 1100px;
    margin: 0 auto;
    padding: 8px 16px;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 20px;
  }
  .brand {
    font-size: 1.15rem;
  }
  nav ul {
    list-style: none;
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin: 0;
    padding: 0;
  }
  nav a {
    display: block;
    padding: 6px 12px;
    border-radius: 6px;
    text-decoration: none;
    color: var(--text);
    font-weight: 600;
  }
  nav a:hover {
    background: var(--surface-2);
  }
  nav a[aria-current="page"] {
    background: var(--accent);
    color: var(--accent-text);
  }
  .status {
    margin-left: auto;
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    align-items: center;
  }
  .small {
    font-size: 0.8rem;
    padding: 1px 9px;
    min-height: 0;
  }
  .language {
    font: inherit;
    font-size: 0.8rem;
    font-weight: 600;
    line-height: inherit;
    padding: 1px 9px;
    border-radius: 999px;
    min-height: 0;
  }
  main {
    max-width: 1100px;
    margin: 0 auto;
    padding: 16px;
    display: grid;
    gap: var(--gap);
    outline: none;
  }
  .skip {
    position: absolute;
    left: -999px;
    top: 0;
    background: var(--accent);
    color: var(--accent-text);
    padding: 8px 12px;
    z-index: 10;
  }
  .skip:focus {
    left: 8px;
  }
</style>
