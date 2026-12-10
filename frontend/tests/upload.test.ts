import assert from 'node:assert/strict';
import test from 'node:test';
import { applyBrowserUploadProgress, buildOffer, FAILED_UPLOAD_POLL_MS, uploadFileWithRetry, uploadItems } from '../src/upload.ts';
import type { NodeInfo } from '../src/types.ts';
import { serveHttp } from './http.ts';

test('resume skips confirmed items and abort prevents another upload', async () => {
  const files = [new File(['a'], 'a'), new File(['b'], 'b')];
  const offer = buildOffer({ node_id: 'owner', node_name: 'test' } as NodeInfo, 'peer', files);
  const controller = new AbortController();
  const completed = new Set<string>();
  const calls: string[] = [];
  await assert.rejects(uploadItems(offer, files, controller.signal, async item => {
    calls.push(item.name);
    if (item.name === 'b') throw new Error('offline');
  }, completed), /offline/);
  await uploadItems(offer, files, controller.signal, async item => { calls.push(item.name); }, completed);
  assert.deepEqual(calls, ['a', 'b', 'b']);
  controller.abort();
  await assert.rejects(uploadItems(offer, files, controller.signal, async () => assert.fail(), completed), { name: 'AbortError' });
});

test('binary uploads carry the intended HTTP hop and propagate a rejection', async t => {
  const requests: { target: string | string[] | undefined; bytes: Buffer }[] = [];
  const base = await serveHttp(t, async (request, response) => {
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(chunk);
    requests.push({ target: request.headers['x-meshshare-target'], bytes: Buffer.concat(chunks) });
    response.writeHead(403).end('{"error":"upload refused"}');
  });
  const bytes = Buffer.from([0, 255]);
  const file = new File([bytes], 'item.bin');
  const upload = uploadFileWithRetry(`${base}/item`, file, 'application/octet-stream', 'peer', new AbortController().signal);
  await assert.rejects(upload, { status: 403, message: 'upload refused' });
  assert.deepEqual(requests, [{ target: 'peer', bytes }]);
});

test('a higher receiver retry generation renews the page sender budget and keeps confirmed files', () => {
  const controller = new AbortController();
  const upload = { retryCount: 1, attempts: 6, nextPollAt: 0, controller, completedItemIds: new Set(['saved']) };
  assert.equal(applyBrowserUploadProgress(upload, { status: 'failed', retry_count: 1 }, 100), false);
  assert.equal(upload.nextPollAt, 100 + FAILED_UPLOAD_POLL_MS);
  assert.equal(upload.attempts, 6);
  assert.equal(applyBrowserUploadProgress(upload, { status: 'accepted', retry_count: 3 }, upload.nextPollAt), true);
  assert.equal(controller.signal.aborted, true);
  assert.equal(upload.retryCount, 3);
  assert.equal(upload.attempts, 0);
  assert.equal(upload.nextPollAt, 0);
  assert.deepEqual([...upload.completedItemIds], ['saved']);
  assert.equal(applyBrowserUploadProgress(upload, { status: 'failed', retry_count: 1 }, 200), false);
  assert.equal(upload.nextPollAt, 0);
});
