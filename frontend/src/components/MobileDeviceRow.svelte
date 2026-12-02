<script module lang="ts">
  export const mobileDeviceMetricLabels = ['CPU', 'GPU', '内存', '显存'] as const;
</script>

<script lang="ts">
  import { devicePlatform } from '../devicePlatform';
  import { formatPercent, formatRate, gpuMemoryPercent, gpuUtilization, memoryPercent } from '../format';
  import { HEADLESS_CAPABILITY, peerTargetBase } from '../peers';
  import type { HardwareMetrics, PeerInfo } from '../types';
  import Icon from './Icon.svelte';

  export let peer: PeerInfo;
  export let metrics: HardwareMetrics | null;
  export let access: boolean;
  export let accessOrigin: string | undefined = undefined;
  export let transferring: boolean;
  export let expanded: boolean;
  export let onToggle: () => void;
  export let onSend: () => void;
  export let onSendFolder: (() => void) | null;
  export let onTerminal: (() => void) | null;

  $: detailsId = 'phone-device-details-' + encodeURIComponent(peer.node_id);
  $: platform = devicePlatform(peer.platform, false);
  $: headless = peer.platform === 'linux' && peer.capabilities.includes(HEADLESS_CAPABILITY);
  $: system = headless ? 'Linux 无界面服务' : platform.label;
  $: announcedAddress = peer.addresses[0];
  $: endpoint = readEndpoint(accessOrigin ?? peerTargetBase(peer, null))
    ?? readEndpoint(peer.endpoint)
    ?? readEndpoint(announcedAddress?.url);
  $: address = endpoint?.address ?? announcedAddress?.address;
  $: connection = [system, access ? '接入节点' : '', endpoint?.host || address || '—'].filter(Boolean).join(' · ');
  $: metricsStatus = peer.metrics_stale ? '指标已过期' : metrics ? '' : '指标采集中';
  $: subtitle = metricsStatus || (headless ? '无界面服务' : address || '在线');
  $: percentages = [
    metrics?.cpu_usage_percent,
    gpuUtilization(metrics),
    memoryPercent(metrics),
    gpuMemoryPercent(metrics),
  ].map((value) => value != null && Number.isFinite(value) ? Math.max(0, Math.min(100, value)) : null);
  $: description = [
    system,
    access ? '接入节点' : '',
    address,
    transferring ? '正在收发' : '',
    metricsStatus,
    ...percentages.map((value, index) => mobileDeviceMetricLabels[index] + ' ' + (value === null ? '不可读' : formatPercent(value))),
  ].filter(Boolean).join('，');

  function readEndpoint(value: string | null | undefined): { address: string; host: string } | null {
    if (!value) return null;
    try {
      const { hostname, port, protocol } = new URL(value);
      const address = hostname.startsWith('[') ? hostname.slice(1, -1) : hostname;
      if (protocol === 'http:' || protocol === 'ws:') return { address, host: `${hostname}:${port || '80'}` };
      if (protocol === 'https:' || protocol === 'wss:') return { address, host: `${hostname}:${port || '443'}` };
    } catch {
      // URL 不可解析时，调用方继续尝试其它地址。
    }
    return null;
  }
</script>

<li class="row" class:access class:stale={peer.metrics_stale} class:transferring>
  <button
    type="button"
    class="summary"
    aria-expanded={expanded}
    aria-controls={detailsId}
    aria-label={peer.node_name + ' 的连接详情'}
    aria-describedby={detailsId + '-summary'}
    on:click={onToggle}
  >
    <span class="rail" aria-hidden="true"></span>
    <span class="platform" aria-hidden="true"><Icon name={platform.icon} /></span>
    <span class="identity">
      <span class="name" title={peer.node_name}>{peer.node_name}</span>
      <span class="subtitle">{access ? '接入 · ' : ''}{subtitle}</span>
    </span>
    <span class="phone-device-metrics metrics" aria-hidden="true">
      {#each percentages as value, index (mobileDeviceMetricLabels[index])}
        <span class="metric" class:unavailable={value === null} class:hot={value !== null && value >= 85}>
          <span class="track">
            {#if value !== null}<span class="fill" style:height={value + '%'}></span>{/if}
          </span>
          <span class="value">{formatPercent(value)}</span>
        </span>
      {/each}
    </span>
    <span class="caret" aria-hidden="true"><Icon name="chevron" size={10} /></span>
  </button>
  <div class="actions">
    {#if onSendFolder}
      <button type="button" class="folder" aria-label={'向 ' + peer.node_name + ' 发送文件夹'} on:click={onSendFolder}>
        <Icon name="folder" size={14} />文件夹
      </button>
    {/if}
    <button type="button" class="send" aria-label={'向 ' + peer.node_name + ' 发送文件'} title="发送文件" on:click={onSend}>
      <Icon name="send" size={18} />
    </button>
  </div>
  <span id={detailsId + '-summary'} class="sr-only">{description}</span>

  <div id={detailsId} class="details" role="region" aria-label={peer.node_name + ' 的连接详情'} hidden={!expanded}>
    {#if expanded}
      <p class="details-title">{peer.node_name}</p>
      <dl class="details-lines">
        <dt>连接</dt>
        <dd>{connection}</dd>
        <dt>网络</dt>
        <dd>
          {#if metricsStatus}
            {metricsStatus}
          {:else}
            <span aria-hidden="true">↓</span><span class="sr-only">下载</span>{' ' + formatRate(metrics?.network_down_bytes_per_sec)} ·
            <span aria-hidden="true">↑</span><span class="sr-only">上传</span>{' ' + formatRate(metrics?.network_up_bytes_per_sec)}
          {/if}
        </dd>
      </dl>
      {#if onTerminal}
        <button type="button" class="terminal" on:click={onTerminal}>
          <span class="terminal-icon"><Icon name="terminal" /></span>打开终端
        </button>
      {/if}
    {/if}
  </div>
</li>

<style>
  .row {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    column-gap: var(--phone-device-gap);
    align-items: start;
    padding: 6px 0;
  }
  .row:not(:first-child)::before { content: ''; position: absolute; inset: 0 0 auto; height: 1px; background: #eef1f6; }
  .access { background: linear-gradient(90deg, var(--primary-soft), #f6f9ff 52%, var(--surface)); }
  .summary {
    display: grid;
    grid-template-columns: 3px 28px minmax(0, 1fr) max-content var(--phone-device-caret-size);
    column-gap: var(--phone-device-gap);
    align-items: center;
    min-width: 0;
    min-height: 46px;
    border-radius: var(--r-sm);
    text-align: start;
    touch-action: manipulation;
  }
  .summary:active { background: var(--primary-soft); }
  .rail { height: 26px; border-radius: 2px; background: #d8dfe9; }
  .access .rail { background: linear-gradient(#4f7dff, var(--primary)); box-shadow: 0 0 0 3px rgba(47, 95, 224, .1); }
  .stale .rail { background: #d98a1a; box-shadow: none; }
  .transferring .rail { background: var(--positive); box-shadow: 0 0 0 3px rgba(15, 157, 120, .16); animation: link-pulse 1.8s var(--ease) infinite; }
  .platform { display: grid; place-items: center; width: 28px; height: 28px; border-radius: 9px; background: var(--surface-2); color: #475467; }
  .access .platform { background: #e6edff; color: var(--primary); }
  .stale .platform { background: #fdf4e7; color: var(--warning); }
  .identity { display: grid; gap: 1px; min-width: 0; }
  .name, .subtitle { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .name { font-size: var(--phone-fs-md); line-height: 20px; font-weight: 600; }
  .access .name { color: #0f1b3d; font-weight: 650; }
  .subtitle { color: #697586; font-size: var(--phone-fs-xs); line-height: 14px; font-variant-numeric: tabular-nums; }
  .stale .subtitle { color: var(--warning-ink); font-weight: 600; }

  .stale .metrics { opacity: .48; }
  .metric { display: grid; justify-items: center; gap: 2px; }
  .track { position: relative; width: 9px; height: 20px; overflow: hidden; border-radius: 2px; background: #eef1f6; }
  .fill { position: absolute; inset: auto 0 0; min-height: 2px; border-radius: 2px; background: var(--phone-device-metric-color); }
  .unavailable .track { background: transparent; box-shadow: inset 0 -1px 0 #cfd7e3; }
  .hot .track { outline: 1px solid #d98a1a; outline-offset: -1px; }
  .value { color: #667085; font: 10px/12px var(--font-data); letter-spacing: -.02em; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .hot .value { color: var(--warning-ink); font-weight: 650; }
  .unavailable .value { color: #98a2b3; }
  .caret { display: grid; place-items: center; color: #98a2b3; transition: transform 160ms var(--ease); }
  .summary[aria-expanded='true'] .caret { transform: rotate(180deg); }

  .actions { display: flex; gap: var(--phone-device-gap); margin-top: 1px; }
  .send, .folder {
    min-height: var(--phone-device-send-size);
    border-radius: var(--r-lg);
    touch-action: manipulation;
    transition: background 120ms var(--ease), color 120ms var(--ease);
  }
  .send { display: grid; place-items: center; width: var(--phone-device-send-size); background: var(--primary-soft); color: var(--primary); }
  .send:active { background: var(--primary); color: #fff; }
  .folder {
    display: var(--phone-device-folder-display, none);
    align-items: center;
    justify-content: center;
    gap: 6px;
    width: var(--phone-device-folder-width);
    background: var(--surface-2);
    color: var(--ink-2);
    font-size: 13px;
    font-weight: 600;
  }
  .folder:active, .terminal:active { background: var(--primary-soft); }

  .details {
    grid-column: 1 / -1;
    min-width: 0;
    margin: 6px 0 2px 43px;
    padding: 10px 12px;
    border-radius: var(--r-md);
    background: var(--surface-2);
  }
  .details:not([hidden]) { display: grid; gap: 9px; animation: details-in 160ms var(--ease); }
  .details-title { font-size: 12.5px; line-height: 17px; font-weight: 650; overflow-wrap: anywhere; }
  .details-lines { display: grid; grid-template-columns: 26px minmax(0, 1fr); gap: 4px 8px; margin: 0; line-height: 15px; }
  .details-lines dt { color: var(--muted); font-size: 10.5px; }
  .details-lines dd { margin: 0; color: var(--ink-2); font-size: var(--phone-fs-xs); font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .terminal {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    min-height: 44px;
    border-radius: var(--r-md);
    background: var(--surface);
    box-shadow: inset 0 0 0 1px var(--line);
    color: var(--ink-2);
    font-size: 13px;
    font-weight: 600;
    touch-action: manipulation;
  }
  .terminal-icon { display: flex; color: var(--primary); }

  @media (max-width: 359px) {
    .summary {
      grid-template-columns: 3px 28px minmax(0, 1fr) var(--phone-device-caret-size);
      grid-template-areas:
        'rail platform identity caret'
        '. . metrics .';
      row-gap: 4px;
    }
    .rail { grid-area: rail; }
    .platform { grid-area: platform; }
    .identity { grid-area: identity; }
    .caret { grid-area: caret; }
    .metrics { grid-area: metrics; justify-self: end; }
    .name { white-space: normal; overflow-wrap: anywhere; }
  }

  @keyframes details-in {
    from { opacity: 0; transform: translateY(-3px); }
    to { opacity: 1; transform: translateY(0); }
  }
  @media (prefers-reduced-motion: reduce) {
    .transferring .rail, .details:not([hidden]) { animation: none; }
    .caret, .send, .folder { transition: none; }
  }
</style>
