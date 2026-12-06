import type { TransferFailure, TransferHistoryEntry, TransferProgress } from './types';

/** 首次加载建立基线，之后按传输 ID 和重试代次识别新终态。 */
export function newestFinishedTransfer(
  previous: readonly TransferHistoryEntry[] | null,
  entries: readonly TransferHistoryEntry[],
): TransferHistoryEntry | undefined {
  if (!previous) return undefined;
  return entries.find((entry) => !previous.some((seen) => seen.transfer_id === entry.transfer_id
    && (seen.retry_count ?? 0) >= (entry.retry_count ?? 0)));
}

function transferStatusRank(progress: TransferProgress): number {
  if (progress.status === 'waiting') return progress.awaiting_offer_reply ? 0 : 1;
  if (progress.status === 'accepted') return 2;
  if (progress.status === 'uploading') return 3;
  if (progress.status === 'ready') return 4;
  if (progress.status === 'failed') return 5;
  if (progress.status === 'delivered') return 7;
  if (progress.status === 'completed') return 8;
  return 6;
}

/** HTTP 响应和 WebSocket 事件可能乱序到达，接收端已回复的任务不能退回建立传输。 */
export function mergeTransferProgress(current: TransferProgress | undefined, next: TransferProgress): TransferProgress {
  if (!current) return next;
  const currentRetry = current.retry_count ?? 0;
  const nextRetry = next.retry_count ?? 0;
  const sameAttempt = currentRetry === nextRetry;
  const order = currentRetry - nextRetry
    || transferStatusRank(current) - transferStatusRank(next)
    || current.completed_items - next.completed_items
    || current.completed_bytes - next.completed_bytes;
  const preferred = order > 0 ? current : next;
  const other = order > 0 ? next : current;
  const resolvedFailure = sameAttempt && other.status === 'failed' && transferStatusRank(preferred) > transferStatusRank(other);
  return {
    ...preferred,
    direction: preferred.direction ?? other.direction,
    offer: preferred.offer ?? other.offer,
    completed_bytes: sameAttempt && !resolvedFailure ? Math.max(current.completed_bytes, next.completed_bytes) : preferred.completed_bytes,
    completed_items: sameAttempt && !resolvedFailure ? Math.max(current.completed_items, next.completed_items) : preferred.completed_items,
  };
}

export function clearResolvedFailure(
  failures: TransferFailure[],
  progress: Pick<TransferProgress, 'transfer_id' | 'status' | 'retry_count'>,
): TransferFailure[] {
  if (progress.status === 'failed') return failures;
  const index = failures.findIndex(({ progress: failed }) => failed.transfer_id === progress.transfer_id
    && (failed.retry_count ?? 0) <= (progress.retry_count ?? 0));
  return index < 0 ? failures : failures.filter((_, position) => position !== index);
}

/** 保留轮询期间收到的进度，也保留仍由当前页面推进的活动任务。 */
export function reconcileTransfers(previous: TransferProgress[], incoming: TransferProgress[], keep: (item: TransferProgress) => boolean): TransferProgress[] {
  const remaining = new Map(previous.map((item) => [item.transfer_id, item]));
  const refreshed = incoming.map((item) => {
    const current = remaining.get(item.transfer_id);
    remaining.delete(item.transfer_id);
    return mergeTransferProgress(current, item);
  });
  return [...refreshed, ...Array.from(remaining.values()).filter(keep)];
}
