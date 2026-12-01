<script lang="ts">
  import type { TransferFailure } from '../types';
  import { formatTime, transferItemsLabel } from '../format';
  import Icon from './Icon.svelte';

  export let failure: TransferFailure;
  export let mobile = false;
  export let highlighted = false;
  export let onRetry: (failure: TransferFailure) => void;
  export let onDismiss: (failure: TransferFailure) => void;
  $: title = failure.progress.offer?.source_name ?? '文件传输';
  $: items = transferItemsLabel(failure.progress);
  $: message = failure.progress.error ?? '传输失败';
</script>

<article class={mobile ? 'transfer-card transfer-card--failure' : 'transfer-row transfer-row--failure'} class:history-fresh={highlighted} data-transfer-id={failure.progress.transfer_id}>
  <span class="transfer-icon transfer-icon--failure" aria-hidden="true"><Icon name="close" size={14} /></span>
  <div class="transfer-copy">
    <strong title={title}>{title}</strong>
    <span title={items}>{items} · {formatTime(failure.failed_at_ms)}</span>
  </div>
  <div class="transfer-progress"><span title={message}>{message}</span></div>
  <div class="transfer-actions">
    {#if failure.retryable}<button type="button" class="btn btn-primary btn-sm" on:click={() => onRetry(failure)}>重试</button>{/if}
    <button type="button" class="btn btn-ghost btn-sm" on:click={() => onDismiss(failure)}>移除</button>
  </div>
</article>
