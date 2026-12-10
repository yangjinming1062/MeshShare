import { ApiError, isRetryableHttpStatus, responseError } from './api.ts';
import type { NodeInfo, TransferItem, TransferOffer, TransferProgress } from './types';

export const FAILED_UPLOAD_POLL_MS = 15_000;

export type UploadAttempt = {
  attempts: number;
  controller?: AbortController;
  failureToReport?: string;
};

export type BrowserUploadRetry = UploadAttempt & {
  retryCount: number;
  nextPollAt: number;
};

export type MobileCreationRecovery = {
  attempts: number;
  nextPollAt: number;
  confirmAbsentAfter: number;
};

export function beginMobileCreationRecovery(now: number): MobileCreationRecovery {
  return { attempts: 0, nextPollAt: now + 2_500, confirmAbsentAfter: now + 30_000 };
}

export function startMobileCreationProbe(recovery: MobileCreationRecovery, now: number) {
  if (recovery.nextPollAt > now) return;
  recovery.attempts = Math.min(recovery.attempts + 1, 3);
  recovery.nextPollAt = now + Math.min(2_500 * 2 ** recovery.attempts, FAILED_UPLOAD_POLL_MS);
}

/** 接收节点拥有重试代次，页面继续复用它已确认的条目。 */
export function applyBrowserUploadProgress(
  upload: BrowserUploadRetry,
  progress: Pick<TransferProgress, 'retry_count' | 'status'>,
  now: number,
): boolean {
  const generation = progress.retry_count ?? 0;
  if (generation < upload.retryCount) return false;
  if (generation > upload.retryCount) {
    upload.controller?.abort();
    upload.retryCount = generation;
    upload.attempts = 0;
    upload.failureToReport = undefined;
  }
  upload.nextPollAt = progress.status === 'failed' || upload.failureToReport ? now + FAILED_UPLOAD_POLL_MS : 0;
  return progress.status === 'accepted' || progress.status === 'uploading';
}

/** 停止传送文件后，只重试接收端尚未确认的失败通知。 */
export async function reportUploadFailure(upload: UploadAttempt, signal: AbortSignal, report: (message: string) => Promise<unknown>) {
  const message = upload.failureToReport;
  if (!message) return;
  signal.throwIfAborted();
  await report(message);
  signal.throwIfAborted();
  upload.failureToReport = undefined;
}

export function randomId(): string {
  // 非安全上下文（局域网 HTTP）也需要生成传输标识。
  return formatId(crypto.getRandomValues(new Uint32Array(4)), 0);
}

function formatId(words: Uint32Array, offset: number): string {
  let id = '';
  for (let index = offset; index < offset + 4; index += 1) id += words[index].toString(16).padStart(8, '0');
  return id;
}

export function buildOffer(source: Pick<NodeInfo, 'node_id' | 'node_name'>, targetNodeId: string, files: File[]): TransferOffer {
  // Web Crypto 每次最多生成 64 KiB 随机数，按批为目录条目生成 128 位标识。
  const idsPerBatch = 4096;
  const words = new Uint32Array(Math.min(files.length, idsPerBatch) * 4);
  let totalBytes = 0;
  const items = files.map((file, index) => {
    const offset = (index % idsPerBatch) * 4;
    if (!offset) crypto.getRandomValues(words);
    totalBytes += file.size;
    return {
      item_id: formatId(words, offset),
      name: file.name,
      relative_path: file.webkitRelativePath || file.name,
      size: file.size,
      sha256: '',
      media_type: file.type || 'application/octet-stream',
      directory: false,
    };
  });
  return {
    transfer_id: randomId(),
    source_node_id: source.node_id,
    source_name: source.node_name,
    target_node_id: targetNodeId,
    items,
    total_bytes: totalBytes,
    created_at_ms: Date.now(),
  };
}

export async function uploadItems(
  offer: TransferOffer,
  files: File[],
  signal: AbortSignal,
  send: (item: TransferItem, file: File) => Promise<void>,
  completed = new Set<string>(),
) {
  for (const [index, item] of offer.items.entries()) {
    signal.throwIfAborted();
    if (completed.has(item.item_id)) continue;
    const file = files[index];
    if (!file) throw new Error(`找不到待上传文件：${item.relative_path}`);
    await send(item, file);
    completed.add(item.item_id);
  }
}

/** 同一项目的 PUT 幂等。重试时仍绑定原请求的接收节点。 */
export async function uploadFileWithRetry(url: string, file: File, mediaType: string, nodeId: string, signal: AbortSignal): Promise<void> {
  for (let attempt = 0; ; attempt += 1) {
    signal.throwIfAborted();
    try {
      const response = await fetch(url, {
        method: 'PUT', redirect: 'error', headers: { 'Content-Type': mediaType, 'X-MeshShare-Target': nodeId }, body: file, signal,
      });
      if (!response.ok) throw await responseError(response);
      return;
    } catch (error) {
      if (signal.aborted || attempt >= 3 || (error instanceof ApiError && !isRetryableHttpStatus(error.status))) throw error;
      await new Promise((resolve) => setTimeout(resolve, 800 * 2 ** attempt));
    }
  }
}
