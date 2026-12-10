import assert from 'node:assert/strict';
import test from 'node:test';
import { NODE_PROTOCOL_VERSION, withPeerAddress } from '../src/api.ts';
import { applyBrowserUploadProgress, beginMobileCreationRecovery, buildOffer, FAILED_UPLOAD_POLL_MS, reportUploadFailure, startMobileCreationProbe, uploadFileWithRetry, uploadItems } from '../src/upload.ts';
import type { NodeInfo } from '../src/types.ts';
import { serveHttp } from './http.ts';

test('unconfirmed mobile creation backs off even when every confirmation read is lost', () => {
  const state = beginMobileCreationRecovery(0);
  assert.equal(state.nextPollAt, 2_500);
  startMobileCreationProbe(state, 1_000);
  assert.equal(state.nextPollAt, 2_500);
  for (const [start, next] of [[2_500, 7_500], [7_500, 17_500], [17_500, 32_500], [32_500, 47_500]]) {
    startMobileCreationProbe(state, start);
    assert.equal(state.nextPollAt, next);
    assert.equal(state.confirmAbsentAfter, 30_000);
  }
});

test('large folder manifests preserve every path across the Web Crypto batch boundary', () => {
  const files = Array.from({ length: 4097 }, (_, index) => {
    const file = new File(['ok'], `${index}.txt`, { type: 'text/plain' });
    return Object.defineProperty(file, 'webkitRelativePath', { value: `folder/${file.name}` });
  });
  const offer = buildOffer({ node_id: 'owner', node_name: 'test' } as NodeInfo, 'peer', files);
  assert.equal(offer.items.length, files.length);
  assert.equal(offer.total_bytes, files.length * 2);
  assert.deepEqual(offer.items.map(({ relative_path }) => relative_path), files.map(({ webkitRelativePath }) => webkitRelativePath));
  const ids = [offer.transfer_id, ...offer.items.map(({ item_id }) => item_id)];
  assert.ok(ids.every(id => /^[0-9a-f]{32}$/.test(id)));
  assert.equal(new Set(ids).size, ids.length);
});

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

test('a folder batch probes each route once and resumes unconfirmed items after a route change', async t => {
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const files = ['first', 'second', 'third'].map(name => new File([name], `${name}.txt`));
  const offer = buildOffer({ node_id: 'owner', node_name: 'test' } as NodeInfo, 'peer', files);
  const [first, second, third] = offer.items.map(({ item_id }) => item_id);
  const calls: string[] = [];
  const base = await serveHttp(t, async (request, response) => {
    const path = request.url ?? '';
    calls.push(path);
    if (path.endsWith('/info')) {
      response.end(JSON.stringify({ node_id: 'peer', protocol_version: NODE_PROTOCOL_VERSION }));
      return;
    }
    assert.equal(request.headers['x-meshshare-target'], 'peer');
    for await (const _ of request) { /* consume the file */ }
    response.writeHead(204).end();
  });
  // Fetch 自身可能在新连接上重发 HTTP 421，直接注入交给应用的响应来核对应用层顺序。
  const fetchOverHttp = globalThis.fetch;
  t.mock.method(globalThis, 'fetch', (url: string, options: RequestInit) => {
    if (url === `${base}/first/items/${second}`) {
      calls.push(`/first/items/${second}`);
      now = 20_000;
      return Promise.resolve(Response.json({ error: 'route changed' }, { status: 421 }));
    }
    return fetchOverHttp(url, options);
  });
  const completed = new Set<string>();
  const { signal } = new AbortController();
  await withPeerAddress('peer', [base + '/first', base + '/second'], (route) =>
    uploadItems(offer, files, signal, (item, file) =>
      uploadFileWithRetry(route + '/items/' + item.item_id, file, item.media_type, 'peer', signal), completed));
  assert.deepEqual(calls, [
    '/first/api/v1/info', `/first/items/${first}`, `/first/items/${second}`,
    '/second/api/v1/info', `/second/items/${second}`, `/second/items/${third}`,
  ]);
  assert.deepEqual([...completed], [first, second, third]);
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

test('an unconfirmed failure is reported again after a disrupted connection', async t => {
  const controller = new AbortController();
  const upload = { retryCount: 1, attempts: 6, nextPollAt: 0, controller, failureToReport: 'upload interrupted' };
  const requests: string[] = [];
  const base = await serveHttp(t, async (request, response) => {
    const chunks: Buffer[] = [];
    for await (const chunk of request) chunks.push(chunk);
    requests.push(Buffer.concat(chunks).toString());
    if (requests.length === 1) response.destroy();
    else response.writeHead(204).end();
  });
  const report = (message: string) => fetch(base, { method: 'POST', body: message });
  await assert.rejects(reportUploadFailure(upload, controller.signal, report));
  assert.equal(upload.failureToReport, 'upload interrupted');
  assert.equal(applyBrowserUploadProgress(upload, { status: 'uploading', retry_count: 1 }, 100), true);
  assert.equal(upload.nextPollAt, 100 + FAILED_UPLOAD_POLL_MS);
  await reportUploadFailure(upload, controller.signal, report);
  assert.deepEqual(requests, ['upload interrupted', 'upload interrupted']);
  assert.equal(upload.failureToReport, undefined);
});

test('a late failure acknowledgement from an older upload cannot clear the new generation', async () => {
  const controller = new AbortController();
  const upload = { retryCount: 1, attempts: 6, nextPollAt: 0, controller, failureToReport: 'first attempt' };
  const response = Promise.withResolvers<void>();
  const reporting = assert.rejects(reportUploadFailure(upload, controller.signal, () => response.promise), { name: 'AbortError' });
  applyBrowserUploadProgress(upload, { status: 'accepted', retry_count: 2 }, 100);
  upload.failureToReport = 'second attempt';
  response.resolve();
  await reporting;
  assert.equal(upload.failureToReport, 'second attempt');
});
