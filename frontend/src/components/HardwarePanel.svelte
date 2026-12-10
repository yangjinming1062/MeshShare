<script lang="ts">
  import { formatMemory, formatPercent, formatRate, isMetricsStale } from '../format';
  import { summarizeHardware } from '../hardwareMetrics';
  import type { HardwareMetrics, NodeMonitorSettings } from '../types';
  import HardwareBars from './HardwareBars.svelte';

  export let remote: boolean;
  export let showMonitorControls: boolean;
  export let metrics: HardwareMetrics | null;
  export let monitor: NodeMonitorSettings | undefined;
  export let settingsDisabled: boolean;
  export let onToggleLock: () => void;
  export let onToggleVisible: () => void;

  $: monitorVisible = monitor?.visible ?? true;
  $: canClickThrough = !!monitor?.capabilities.can_click_through;
  $: stale = isMetricsStale(metrics);
  $: gpus = metrics?.gpus ?? [];
  $: ({ percentages, vramGpu } = summarizeHardware(metrics));
  $: gpuCaption = gpus.length > 1
    ? gpus.length + ' 个 GPU'
    : gpus[0]?.name ?? (metrics ? '未检测到可读指标' : '—');
  $: memoryCaption = metrics?.memory_used_bytes == null && metrics?.memory_total_bytes == null
    ? '—'
    : formatMemory(metrics?.memory_used_bytes) + ' / ' + formatMemory(metrics?.memory_total_bytes);
  $: vramCaption = vramGpu
    ? formatMemory(vramGpu.memory_used_bytes) + ' / ' + formatMemory(vramGpu.memory_total_bytes)
    : gpus.length > 0 && gpus.every((gpu) => gpu.memory_kind === 'unified')
      ? '统一内存'
      : metrics ? '显存不可读' : '—';
</script>

<section class="surface area-hardware" data-stale={stale || undefined}>
  <div class="surface-head">
    <div class="surface-title">
      <h2>{remote ? '目标硬件' : '本机硬件'}</h2>
    </div>
    {#if showMonitorControls}
    <div class="surface-actions">
      <button
        type="button"
        class="btn btn-ghost btn-sm"
        aria-pressed={monitorVisible}
        disabled={settingsDisabled}
        title="显示或隐藏悬浮监控条"
        on:click={onToggleVisible}
      >{monitorVisible ? '隐藏悬浮条' : '显示悬浮条'}</button>
      <button
        type="button"
        class="btn btn-ghost btn-sm monitor-lock-toggle"
        aria-pressed={monitor?.locked ?? false}
        disabled={!canClickThrough || settingsDisabled}
        title={canClickThrough ? '锁定或解锁悬浮监控条' : '当前桌面环境不支持点击穿透，可从托盘隐藏悬浮条'}
        on:click={onToggleLock}
      >{monitor?.locked ? '取消点击穿透' : '开启点击穿透'}</button>
    </div>
    {/if}
  </div>
  <div class="surface-body">
    {#if stale || !metrics}
      <p class="hw-note" class:hw-note--warning={stale}>{stale ? '指标已过期，等待最新快照。' : '指标采集中。'}</p>
    {/if}
    <HardwareBars
      {percentages}
      captions={['系统总使用率', gpuCaption, memoryCaption, vramCaption]}
      layout="panel"
      {stale}
    />
    <div class="hw-network">
      <span>网络</span>
      <span class="hw-network-down"><span aria-hidden="true">↓</span><span class="sr-only">下载</span> {formatRate(metrics?.network_down_bytes_per_sec)}</span>
      <span class="hw-network-up"><span aria-hidden="true">↑</span><span class="sr-only">上传</span> {formatRate(metrics?.network_up_bytes_per_sec)}</span>
    </div>
    {#if gpus.length > 1}
      <div class="hw-gpus">
        {#each gpus.slice(0, 2) as gpu, index (gpu.name + index)}
          <div class="hw-gpu" title={gpu.unavailable_reason}>
            <strong title={gpu.name}>{gpu.name}</strong>
            <span>{formatPercent(gpu.utilization_percent)}</span>
            <span>{formatMemory(gpu.memory_used_bytes)} / {formatMemory(gpu.memory_total_bytes)}</span>
          </div>
        {/each}
        {#if gpus.length > 2}
          <span class="hw-more">还有 {gpus.length - 2} 个 GPU</span>
        {/if}
      </div>
    {/if}
  </div>
</section>

<style>
  .area-hardware {
    --hardware-column-gap: 6px;
    --hardware-item-gap: 3px;
    --hardware-label-height: 14px;
    --hardware-track-width: 14px;
    --hardware-track-height: 40px;
    --hardware-track-radius: 3px;
    --hardware-value-color: var(--ink);
    --hardware-value-font: 650 14px/1.2 var(--font-data);
  }
  .area-hardware :global(.hardware-bars .caption) {
    display: -webkit-box;
    align-self: stretch;
    min-height: 28px;
    overflow: hidden;
    overflow-wrap: anywhere;
    text-wrap: balance;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    color: var(--muted);
    font-size: 10.5px;
    line-height: 14px;
  }
</style>
