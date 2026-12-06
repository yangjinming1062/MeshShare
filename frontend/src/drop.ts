export async function filesFromDataTransfer(data: DataTransfer): Promise<File[]> {
  // 拖放数据只能在事件回调内读取。先取得所有根条目和文件，再异步遍历。
  const roots = Array.from(data.items)
    .filter((item) => item.kind !== 'string')
    .map((item) => item.webkitGetAsEntry?.() ?? item.getAsFile?.());
  const plain = Array.from(data.files);
  if (!roots.some(Boolean)) return plain;

  const files: File[] = [];
  for (const root of roots) {
    if (!root) throw new Error('无法读取部分拖入文件');
    if (root instanceof File) files.push(root);
    else await readDropEntry(root, '', files);
  }
  return files;
}

async function readDropEntry(entry: FileSystemEntry, prefix: string, files: File[]): Promise<void> {
  try {
    if (entry.isFile) {
      const file = await new Promise<File>((resolve, reject) => (entry as FileSystemFileEntry).file(resolve, reject));
      Object.defineProperty(file, 'webkitRelativePath', { value: prefix + file.name, configurable: true });
      files.push(file);
      return;
    }
    if (!entry.isDirectory) throw new Error('不支持的文件类型');
    const reader = (entry as FileSystemDirectoryEntry).createReader();
    while (true) {
      const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
      if (!batch.length) return;
      for (const child of batch) await readDropEntry(child, prefix + entry.name + '/', files);
    }
  } catch (cause) {
    if (cause instanceof DropReadError) throw cause;
    throw new DropReadError(`无法读取拖入文件：${prefix}${entry.name}`, { cause });
  }
}

class DropReadError extends Error {}
