<script lang="ts">
  import TransferProgressBar from './TransferProgressBar.svelte';
  import TransferFailureRow from './TransferFailureRow.svelte';
  import TransferPrepareRow from './TransferPrepareRow.svelte';
  import TransferHistoryRow from './TransferHistoryRow.svelte';
  import Icon from './Icon.svelte';
  import { isActiveTransferStatus, transferRatio, transferItemsLabel, transferStatusText } from '../format';
  import type { TransferFailure, TransferHistoryEntry, TransferPrepare, TransferProgress } from '../types';

  export let transfers: TransferProgress[] = [];
  export let prepares: TransferPrepare[] = [];
  export let failures: TransferFailure[] = [];
  export let transferHistory: TransferHistoryEntry[] = [];
  export let transferHistoryBusy = false;
  export let onClearTransferHistory: () => void = () => {};
  export let onOpenLocation: (entry: TransferHistoryEntry) => void = () => {};
  export let onViewLocation: (entry: TransferHistoryEntry) => void = () => {};
  export let onAccept: (transfer: TransferProgress) => void = () => {};
  export let onReject: (transfer: TransferProgress) => void = () => {};
  export let onRetry: (failure: TransferFailure) => void = () => {};
  export let onDismissFailure: (failure: TransferFailure) => void = () => {};
  export let onCancelPrepare: (prepareId: string) => void = () => {};
  export let remoteMode = false;

  $: activeTransfers = transfers.filter((transfer) => isActiveTransferStatus(transfer.status));
  $: historyEntries = transferHistory.filter((entry) => !failures.some((failure) => failure.progress.transfer_id === entry.transfer_id));
  $: waiting = activeTransfers.some((transfer) => transfer.direction === 'receive' && transfer.status === 'waiting');
  $: hasContent = prepares.length > 0 || activeTransfers.length > 0 || failures.length > 0 || historyEntries.length > 0;


</script>

<section class="surface area-transfers">
  <div class="surface-head">
    <div class="surface-title">
      <h2>传输任务</h2>
      <span class="chip">{activeTransfers.length + prepares.length}</span>
      {#if waiting}
        <span class="status-dot status-dot--warning" aria-hidden="true"></span>
      {/if}
    </div>
    <div class="surface-actions">
      <span class="hint">{remoteMode ? '发送由目标机器读取文件后直传' : '文件只在两台设备之间直传'}</span>
    </div>
  </div>
  {#if hasContent}
  <div class="surface-body">
    <div class="transfer-list">
      {#each prepares as prepare (prepare.prepare_id)}
        <TransferPrepareRow {prepare} onCancel={onCancelPrepare} />
      {/each}
      {#each activeTransfers as transfer (transfer.transfer_id)}
        <article class="transfer-row" class:waiting={transfer.direction === 'receive' && transfer.status === 'waiting'}>
          <span class="transfer-icon" aria-hidden="true">
            <Icon name={transfer.direction === 'receive' ? 'arrow-down' : 'arrow-up'} size={14} />
          </span>
          <div class="transfer-copy">
            <strong title={transfer.offer?.source_name ?? '文件传输'}>{transfer.offer?.source_name ?? '文件传输'}</strong>
            <span title={transferItemsLabel(transfer)}>{transferItemsLabel(transfer)}</span>
          </div>
          <TransferProgressBar ratio={transferRatio(transfer)} label="传输进度" status={transferStatusText(transfer, 'desktop')} />
          {#if transfer.direction === 'receive' && transfer.status === 'waiting'}
            <div class="transfer-actions">
              <button type="button" class="btn btn-primary btn-sm" on:click={() => onAccept(transfer)}>接收</button>
              <button type="button" class="btn btn-ghost btn-sm" on:click={() => onReject(transfer)}>拒绝</button>
            </div>
          {/if}
        </article>
      {/each}
      {#if !prepares.length && !activeTransfers.length}
        <div class="empty">没有进行中的传输。</div>
      {/if}
    </div>
    {#if failures.length}
      <div class="transfer-failures">
        <div class="transfer-subhead"><strong>失败任务</strong><span class="chip chip--danger">{failures.length}</span></div>
        <div class="transfer-list transfer-list--failures">
          {#each failures as failure (failure.progress.transfer_id)}
            <TransferFailureRow {failure} onRetry={onRetry} onDismiss={onDismissFailure} />
          {/each}
        </div>
      </div>
    {/if}
    {#if historyEntries.length}
    <div class="transfer-history">
      <div class="transfer-subhead">
        <strong>传输历史</strong>
        <span class="chip">{historyEntries.length}</span>
        <button type="button" class="btn btn-ghost btn-sm" disabled={transferHistoryBusy} on:click={onClearTransferHistory}>清空</button>
      </div>
      <div class="transfer-list transfer-list--history">
          {#each historyEntries as entry (entry.transfer_id)}
            <TransferHistoryRow {entry} remote={remoteMode} onLocation={remoteMode ? onViewLocation : onOpenLocation} />
          {/each}
        </div>
      </div>
    {/if}
  </div>
  {/if}
</section>
