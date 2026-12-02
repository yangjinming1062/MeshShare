<script module lang="ts">
  import { formatRateCompact } from '../format';

  type CompactRates = {
    upload: number | null | undefined;
    download: number | null | undefined;
    placeholder?: string;
    monitor?: boolean;
    stale?: boolean;
  };

  export { compactNetworkRates };
</script>

<script lang="ts">
  import { formatPercent } from '../format';
  import { hardwareLoadWarningPercent, hardwareMetricLabels } from '../hardwareDisplay';
  import type { HardwarePercentages } from '../types';

  export let percentages: HardwarePercentages | undefined = undefined;
  export let captions: readonly [string, string, string, string] | undefined = undefined;
  export let layout: 'compact' | 'panel' | 'monitor' = 'compact';
  export let showLabels = true;
  export let stale = false;
</script>

<span
  class="hardware-bars"
  class:compact-bars={layout === 'compact'}
  class:monitor-bars={layout === 'monitor'}
  class:stale
  aria-hidden={layout === 'panel' ? undefined : true}
>
  {#if percentages}
    {#each hardwareMetricLabels as label, index}
      {@const value = percentages[index]}
      {@const caption = captions?.[index]}
      <span class="column" class:unavailable={value === null} class:hot={value !== null && value >= hardwareLoadWarningPercent}>
        {#if showLabels}<span class="label">{label}</span>{/if}
        <span class="track" aria-hidden="true">
          {#if value !== null}<span class="fill" style:height={value + '%'}></span>{/if}
        </span>
        <span class="value">
          {#if value === null && layout === 'panel'}
            <span aria-hidden="true">—</span><span class="sr-only">不可读</span>
          {:else}
            {formatPercent(value)}
          {/if}
        </span>
        {#if caption}
          <span class="caption" title={caption}>{caption}</span>
        {/if}
      </span>
    {/each}
  {:else}
    {#each hardwareMetricLabels as label}<span class="column label">{label}</span>{/each}
  {/if}
</span>

{#snippet compactNetworkRates(rates: CompactRates)}
  <span class="network-rates" class:monitor-rates={rates.monitor} class:stale={rates.stale} aria-hidden="true">
    {#if rates.placeholder}
      <span class="placeholder">{rates.placeholder}</span>
    {:else}
      <span class="arrow">↑</span><span class="rate">{formatRateCompact(rates.upload)}</span>
      <span class="arrow">↓</span><span class="rate">{formatRateCompact(rates.download)}</span>
    {/if}
  </span>
{/snippet}

<style>
  .hardware-bars { display: grid; grid-template-columns: repeat(4, var(--hardware-column-width, minmax(0, 1fr))); gap: var(--hardware-column-gap, 4px); }
  .column { display: flex; flex-direction: column; align-items: center; gap: var(--hardware-item-gap, 2px); min-width: 0; text-align: center; --bar-color: var(--metric-cpu, var(--primary)); }
  .column:nth-child(2) { --bar-color: var(--metric-gpu); }
  .column:nth-child(3) { --bar-color: var(--metric-memory); }
  .column:nth-child(4) { --bar-color: var(--metric-vram); }
  .label { color: var(--bar-color); font-size: 10.5px; font-weight: 650; line-height: var(--hardware-label-height, 12px); white-space: nowrap; }
  .track { position: relative; width: var(--hardware-track-width, 9px); height: var(--hardware-track-height, 20px); overflow: hidden; border-radius: var(--hardware-track-radius, 2px); background: var(--surface-3); }
  .fill { position: absolute; inset: auto 0 0; min-height: 2px; border-radius: inherit; background: var(--bar-color); }
  .value { color: var(--hardware-value-color, var(--muted)); font: var(--hardware-value-font, 10px/12px var(--font-data)); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .hot .track { outline: 1px solid var(--metric-warning); outline-offset: -1px; }
  .hot .value { color: var(--warning-ink); font-weight: 700; }
  .unavailable .track { background: transparent; box-shadow: inset 0 -1px var(--line-strong); }
  .unavailable .value, .stale :is(.label, .value) { color: var(--muted); }
  .stale .track { opacity: .48; }
  .compact-bars.stale .value { opacity: .95; }

  .monitor-bars {
    --metric-cpu: #6b9bff;
    --metric-gpu: #b18cff;
    --metric-memory: #35d0b0;
    --metric-vram: #f5b64a;
    --hardware-column-width: minmax(0, 20px);
    --hardware-column-gap: min(4px, 1.2vw);
    --hardware-item-gap: 1px;
    --hardware-track-width: 10px;
    --hardware-track-height: 24px;
    justify-content: end;
    padding-bottom: 1px;
    border-bottom: 1px solid #b9d0f51f;
  }
  .monitor-bars .label { color: #97abc8; font-size: 7.5px; font-weight: 400; line-height: 8px; letter-spacing: .04em; }
  .monitor-bars .column:nth-child(-n+2) .label { font-family: var(--font-data); }
  .monitor-bars .track { background: #a0badc24; }
  .monitor-bars .hot .track { outline: 0; }
  .monitor-bars .hot .fill { background: linear-gradient(white 2px, var(--bar-color) 2px); }
  .monitor-bars .unavailable .track { background: #a0badc0f; box-shadow: inset 0 0 0 1px #a0badc14; }
  .monitor-bars .value { color: #91a4c0; font-size: min(7.5px, 2.8vw); font-weight: 400; line-height: 8px; }
  .monitor-bars.stale .track { opacity: .55; }
  .monitor-bars.stale .value { color: #8194b0; }

  .network-rates { display: grid; grid-template-columns: 8px minmax(0, 1fr); gap: 1px 3px; align-items: baseline; min-width: 0; color: var(--muted); font: 10.5px/13px var(--font-data); font-variant-numeric: tabular-nums; }
  .arrow { text-align: center; }
  .rate { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink-2); font-weight: 600; }
  .placeholder { grid-column: 1 / -1; font-family: var(--font-ui); }
  .stale .rate { color: inherit; font-weight: 400; }

  .monitor-rates { grid-template-columns: 7px minmax(0, 1fr); column-gap: 2px; color: #a0b5d2; font-size: 8.5px; line-height: 11px; }
  .monitor-rates .arrow { color: #8298b9; }
  .monitor-rates .rate { color: inherit; font-weight: 400; }
  .monitor-rates .placeholder { font-family: inherit; text-align: end; }
  .monitor-rates.stale { opacity: .55; }
</style>
