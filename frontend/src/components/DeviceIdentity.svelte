<script lang="ts">
  import Icon from './Icon.svelte';
  import { devicePlatform } from '../devicePlatform';
  import { HEADLESS_CAPABILITY } from '../peers';
  import type { PeerInfo } from '../types';

  export let name: string;
  export let peer: PeerInfo | null = null;
  export let browserSource: string | undefined = undefined;
  export let isHome = false;
  export let preferredAddress = '';
  export let metricsStale = false;
  export let descriptionId: string | undefined = undefined;

  $: browser = browserSource !== undefined;
  $: platform = devicePlatform(peer?.platform, browser);
  $: headless = peer?.platform === 'linux' && peer.capabilities.includes(HEADLESS_CAPABILITY);
  $: system = headless && !browser ? 'Linux 无界面服务' : platform.label;
  $: platformText = isHome ? '本机 · ' + system : system;
  $: address = browser ? browserSource : preferredAddress || (peer?.addresses[0]?.address ?? '在线');
  $: meta = address ? platformText + ' · ' + address : platformText;
</script>

<span class="device-icon" aria-hidden="true"><Icon name={platform.icon} size={18} /></span>
<span class="device-id">
  <span class="device-name">
    <strong title={name}>{name}</strong>
    {#if metricsStale}<span class="device-metrics-stale" aria-hidden="true">过期</span>{/if}
  </span>
  <span id={descriptionId} class="device-meta" class:device-meta--preferred={!!preferredAddress} title={meta}>
    <span class="device-platform">{platformText}</span>
    {#if address}<span class="device-address">{preferredAddress ? address : '· ' + address}</span>{/if}
  </span>
</span>
