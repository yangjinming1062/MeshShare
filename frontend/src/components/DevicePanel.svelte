<script lang="ts">
  import { devicePlatform } from '../devicePlatform';
  import { formatConnectedSince, formatRate } from '../format';
  import { describeHardwarePercentages } from '../hardwareDisplay';
  import { summarizeHardware } from '../hardwareMetrics';
  import { HEADLESS_CAPABILITY, canOpenRemoteSettings, peerManagementAddress } from '../peers';
  import { canOpenTerminal } from '../terminal';
  import type { MobileSession, PeerInfo, SendRecipient } from '../types';
  import HardwareBars, { compactNetworkRates } from './HardwareBars.svelte';
  import Icon from './Icon.svelte';

  export let peers: PeerInfo[];
  export let homeNodeId: string;
  export let mobileSessions: MobileSession[];
  export let activePeerIds: Set<string>;
  export let onMobileAccess: () => void;
  export let onSend: (recipient: SendRecipient, folder?: boolean) => void;
  export let onDetails: (peer: PeerInfo) => void;
  export let onTerminal: ((peer: PeerInfo) => void) | null;
  export let onSettings: ((peer: PeerInfo, trigger: HTMLButtonElement) => void) | null;
  export let onOpenPeer: (peer: PeerInfo) => void;
  export let allowFolderSend: boolean;
  export let onDrop: (recipient: SendRecipient, event: DragEvent) => void;

  let draggingKey = '';

  $: devices = [
    ...peers.map((peer) => ({
      key: 'peer:' + peer.node_id, peer, session: null,
      settings: !!onSettings && canOpenRemoteSettings(peer, homeNodeId),
      terminal: !!onTerminal && canOpenTerminal(peer),
    })),
    ...mobileSessions.map((session) => ({
      key: 'mobile:' + session.session_id, peer: null, session, settings: false, terminal: false,
    })),
  ];
  $: hasTerminalActions = devices.some((device) => device.terminal);
  $: hasSettingsActions = devices.some((device) => device.settings);
  $: if (draggingKey && !devices.some((device) => device.key === draggingKey)) draggingKey = '';

  function isInsideRow({ currentTarget, relatedTarget }: DragEvent): boolean {
    return currentTarget instanceof Node && relatedTarget instanceof Node && currentTarget.contains(relatedTarget);
  }
</script>

<div class="devices-column">
  <section class="surface device-panel">
    <div class="surface-head">
      <div class="surface-title"><h2>在线设备</h2><span class="chip">{devices.length}</span></div>
      <div class="surface-actions">
        <button type="button" class="btn btn-sm" on:click={onMobileAccess}><Icon name="phone" size={14} /> 浏览器访问</button>
      </div>
    </div>
    <div class="surface-body">
      <ul class="device-list" role="list">
        {#each devices as device (device.key)}
          {@const { key, peer, session, settings, terminal } = device}
          {@const recipient = peer ? { peer } : { mobile: session }}
          {@const name = peer ? peer.node_name : session.label}
          {@const isHome = peer?.node_id === homeNodeId}
          {@const openable = peer && (isHome || peer.addresses.length > 0)}
          {@const preferredAddress = settings && peer ? peerManagementAddress(peer) : ''}
          {@const platform = devicePlatform(peer?.platform, !!session)}
          {@const system = peer?.platform === 'linux' && peer.capabilities.includes(HEADLESS_CAPABILITY) ? 'Linux 无界面服务' : platform.label}
          {@const platformText = isHome ? '本机 · ' + system : system}
          {@const address = session ? session.node_name : preferredAddress || (peer?.addresses[0]?.address ?? '在线')}
          {@const identityId = peer ? 'device-meta-' + encodeURIComponent(peer.node_id) : undefined}
          {@const metrics = peer?.metrics}
          {@const stale = !!peer?.metrics_stale}
          {@const dragging = draggingKey === key}
          <li
            class="device-row"
            class:dragging
            class:device-row--stale={stale}
            data-link={peer && activePeerIds.has(peer.node_id) ? 'active' : undefined}
            on:dragenter|preventDefault={() => (draggingKey = key)}
            on:dragover|preventDefault={() => (draggingKey = key)}
            on:dragleave={(event) => { if (draggingKey === key && !isInsideRow(event)) draggingKey = ''; }}
            on:drop|preventDefault={(event) => { draggingKey = ''; onDrop(recipient, event); }}
          >
            <button
              type="button"
              class="device-identity"
              class:device-identity--openable={openable}
              disabled={!openable}
              aria-label={isHome ? '返回本机' : openable ? '管理 ' + name : name}
              aria-describedby={identityId}
              title={isHome ? '返回本机' : openable ? '进入 ' + name : name}
              on:click|stopPropagation={() => peer && onOpenPeer(peer)}
            >
              <span class="device-icon" aria-hidden="true"><Icon name={platform.icon} size={18} /></span>
              <span class="device-id">
                <span class="device-name">
                  <strong title={name}>{name}</strong>
                  {#if stale}<span class="device-metrics-stale" aria-hidden="true">过期</span>{/if}
                </span>
                <span id={identityId} class="device-meta" class:device-meta--preferred={!!preferredAddress} title={address ? platformText + ' · ' + address : platformText}>
                  <span class="device-platform">{platformText}</span>
                  {#if address}<span class="device-address">{preferredAddress ? address : '· ' + address}</span>{/if}
                </span>
              </span>
            </button>
            {#if peer}
              {@const { percentages } = summarizeHardware(metrics)}
              {@const upload = metrics?.network_up_bytes_per_sec}
              {@const download = metrics?.network_down_bytes_per_sec}
              {@const metricsId = 'device-metrics-' + encodeURIComponent(peer.node_id)}
              {@const summary = metrics
                ? [stale ? '指标已过期' : '', ...describeHardwarePercentages(percentages),
                    '上传 ' + formatRate(upload), '下载 ' + formatRate(download)].filter(Boolean).join(' · ')
                : '指标采集中'}
              <button type="button" class="device-metrics" disabled={!metrics} aria-label={'查看 ' + name + ' 的硬件详情'} aria-describedby={metricsId} title={summary} on:click={() => onDetails(peer)}>
                <HardwareBars {percentages} {stale} />
                {@render compactNetworkRates({ upload, download, stale, placeholder: metrics ? '' : '采集中' })}
                <span id={metricsId} hidden>{summary}</span>
              </button>
            {:else}
              <div class="device-metrics device-metrics--mobile">
                <span class="muted">已连接 {formatConnectedSince(session.created_at_ms)}</span>
              </div>
            {/if}
            <div class="device-actions">
              {#if peer && settings}
                {@const label = preferredAddress ? '设置 ' + name + '（' + preferredAddress + '）' : '设置 ' + name}
                <button type="button" class="btn-icon" aria-label={label} title={label} on:click={(event) => onSettings?.(peer, event.currentTarget)}><Icon name="settings" size={16} /></button>
              {:else if hasSettingsActions}
                <span class="device-action-spacer" aria-hidden="true"></span>
              {/if}
              {#if peer && terminal}
                {@const label = '打开 ' + name + ' 的终端'}
                <button type="button" class="btn-icon" aria-label={label} title={label} on:click={() => onTerminal?.(peer)}><Icon name="terminal" size={16} /></button>
              {:else if hasTerminalActions}
                <span class="device-action-spacer" aria-hidden="true"></span>
              {/if}
              <button type="button" id={session ? 'mobile-session-' + session.session_id : undefined} class="btn btn-send btn-sm" title="发送文件" on:click={() => onSend(recipient)}>
                <Icon name="send" size={13} /> 发送文件
              </button>
              {#if session || allowFolderSend}
                <button type="button" class="btn-icon" aria-label={'向 ' + name + ' 发送文件夹'} title="发送文件夹" on:click={() => onSend(recipient, true)}><Icon name="folder" size={16} /></button>
              {/if}
            </div>
            {#if dragging}<div class="drop-hint" aria-hidden="true">松开即可发送</div>{/if}
          </li>
        {:else}
          <li class="empty">同一局域网内运行 MeshShare 的设备会自动出现在这里。</li>
        {/each}
      </ul>
    </div>
  </section>
</div>

<style>
  .btn-send[id]:focus { outline: 2px solid var(--accent, #6b9bff); outline-offset: 1px; }
</style>
