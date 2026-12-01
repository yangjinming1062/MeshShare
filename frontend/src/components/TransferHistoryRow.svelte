<script lang="ts">
  import type { TransferHistoryEntry } from '../types';
  import { formatTime, transferHistoryLocation, transferHistoryPathText, transferHistoryPeerText, transferHistoryStatusText } from '../format';
  import Icon from './Icon.svelte';

  export let entry: TransferHistoryEntry;
  export let mobile = false;
  export let highlighted = false;
  export let remote = false;
  export let onLocation: ((entry: TransferHistoryEntry) => void) | null;
</script>

<article class={mobile ? 'transfer-card' : 'transfer-row transfer-row--history'} class:history-fresh={highlighted} data-transfer-id={entry.transfer_id}>
  <span class="transfer-icon" aria-hidden="true"><Icon name={entry.direction === 'receive' ? 'arrow-down' : 'arrow-up'} size={14} /></span>
  <div class="transfer-copy">
    <strong title={entry.peer_node_id}>{transferHistoryPeerText(entry)}</strong>
    <span title={transferHistoryPathText(entry)}>{transferHistoryPathText(entry)}</span>
  </div>
  <div class="transfer-progress">
    <span>{transferHistoryStatusText(entry)}</span>
    <span class="transfer-history-meta">{entry.completed_items}/{entry.total_items} 个项目 · {formatTime(entry.finished_at_ms)}</span>
  </div>
  {#if onLocation && transferHistoryLocation(entry)}
    <div class="transfer-actions">
      <button type="button" class="btn btn-ghost btn-sm" class:transfer-location={mobile} title={remote ? '在目标机器的文件浏览中查看' : '打开所在目录'} on:click={() => onLocation?.(entry)}>
        <Icon name="folder" size={14} /> {remote ? '查看位置' : '打开所在目录'}
      </button>
    </div>
  {/if}
</article>
