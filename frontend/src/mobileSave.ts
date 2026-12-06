import { Sha256 } from './sha256.ts';
import { responseError } from './api.ts';

const DOWNLOAD_IDLE_MS = 30_000;

export type MobileWritable = {
  write: (data: Uint8Array) => Promise<void>;
  close: () => Promise<void>;
  abort: () => Promise<void>;
};

export type MobileFileHandle = {
  createWritable: (options: { mode: 'exclusive' }) => Promise<MobileWritable>;
  getFile: () => Promise<File>;
  isSameEntry: (other: MobileFileHandle) => Promise<boolean>;
};

export type MobileDirectoryHandle = {
  name: string;
  getDirectoryHandle: (name: string, options?: { create?: boolean }) => Promise<MobileDirectoryHandle>;
  getFileHandle: (name: string, options?: { create?: boolean }) => Promise<MobileFileHandle>;
  removeEntry: (name: string, options?: { recursive?: boolean }) => Promise<void>;
};

export type SavedMobileFile = {
  directory: MobileDirectoryHandle;
  fileName: string;
  handle: MobileFileHandle;
};

async function matchesContents(
  read: () => Promise<ReadableStreamReadResult<Uint8Array>>,
  expectedSize: number,
  expectedSha256: string,
  write?: MobileWritable['write'],
) {
  const hasher = new Sha256();
  let total = 0;
  while (true) {
    const { done, value } = await read();
    if (done) break;
    total += value.byteLength;
    if (total > expectedSize) return false;
    hasher.update(value);
    if (write) await write(value);
  }
  return total === expectedSize && hasher.digestHex() === expectedSha256.toLowerCase();
}

function isMissingFile(error: unknown): boolean {
  return error instanceof DOMException && error.name === 'NotFoundError';
}

async function createNewFile(directory: MobileDirectoryHandle, fileName: string, relativePath: string) {
  try {
    await directory.getFileHandle(fileName);
  } catch (error) {
    if (isMissingFile(error)) return directory.getFileHandle(fileName, { create: true });
    throw error;
  }
  throw new Error(`目标文件已存在：${relativePath}`);
}

/** 校验并提交到本地文件后再由调用方通知节点；通知失败时文件仍可用。 */
export async function saveMobileResponse(
  root: MobileDirectoryHandle,
  relativePath: string,
  response: Response,
  expectedSize: number,
  expectedSha256: string,
  signal?: AbortSignal,
  readChunk = (reader: ReadableStreamDefaultReader<Uint8Array>) => reader.read(),
): Promise<SavedMobileFile> {
  if (!response.body) throw new Error('浏览器不支持流式下载');
  const reader = response.body.getReader();
  try {
    const parts = relativePath.split('/');
    if (relativePath.includes('\\') || parts.some((part) => !part || part === '.' || part === '..')) throw new Error('传输路径无效');
    const fileName = parts[parts.length - 1];
    let directory = root;
    for (const part of parts.slice(0, -1)) directory = await directory.getDirectoryHandle(part, { create: true });
    // 同源标签页可通过不同根目录选中同一文件。按末级名称协调占位和提交，传输期间仅持有文件写入器。
    const lock = `meshshare-save/${fileName.normalize('NFC').toLowerCase()}`;
    const { handle, writer, isOriginalEmptyFile, removeOriginal } = await navigator.locks.request(lock, { signal }, async () => {
      signal?.throwIfAborted();
      const handle = await createNewFile(directory, fileName, relativePath);
      const empty = await handle.getFile();
      if (empty.size) throw new Error(`目标文件已存在：${relativePath}`);
      const isOriginalEmptyFile = async () => {
        const current = await directory.getFileHandle(fileName);
        if (!(await handle.isSameEntry(current))) return false;
        const file = await current.getFile();
        return file.size === 0 && file.lastModified === empty.lastModified;
      };
      const removeOriginal = async () => {
        try {
          if (await isOriginalEmptyFile()) await directory.removeEntry(fileName);
        } catch { /* 文件或目录已不可访问，保留原始保存错误。 */ }
      };
      try {
        signal?.throwIfAborted();
        const writer = await handle.createWritable({ mode: 'exclusive' });
        return { handle, writer, isOriginalEmptyFile, removeOriginal };
      } catch (error) {
        await removeOriginal();
        throw error;
      }
    });
    try {
      if (!(await matchesContents(() => readChunk(reader), expectedSize, expectedSha256, (chunk) => writer.write(chunk)))) {
        throw new Error('文件校验失败');
      }
      await navigator.locks.request(lock, { signal }, async () => {
        if (!(await isOriginalEmptyFile())) throw new Error(`目标文件已变化：${relativePath}`);
        signal?.throwIfAborted();
        await writer.close();
      });
    } catch (error) {
      await writer.abort().catch(() => undefined);
      await navigator.locks.request(lock, {}, removeOriginal).catch(() => undefined);
      throw error;
    }
    return { directory, fileName, handle };
  } catch (error) {
    void reader.cancel().catch(() => undefined);
    throw error;
  } finally {
    reader.releaseLock();
  }
}

/** 补发确认前，按原目录项及实际文件内容重新校验。 */
export async function isSavedMobileFileCurrent(
  saved: SavedMobileFile,
  expectedSize: number,
  expectedSha256: string,
  signal: AbortSignal,
): Promise<boolean> {
  try {
    signal.throwIfAborted();
    const current = await saved.directory.getFileHandle(saved.fileName);
    if (!(await saved.handle.isSameEntry(current))) return false;
    const file = await current.getFile();
    if (file.size !== expectedSize) return false;
    const reader = file.stream().getReader();
    try {
      return await matchesContents(() => {
        signal.throwIfAborted();
        return reader.read();
      }, expectedSize, expectedSha256);
    } finally {
      void reader.cancel().catch(() => undefined);
      reader.releaseLock();
    }
  } catch (error) {
    signal.throwIfAborted();
    if (error instanceof DOMException && ['NotFoundError', 'NotAllowedError', 'NotReadableError'].includes(error.name)) return false;
    throw error;
  }
}

/** 只限制响应头与两次读取之间的停流时间，目录和写入操作可以等待系统。 */
export async function fetchAndSaveMobileFile(
  url: string,
  directory: MobileDirectoryHandle,
  relativePath: string,
  expectedSize: number,
  expectedSha256: string,
  signal: AbortSignal,
  idleMs = DOWNLOAD_IDLE_MS,
): Promise<SavedMobileFile> {
  const download = new AbortController();
  const cancel = () => download.abort(signal.reason);
  async function readWithDeadline<T>(read: () => Promise<T>): Promise<T> {
    download.signal.throwIfAborted();
    const timer = setTimeout(() => download.abort(new Error('下载长时间没有进展')), idleMs);
    try {
      const result = await read();
      download.signal.throwIfAborted();
      return result;
    } catch (error) {
      download.signal.throwIfAborted();
      throw error;
    } finally {
      clearTimeout(timer);
    }
  }

  signal.throwIfAborted();
  signal.addEventListener('abort', cancel, { once: true });
  try {
    const response = await readWithDeadline(() => fetch(url, { signal: download.signal, redirect: 'error' }));
    if (!response.ok) throw await readWithDeadline(() => responseError(response));
    return await saveMobileResponse(directory, relativePath, response, expectedSize, expectedSha256,
      download.signal, (reader) => readWithDeadline(() => reader.read()));
  } finally {
    signal.removeEventListener('abort', cancel);
  }
}
