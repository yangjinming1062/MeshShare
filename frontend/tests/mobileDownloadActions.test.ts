import assert from 'node:assert/strict';
import test from 'node:test';
import { createServer } from 'vite';
import { transferItemKey } from '../src/format.ts';
import type { PhoneTransfer, TransferItem } from '../src/types';

test('ready browser transfers offer per-file retries until a receive directory is selected', async () => {
  const server = await createServer({ server: { middlewareMode: true, hmr: false, watch: null }, appType: 'custom' });
  try {
    const { render } = await server.ssrLoadModule('svelte/server');
    const { default: mobile } = await server.ssrLoadModule('/src/components/MobileApp.svelte');
    const items: TransferItem[] = ['saved', 'blocked'].map(name => ({
      item_id: name, name, relative_path: name, size: 1, sha256: '', media_type: 'text/plain', directory: false,
    }));
    const progress = {
      transfer_id: 'two-files', status: 'ready' as const, awaiting_offer_reply: false,
      completed_bytes: 2, total_bytes: 2, completed_items: 2, total_items: 2,
      offer: { transfer_id: 'two-files', source_node_id: 'host', source_name: 'Host', target_node_id: 'host', total_bytes: 2, items, created_at_ms: 1 },
    };
    const transfer: PhoneTransfer = {
      ...progress, direction: 'receive',
      web: { progress, session_id: 'phone', downloaded_item_ids: ['saved'], retryable_download_item_ids: [] },
    };
    const props = {
      mode: 'web', node: null, statusKind: 'ok', peers: [], prepares: [], failures: [], transferHistory: [],
      clipboard: null, historyCount: 0, metrics: null, actionBusyId: '', downloadingIds: [],
      transfers: [transfer], startedDownloadKeys: [transferItemKey('two-files', 'blocked')],
    };
    for (const canChooseDirectory of [false, true]) {
      const { body } = render(mobile, { props: { ...props, canChooseDirectory } });
      assert.match(body, /重新下载 blocked/);
      assert.doesNotMatch(body, /下载 saved|保存到已选目录/);
    }
    for (const receiveDirectoryName of ['Downloads', '']) {
      const { body } = render(mobile, { props: { ...props, canChooseDirectory: true, receiveDirectoryName } });
      assert.match(body, /保存到已选目录/);
      assert.doesNotMatch(body, /重新下载 blocked/);
    }
    const deliveredProgress = { ...progress, status: 'delivered' as const };
    const delivered = { ...transfer, ...deliveredProgress, web: {
      progress: deliveredProgress, session_id: 'phone', downloaded_item_ids: ['saved'], retryable_download_item_ids: ['blocked'],
    } };
    const deliveredProps = {
      ...props,
      transfers: [
        { ...transfer, transfer_id: 'active', status: 'uploading' },
        delivered,
      ],
    };
    const { body: served } = render(mobile, { props: deliveredProps });
    assert.match(served, /已提供下载/);
    assert.match(served, /重新下载 blocked/);
    const { body: saving } = render(mobile, { props: { ...deliveredProps, receiveDirectoryName: 'Downloads', downloadingIds: ['two-files'] } });
    assert.match(saving, /停止保存/);
  } finally {
    await server.close();
  }
});
