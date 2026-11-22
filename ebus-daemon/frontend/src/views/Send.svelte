<script lang="ts">
  import Card from "../components/Card.svelte";
  import { live } from "../lib/live.svelte";
  import { ApiError } from "../lib/api/http";
  import { parseByte, parseHex, spacedHex, timeOfDay } from "../lib/format";
  import { i18n, t } from "../lib/i18n.svelte";

  interface Result {
    time: number;
    request: string;
    ok: boolean;
    text: string;
  }

  let dst = $state("08");
  let pb = $state("07");
  let sb = $state("04");
  let data = $state("");
  let busy = $state(false);
  let results = $state<Result[]>([]);

  const parsed = $derived({ dst: parseByte(dst), pb: parseByte(pb), sb: parseByte(sb), data: parseHex(data) });
  const valid = $derived(
    parsed.dst !== null && parsed.pb !== null && parsed.sb !== null && parsed.data !== null && parsed.data.length <= 32,
  );
  const maySend = $derived(live.identity?.permissions.includes("send") ?? false);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!valid || busy) return;
    const request = { dst: parsed.dst!, pb: parsed.pb!, sb: parsed.sb!, data: parsed.data! };
    const label = `${request.dst} ${request.pb}${request.sb} ${spacedHex(request.data)}`.trim();
    busy = true;
    try {
      const r = await live.api.send(request);
      results = [
        { time: Date.now(), request: label, ok: true, text: r.response != null ? t("send.response", { data: spacedHex(r.response) || t("send.empty") }) : t("send.sent") },
        ...results,
      ].slice(0, 20);
      // the browser now has the credentials
      void live.refreshIdentity();
    } catch (err) {
      const text =
        err instanceof ApiError && err.status === 401
          ? t("send.login_required")
          : err instanceof Error
            ? err.message
            : String(err);
      results = [{ time: Date.now(), request: label, ok: false, text }, ...results].slice(0, 20);
    } finally {
      busy = false;
    }
  }
</script>

<h1>{t("route.send")}</h1>
<p class="banner">
  {t("send.intro_1")} <span class="mono">07 04</span> {t("send.intro_2")}
  <span class="mono">50 22</span> {t("send.intro_3")}
</p>
{#if !maySend}
  <p class="muted">
    {live.identity?.user ? t("send.not_allowed", { user: live.identity.user }) : t("send.login_needed")}
  </p>
{/if}
<Card title={t("send.telegram")}>
  <form class="row form" onsubmit={submit}>
    <label>{t("send.destination")} <input type="text" size="3" bind:value={dst} aria-invalid={parsed.dst === null} /></label>
    <label>PB <input type="text" size="3" bind:value={pb} aria-invalid={parsed.pb === null} /></label>
    <label>SB <input type="text" size="3" bind:value={sb} aria-invalid={parsed.sb === null} /></label>
    <label class="data">{t("send.data")} <input type="text" bind:value={data} placeholder="cc 0c 00" aria-invalid={parsed.data === null} /></label>
    <button class="primary" type="submit" disabled={!valid || busy}>{busy ? t("send.sending") : t("send.send")}</button>
  </form>
</Card>
{#if results.length > 0}
  <Card title={t("send.results")}>
    <ul class="plain">
      {#each results as r, i (r.time + ":" + i)}
        <li>
          <span class="num muted">{timeOfDay(r.time, i18n.lang)}</span>
          <span class="mono">{r.request}</span>:
          <span class={r.ok ? "" : "error"}>{r.text}</span>
        </li>
      {/each}
    </ul>
  </Card>
{/if}

<style>
  .form {
    flex-wrap: wrap;
    gap: 12px;
    align-items: end;
  }
  .data {
    flex: 1 1 16em;
  }
  .data input {
    width: 100%;
  }
</style>
