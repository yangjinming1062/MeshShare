<script lang="ts">
  import { devicePlatform } from '../devicePlatform';
  import { formatRate } from '../format';
  import { describeHardwarePercentages } from '../hardwareDisplay';
  import type { MonitorDevice, MonitorTarget } from '../types';
  import HardwareBars, { compactNetworkRates } from './HardwareBars.svelte';
  import Icon from './Icon.svelte';

  export let device: MonitorDevice;
  export let onOpen: (event: MouseEvent, target: MonitorTarget) => void;

  $: home = device.state === 'home';
  $: web = device.state === 'web';
  $: stale = device.state === 'stale';
  $: platform = devicePlatform(device.platform, web);
  $: metricsId = 'monitor-metrics-' + (device.target.kind === 'home'
    ? 'home'
    : device.target.kind + '-' + encodeURIComponent(device.target.id));
  $: ({ percentages, download, upload } = device.metrics);
  $: description = [
    platform.label,
    stale ? '指标过期' : '',
    ...(web ? ['网页会话'] : [
      ...describeHardwarePercentages(percentages),
      '上传 ' + formatRate(upload),
      '下载 ' + formatRate(download),
    ]),
  ].filter(Boolean).join(' · ');
</script>

<button
  type="button"
  class="row"
  class:home
  data-state={device.state}
  aria-label={home ? '返回本机 ' + device.name : '查看 ' + device.name}
  aria-describedby={metricsId}
  title={device.name + ' · ' + description}
  on:click={(event) => onOpen(event, device.target)}
>
  <span id={metricsId} hidden>{description}</span>
  <span class="rail" aria-hidden="true"></span>
  <span class="glyph" aria-hidden="true"><Icon name={platform.icon} size={13} /></span>
  <span class="identity" aria-hidden="true">
    <span class="name">{device.name}</span>
    {#if stale}
      <span class="chip">过期</span>
    {/if}
  </span>
  {#if web}
    <span class="web-label" aria-hidden="true">网页会话</span>
  {:else}
    <HardwareBars {percentages} {stale} layout="monitor" showLabels={home} />
  {/if}
  {@render compactNetworkRates({ upload, download, stale, monitor: true, placeholder: web ? '—' : '' })}
</button>

<style>
  .row {
    width: 100%;
    height: 38px;
    box-sizing: border-box;
    display: grid;
    grid-template-columns: 3px 22px minmax(0, 1fr) min(92px, 32vw) min(46px, 18vw);
    align-items: center;
    column-gap: min(8px, 2.4vw);
    padding: 0 6px 0 0;
    border: 0;
    border-radius: 7px;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .home {
    height: 46px;
    background: linear-gradient(90deg, #7ea2ff2b, #7ea2ff0d 48%, transparent 80%);
    box-shadow: inset 0 0 0 1px #7ea2ff24;
  }
  .row:hover { background-color: #ffffff0d; }
  .row:focus-visible { outline: 1px solid #a8c2ff; outline-offset: -2px; }

  .rail { height: 20px; border-radius: 2px; background: #3ddc97; box-shadow: 0 0 6px #3ddc9780; }
  .home .rail { height: 26px; background: linear-gradient(#a8c2ff, #5d86ff); box-shadow: 0 0 8px #7ea2ff8c; }
  [data-state="stale"] .rail { background: #f0b03c; box-shadow: 0 0 6px #f0b03c73; }
  [data-state="web"] .rail { background: #8b7bd8; box-shadow: 0 0 6px #8b7bd866; }
  .glyph { display: grid; place-items: center; width: 22px; height: 22px; border-radius: 6px; background: #ffffff12; color: #b7cae6; }
  .home .glyph { background: #7ea2ff33; color: #dce7ff; }

  .identity { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 11.5px; font-weight: 500; color: #cbd9ec; }
  .home .name { font-size: 12px; font-weight: 600; color: #f3f8ff; }
  .chip { flex: none; padding: 0 5px; border: 1px solid #f0b03c61; border-radius: 999px; color: #ffd79a; background: #f0b03c24; font-size: 8px; font-weight: 600; line-height: 12px; white-space: nowrap; }

  .web-label { text-align: end; font-size: 8.5px; color: #99acc6; white-space: nowrap; }
</style>
