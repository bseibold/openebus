<script lang="ts">
  import { t } from "../lib/i18n.svelte";

  /** A delay histogram from the status; `target`: the window shown green
   * (bars outside it red), `label`: what was measured, `window`: what the
   * green range means. */
  let {
    histogram,
    target,
    label,
    window,
  }: {
    histogram: { start_us: number; width_us: number; counts: number[]; below: number; above: number };
    target: [number, number];
    label: string;
    window: string;
  } = $props();

  const W = 400;
  const H = 110;
  const PLOT = 88; // bar area height, labels below
  const n = $derived(histogram.counts.length);
  const end = $derived(histogram.start_us + n * histogram.width_us);
  const max = $derived(Math.max(1, ...histogram.counts));
  const total = $derived(histogram.counts.reduce((a, b) => a + b, 0) + histogram.below + histogram.above);
  const bw = $derived(W / n);
  const x = (us: number) => ((us - histogram.start_us) / (end - histogram.start_us)) * W;
  const inside = (i: number) => {
    const lo = histogram.start_us + i * histogram.width_us;
    return lo >= target[0] && lo + histogram.width_us <= target[1];
  };
</script>

{#if total > 0}
  <figure class="hist">
    <svg viewBox="0 0 {W} {H}" role="img" aria-label={label}>
      <rect class="window" x={x(target[0])} y="0" width={x(target[1]) - x(target[0])} height={PLOT} />
      {#each histogram.counts as c, i (i)}
        {#if c > 0}
          {@const h = Math.max(1.5, (c / max) * (PLOT - 4))}
          <rect class={inside(i) ? "hbar" : "hbar out"} x={i * bw + 0.5} y={PLOT - h} width={bw - 1} height={h}>
            <title
              >{histogram.start_us + i * histogram.width_us}–{histogram.start_us + (i + 1) * histogram.width_us} µs: {c}</title
            >
          </rect>
        {/if}
      {/each}
      <line class="axis" x1="0" y1={PLOT} x2={W} y2={PLOT} />
      {#each [target[0], (target[0] + target[1]) / 2, target[1]] as us (us)}
        <line class="tick" x1={x(us)} y1={PLOT} x2={x(us)} y2={PLOT + 4} />
        <text x={x(us)} y={H - 3} text-anchor="middle">{us}</text>
      {/each}
    </svg>
    <figcaption class="muted">
      <b>{label}</b>: {t("status.histogram_caption", { width: histogram.width_us, max, window })}
      {#if histogram.below || histogram.above}
        · <span class="warn-text"
          >{t("status.histogram_outside", { below: histogram.below, above: histogram.above })}</span
        >
      {/if}
    </figcaption>
  </figure>
{/if}

<style>
  .hist {
    margin: 12px 0 0;
  }
  svg {
    display: block;
    width: 100%;
    max-width: 520px;
    height: auto;
  }
  .window {
    fill: var(--ok-bg);
  }
  .hbar {
    fill: var(--accent);
  }
  .hbar.out {
    fill: var(--bad);
  }
  .axis,
  .tick {
    stroke: var(--text-muted);
  }
  text {
    fill: var(--text-muted);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  figcaption {
    font-size: 0.85em;
    margin-top: 4px;
  }
  .warn-text {
    color: var(--warn);
  }
</style>
