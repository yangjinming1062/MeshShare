<script lang="ts">
  import type { TransferPrepare } from '../types';
  import { prepareProgressRatio, prepareStatusText } from '../format';
  import Icon from './Icon.svelte';
  import TransferProgressBar from './TransferProgressBar.svelte';

  export let prepare: TransferPrepare;
  export let mobile = false;
  export let onCancel: (id: string) => void;
</script>

<article class={mobile ? 'transfer-card' : 'transfer-row'}>
  <span class="transfer-icon" aria-hidden="true"><Icon name="arrow-up" size={14} /></span>
  <div class="transfer-copy">
    <strong title={prepare.target_name}>发送到 {prepare.target_name}</strong>
    <span>{prepare.item_count} 个项目</span>
  </div>
  <TransferProgressBar ratio={prepareProgressRatio(prepare)} label="准备进度" status={prepareStatusText(prepare)} />
  <div class="transfer-actions">
    <button type="button" class="btn btn-ghost btn-sm" on:click={() => onCancel(prepare.prepare_id)}>取消</button>
  </div>
</article>
