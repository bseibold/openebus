<script lang="ts">
  import Card from "../components/Card.svelte";
  import DelayHistogram from "../components/DelayHistogram.svelte";
  import { api, type SendFailures } from "../lib/api";
  import { device } from "../lib/device.svelte";
  import { bytes, uptime } from "../lib/format";
  import { i18n, t } from "../lib/i18n.svelte";

  const s = $derived(device.status);

  /** The non-zero failure counts, e.g. "no response 3, NAK 1". */
  function failureSummary(f: SendFailures): string {
    const parts = (Object.keys(f) as (keyof SendFailures)[])
      .filter((k) => f[k] > 0)
      .map((k) => `${t(`status.failure.${k}`)} ${f[k]}`);
    return parts.length ? parts.join(", ") : t("status.send_failures_none");
  }

  let dismissing = $state(false);
  async function dismissRollback() {
    dismissing = true;
    try {
      await api.dismissRollback();
      await device.refresh();
    } finally {
      dismissing = false;
    }
  }

  /** Badge (short), note (longer, wraps) and badge class for the boot self-check. */
  const signature = $derived.by(() => {
    const sig = s?.firmware.signature;
    if (sig === undefined) return { badge: "", note: "", cls: "" };
    if (typeof sig === "object") {
      const only = sig.signed_by.length === 1 && sig.signed_by[0] === "test";
      return only
        ? { badge: t("status.sig_test"), note: t("status.sig_test_note"), cls: "warn" }
        : {
            badge: t("status.sig_signed"),
            note: t("status.sig_signed_by", { keys: sig.signed_by.join(", ") }),
            cls: "ok",
          };
    }
    const cls = { pending: "", unsigned: "warn", untrusted: "warn", invalid: "bad", mismatch: "warn", error: "warn" }[
      sig
    ];
    const notes: Record<string, string> = {
      untrusted: t("status.sig_untrusted_note"),
      invalid: t("status.sig_invalid_note"),
      mismatch: t("status.sig_mismatch_note"),
      error: t("status.sig_error_note"),
    };
    return { badge: t(`status.sig_${sig}`), note: notes[sig] ?? "", cls };
  });

  /** `off` / `on` badge; burned keys (revoked ones marked) as the note. */
  const secureBoot = $derived.by(() => {
    const sb = s?.firmware.secure_boot;
    if (!sb) return { badge: "", note: "", cls: "" };
    const keys = sb.keys
      .map((k) => {
        const name = !k.readable ? t("status.sb_unreadable") : (k.name ?? k.digest.slice(0, 12));
        return k.revoked ? t("status.sb_revoked", { key: name }) : name;
      })
      .join(", ");
    const note = keys ? t("status.sb_keys", { keys }) : sb.enabled ? t("status.sb_no_keys") : "";
    if (!sb.enabled) return { badge: t("status.sb_off"), note, cls: "" };
    return { badge: t("status.sb_on"), note, cls: sb.test_key ? "bad" : "ok" };
  });
</script>

{#if s}
  {#if s.firmware.last_rollback}
    <div class="banner dismissable" role="alert">
      <span
        >{t("status.rolled_back", {
          build: s.firmware.last_rollback.build,
          reason: s.firmware.last_rollback.reason,
        })}</span
      >
      {#if !device.locked}
        <button type="button" onclick={dismissRollback} disabled={dismissing}>{t("status.dismiss")}</button>
      {/if}
    </div>
  {/if}
  {#if s.firmware.trial}
    <p class="banner" role="status">
      {t("status.trial", {
        s: s.firmware.trial.deadline_s,
        waiting: [
          ...s.firmware.trial.waiting_for.map((w) => t(w === "wifi" ? "status.trial_wifi" : "status.trial_ebus")),
          t("status.trial_time"),
        ].join(", "),
      })}
    </p>
  {/if}
  {#if s.firmware.secure_boot.test_key}
    <p class="banner bad" role="alert">{t("status.sb_test_key")}</p>
  {:else if s.firmware.secure_boot.enabled}
    <!-- a locked device must be recognisable as one -->
    <p class="banner" role="status">{t("status.sb_locked")}</p>
  {/if}
  <div class="grid">
    <Card title={t("status.firmware")}>
      <dl class="kv">
        <dt>{t("status.version")}</dt>
        <dd>{s.firmware.version}</dd>
        <dt>{t(s.firmware.time_kind === "build" ? "status.time_build" : "status.time_commit")}</dt>
        <dd>
          <span class="mono">{s.firmware.build}</span>
          {#if s.firmware.time_kind === "build"}<span class="badge-note">{t("status.time_dirty")}</span>{/if}
        </dd>
        <dt>{t("status.channel")}</dt>
        <dd>{s.firmware.channel}</dd>
        <dt>{t("status.signature")}</dt>
        <dd>
          <span class="badge {signature.cls}">{signature.badge}</span>
          {#if signature.note}<span class="badge-note">{signature.note}</span>{/if}
        </dd>
        <dt>{t("status.secure_version")}</dt>
        <dd class="num">{s.firmware.secure_version}</dd>
        <dt>{t("status.secure_boot")}</dt>
        <dd>
          <span class="badge {secureBoot.cls}">{secureBoot.badge}</span>
          {#if secureBoot.note}<span class="badge-note">{secureBoot.note}</span>{/if}
        </dd>
        {#if s.firmware.secure_boot.enabled}
          <dt>{t("status.sb_efuse_version")}</dt>
          <dd class="num">{s.firmware.secure_boot.efuse_secure_version}</dd>
          <dt>{t("status.sb_image_key")}</dt>
          <dd>
            {#if s.firmware.secure_boot.image_signed_by_chip_key === null}
              <span class="badge">{t("status.sig_pending")}</span>
            {:else if s.firmware.secure_boot.image_signed_by_chip_key}
              <span class="badge ok">{t("status.sb_image_yes")}</span>
            {:else}
              <span class="badge bad">{t("status.sb_image_no")}</span>
              <span class="badge-note">{t("status.sb_image_no_note")}</span>
            {/if}
          </dd>
        {/if}
        <dt>{t("status.board")}</dt>
        <dd>{s.board}</dd>
        <dt>{t("status.uptime")}</dt>
        <dd class="num">{uptime(s.uptime_secs, i18n.lang)}</dd>
        <dt>{t("status.heap")}</dt>
        <dd class="num">
          {t("status.of", {
            used: bytes(s.memory.heap_total - s.memory.heap_free, i18n.lang),
            total: bytes(s.memory.heap_total, i18n.lang),
          })}
          <span class="muted"
            >({t("status.peak", { peak: bytes(s.memory.heap_peak, i18n.lang) })},
            {t("status.ram", { total: bytes(s.memory.ram_total, i18n.lang) })})</span
          >
        </dd>
        <dt>{t("status.stack")}</dt>
        <dd class="num">
          {t("status.of", {
            used: bytes(s.memory.stack_peak, i18n.lang),
            total: bytes(s.memory.stack_total, i18n.lang),
          })}
          <span class="muted">({t("status.stack_note")})</span>
        </dd>
        <dt>{t("status.flash")}</dt>
        <dd class="num">
          {#if s.memory.image_size !== null && s.memory.slot_size !== null}
            {t("status.of", {
              used: bytes(s.memory.image_size, i18n.lang),
              total: bytes(s.memory.slot_size, i18n.lang),
            })}
            ({Math.round((100 * s.memory.image_size) / s.memory.slot_size)} %)
          {:else}–{/if}
          <span class="muted">({t("status.flash_chip", { total: bytes(s.memory.flash_size, i18n.lang) })})</span>
        </dd>
      </dl>
    </Card>
    <Card title={t("status.wifi")}>
      <dl class="kv">
        <dt>{t("status.network")}</dt>
        <dd>{s.wifi.ssid ?? "–"}</dd>
        <dt>{t("status.ip")}</dt>
        <dd class="mono">{s.wifi.ip}</dd>
        <dt>{t("status.rssi")}</dt>
        <dd class="num">{s.wifi.rssi === null ? "–" : `${s.wifi.rssi} dBm`}</dd>
        <dt>{t("status.log")}</dt>
        <dd class="mono">nc {s.wifi.ip} {s.log_port}</dd>
      </dl>
    </Card>
    <Card title={t("status.ebus")}>
      <dl class="kv">
        <dt>{t("status.address")}</dt>
        <dd class="mono">{s.config.address}</dd>
        <dt>{t("status.sending")}</dt>
        <dd>{t(s.config.tx_enabled ? "status.enabled" : "status.disabled")}</dd>
        <dt>{t("status.tx_rest")}</dt>
        <dd>
          {#if s.tx_rest_ok === null}–{:else if s.tx_rest_ok}{t("status.tx_rest_ok")}{:else}<span class="bad-text"
              >{t("status.tx_rest_wrong")}</span
            >{/if}
        </dd>
        <dt>{t("status.signal")}</dt>
        <dd>{t(s.bus.signal ? "status.signal_present" : "status.signal_none")}</dd>
        <dt>{t("status.bytes")}</dt>
        <dd class="num">{s.bus.bytes}</dd>
        <dt>{t("status.telegrams")}</dt>
        <dd class="num">{s.bus.decoded}</dd>
        <dt title={t("status.unanswered_hint")}>{t("status.unanswered")}</dt>
        <dd class="num">{s.bus.unanswered}</dd>
        <dt title={t("status.rejected_hint")}>{t("status.rejected")}</dt>
        <dd class="num">{s.bus.rejected}</dd>
        <dt>{t("status.failed")}</dt>
        <dd class="num">{s.bus.failed}</dd>
        <dt>{t("status.rx_errors")}</dt>
        <dd class="num">{s.bus.rx_errors}</dd>
        <dt title={t("status.lost_hint")}>{t("status.lost")}</dt>
        <dd class="num">{s.bus.rx_dropped} / {s.bus.decoder_missed} / {s.bus.api_missed}</dd>
        <dt>{t("status.sent")}</dt>
        <dd class="num">{s.bus.sent_ok} / {s.bus.sent_failed}</dd>
        {#if s.bus.send_failures}
          <dt title={t("status.send_failures_hint")}>{t("status.send_failures")}</dt>
          <dd>{failureSummary(s.bus.send_failures)}</dd>
        {/if}
        {#if s.bus.arbitration_lost_rounds !== undefined}
          <dt title={t("status.arbitration_rounds_hint")}>{t("status.arbitration_rounds")}</dt>
          <dd class="num">{s.bus.arbitration_lost_rounds} / {s.bus.arbitration_unseen_rounds}</dd>
        {/if}
        <dt>{t("status.arbitrations")}</dt>
        <dd class="num">{s.bus.arbitrations} ({t("status.syn_missed")}: {s.bus.syn_missed})</dd>
        <dt>{t("status.arbitration_delay")}</dt>
        <dd class="num">
          {s.bus.arbitration_delay_us ? `${s.bus.arbitration_delay_us[0]} … ${s.bus.arbitration_delay_us[1]} µs` : "–"}
          <span class="muted"
            >({t("status.target", { min: s.bus.arbitration_target_us[0], max: s.bus.arbitration_target_us[1] })})</span
          >
        </dd>
      </dl>
      {#if s.bus.arbitration_entry_histogram}
        <DelayHistogram
          histogram={s.bus.arbitration_entry_histogram}
          target={[s.bus.arbitration_entry_histogram.start_us, s.bus.arbitration_target_us[0]]}
          label={t("status.histogram_entry")}
          window={t("status.histogram_slack")}
        />
      {/if}
      {#if s.bus.arbitration_write_histogram}
        <DelayHistogram
          histogram={s.bus.arbitration_write_histogram}
          target={s.bus.arbitration_target_us}
          label={t("status.histogram_written")}
          window={t("status.histogram_window")}
        />
      {/if}
      <DelayHistogram
        histogram={s.bus.arbitration_histogram}
        target={s.bus.arbitration_target_us}
        label={t("status.histogram_echo")}
        window={t("status.histogram_window")}
      />
      {#if s.bus.arbitration_others_histogram}
        <DelayHistogram
          histogram={s.bus.arbitration_others_histogram}
          target={s.bus.arbitration_target_us}
          label={t("status.histogram_others")}
          window={t("status.histogram_window")}
        />
      {/if}
    </Card>
  </div>
{/if}

<style>
  .bad-text {
    color: var(--bad);
  }
</style>
