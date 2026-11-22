<script lang="ts">
  import Badge from "../components/Badge.svelte";
  import Card from "../components/Card.svelte";
  import { HttpApi } from "../lib/api/http";
  import type { PluginInfo } from "../lib/api/types";
  import { live } from "../lib/live.svelte";
  import { age, dateTime } from "../lib/format";
  import { i18n, t } from "../lib/i18n.svelte";

  const api = new HttpApi();
  let plugins = $state<PluginInfo[] | null>(null);
  let pluginError = $state<string | null>(null);

  async function loadPlugins() {
    try {
      plugins = await api.plugins();
      pluginError = null;
    } catch (err) {
      pluginError = err instanceof Error ? err.message : String(err);
    }
  }

  $effect(() => {
    void loadPlugins();
    const timer = setInterval(() => void loadPlugins(), 5000);
    return () => clearInterval(timer);
  });

  const kind = (state: PluginInfo["state"]) =>
    state === "running" ? "ok" : state === "failed" ? "bad" : state === "starting" ? "warn" : "neutral";
</script>

<h1>{t("route.system")}</h1>
<div class="grid">
  <Card title={t("system.adapter")}>
    {#if live.status}
      <dl class="kv">
        <dt>{t("system.connection")}</dt>
        <dd>
          {t("system.connection_for", {
            state: t(live.status.connected ? "status.connected" : "status.disconnected"),
            age: age(live.status.since, live.now, i18n.lang),
          })}
        </dd>
        <dt>{t("system.adapter")}</dt>
        <dd>{live.status.adapter ?? "–"}</dd>
        <dt>{t("system.bus_signal")}</dt>
        <dd>{live.status.signal ? t("system.present") : t("system.none")}</dd>
      </dl>
    {/if}
  </Card>
  <Card title={t("system.since_start")}>
    {#if live.status}
      <dl class="kv">
        <dt>{t("system.started")}</dt>
        <dd>
          {dateTime(live.status.started, i18n.lang)} ({t("system.ago", { age: age(live.status.started, live.now, i18n.lang) })})
        </dd>
        <dt>{t("system.telegrams")}</dt>
        <dd class="num">{live.status.telegrams}</dd>
        <dt>{t("system.decoded")}</dt>
        <dd class="num">{live.status.decoded}</dd>
        <dt title={t("system.unanswered_hint")}>{t("system.unanswered")}</dt>
        <dd class="num">{live.status.unanswered}</dd>
        <dt title={t("system.rejected_hint")}>{t("system.rejected")}</dt>
        <dd class="num">{live.status.rejected}</dd>
        <dt>{t("system.bus_errors")}</dt>
        <dd class="num">{live.status.bus_errors}</dd>
        <dt>{t("system.last_error")}</dt>
        <dd>{live.status.last_error ?? "–"}</dd>
      </dl>
    {/if}
  </Card>
  <Card title={t("system.plugins")}>
    {#if pluginError}
      <p class="small muted">{pluginError}</p>
    {:else if plugins && plugins.length === 0}
      <p class="small muted">{t("system.no_plugins")}</p>
    {:else if plugins}
      <dl class="kv">
        {#each plugins as p (p.id)}
          <dt>{p.id}{p.id !== p.name ? ` (${p.name})` : ""}</dt>
          <dd>
            <Badge kind={kind(p.state)}>{t(`plugin.${p.state}`)}</Badge>
            {p.status ?? ""}
            <div class="small muted">
              {t("system.events", { count: p.events })}{p.dropped > 0 ? `, ${t("system.dropped", { count: p.dropped })}` : ""}{p.error
                ? ` · ${t("system.plugin_error", { error: p.error })}`
                : ""}
            </div>
          </dd>
        {/each}
      </dl>
    {/if}
  </Card>
  <Card title={t("system.access")}>
    <dl class="kv">
      <dt>{t("system.user")}</dt>
      <dd>{live.identity?.user ?? t("system.anonymous")}</dd>
      <dt>{t("system.permissions")}</dt>
      <dd>{live.identity?.permissions.join(", ") || t("system.none")}</dd>
      <dt>{t("system.event_stream")}</dt>
      <dd>{t(`stream.${live.stream}`)}</dd>
    </dl>
    <p class="small muted">{t("system.api")} <a href="/api/v1/openapi.json">/api/v1/openapi.json</a></p>
  </Card>
</div>
