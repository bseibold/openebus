<script lang="ts">
  import { onMount } from "svelte";
  import Badge from "./components/Badge.svelte";
  import Overview from "./views/Overview.svelte";
  import Monitor from "./views/Monitor.svelte";
  import Send from "./views/Send.svelte";
  import System from "./views/System.svelte";
  import { router } from "./lib/router.svelte";
  import { ROUTES, hrefFor, type RouteName } from "./lib/router";
  import { live } from "./lib/live.svelte";
  import { i18n, t } from "./lib/i18n.svelte";
  import { LANGUAGES, LANGUAGE_NAMES } from "./lib/i18n";

  /** The language the switch changes to (the next one). */
  const nextLanguage = $derived(LANGUAGES[(LANGUAGES.indexOf(i18n.lang) + 1) % LANGUAGES.length]!);

  const routeLabel = (r: RouteName) => t(`route.${r}`);

  onMount(() => {
    live.start();
    return () => live.stop();
  });

  $effect(() => {
    document.title = `${routeLabel(router.route.name)} · openebus-daemon`;
  });

  let main: HTMLElement;
  // Move focus to the content after navigation (screen readers, keyboard users).
  let first = true;
  $effect(() => {
    void router.route.name;
    if (first) first = false;
    else main?.focus();
  });
</script>

<a class="skip" href="#content" onclick={(e) => { e.preventDefault(); main.focus(); }}>{t("app.skip")}</a>

<header class="top">
  <div class="inner">
    <span class="brand">openebus-<strong>daemon</strong></span>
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
      {#if live.status}
        <Badge kind={live.status.connected ? (live.status.signal ? "ok" : "warn") : "bad"}>
          {t("status.adapter", {
            state: t(live.status.connected ? (live.status.signal ? "status.connected" : "status.no_signal") : "status.disconnected"),
          })}
        </Badge>
      {/if}
      {#if live.stream !== "open"}<Badge kind="warn">{t("status.stream", { state: t(`stream.${live.stream}`) })}</Badge>{/if}
      {#if live.identity?.user}<Badge>{live.identity.user}</Badge>{/if}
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
  {#if live.error}
    <p class="banner bad" role="alert">{t("app.unreachable", { error: live.error })}</p>
  {/if}
  {#if !router.route.known}
    <p class="banner">{t("app.unknown_page")}</p>
  {/if}
  {#if router.route.name === "overview"}
    <Overview />
  {:else if router.route.name === "monitor"}
    <Monitor />
  {:else if router.route.name === "send"}
    <Send />
  {:else}
    <System />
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
