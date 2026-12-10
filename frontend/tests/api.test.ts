import assert from 'node:assert/strict';
import test from 'node:test';
import { setImmediate as nextTurn } from 'node:timers/promises';
import { MobileTransferCreationUnconfirmed, NODE_PROTOCOL_VERSION, browseManagedPath, clipboardPreviewPath, createMobileTransfer, getClipboard, getClipboardHistory, getClipboardHistoryDetail, isNewerClipboardSnapshot, getManagedRoots, getSettings, outgoingPathsApi, patchSettings, request, requestUpdateCheck, restartService, setApiTarget, withPeerAddress, type ManagedRequestTarget } from '../src/api.ts';
import { buildOffer } from '../src/upload.ts';
import { serveHttp } from './http.ts';

test('a lost mobile transfer acknowledgement recovers the original task without another POST', async t => {
  const paths: string[] = [];
  const item = { item_id: 'item-1', name: 'notes.txt', relative_path: 'notes.txt', size: 2, sha256: '', media_type: 'text/plain', directory: false };
  const offer = { transfer_id: 'task-1', source_node_id: 'desktop', source_name: 'Desktop', target_node_id: 'desktop', items: [item], total_bytes: 2, created_at_ms: 1 };
  const existing = { session_id: 'phone', progress: { transfer_id: offer.transfer_id, status: 'waiting' } };
  let received = false;
  const base = await serveHttp(t, async (request, response) => {
    paths.push(request.method + ' ' + request.url);
    if (request.method === 'POST') {
      const chunks: Buffer[] = [];
      for await (const chunk of request) chunks.push(chunk);
      assert.deepEqual(JSON.parse(Buffer.concat(chunks).toString()), { session_id: 'phone', offer });
      received = true;
      response.destroy();
      return;
    }
    response.end(JSON.stringify(received ? [{ ...existing, progress: { transfer_id: 'other' } }, existing] : []));
  });
  assert.deepEqual(await createMobileTransfer('phone', offer, base), existing);
  assert.deepEqual(paths, ['POST /api/v1/mobile/transfers', 'GET /api/v1/mobile/transfers?session_id=phone']);
});

test('a failed mobile create and confirmation read leave the same offer eligible for background reconciliation', async t => {
  const calls: string[] = [];
  const offer = buildOffer({ node_id: 'desktop', node_name: 'Desktop' }, 'desktop', [new File(['ok'], 'notes.txt')]);
  const base = await serveHttp(t, async (request, response) => {
    calls.push(request.method + ' ' + request.url);
    for await (const _ of request) { /* consume the request */ }
    response.destroy();
  });
  await assert.rejects(createMobileTransfer('phone', offer, base), MobileTransferCreationUnconfirmed);
  assert.deepEqual(calls, ['POST /api/v1/mobile/transfers', 'GET /api/v1/mobile/transfers?session_id=phone']);
});

test('clipboard keeps reading while bytes arrive, including UTF-8 split across chunks', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const headers = Promise.withResolvers<Response>();
  let stream: ReadableStreamDefaultController<Uint8Array>;
  let signal: AbortSignal;
  const body = new ReadableStream<Uint8Array>({ start(controller) { stream = controller; } });
  t.mock.method(globalThis, 'fetch', (_url: string, options: RequestInit) => {
    signal = options.signal!;
    signal.addEventListener('abort', () => stream.error(signal.reason));
    return headers.promise;
  });
  const result = getClipboard('http://clipboard.local');
  t.mock.timers.tick(5000);
  headers.resolve(new Response(body));
  await nextTurn();
  const json = new TextEncoder().encode('{"text":"传输"}');
  for (const chunk of [json.slice(0, 10), json.slice(10)]) {
    t.mock.timers.tick(5000);
    assert.equal(signal!.aborted, false);
    stream!.enqueue(chunk);
    await nextTurn();
  }
  stream!.close();
  assert.deepEqual(await result, { text: '传输' });
  t.mock.timers.tick(6000);
  assert.equal(signal!.aborted, false);
});

test('clipboard timeouts stop a stalled connection or body and preserve the abort error', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(globalThis, 'fetch', (url: string, { signal }: { signal: AbortSignal }) => {
    if (url.startsWith('http://no-headers.local/')) {
      return new Promise<Response>((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)));
    }
    return new Response(new ReadableStream({
      start(stream) {
        stream.enqueue(new TextEncoder().encode('{"text":'));
        signal.addEventListener('abort', () => stream.error(signal.reason));
      },
    }));
  });
  for (const target of ['http://no-headers.local', 'http://stalled-body.local']) {
    const check = assert.rejects(getClipboard(target), { name: 'AbortError' });
    await nextTurn();
    t.mock.timers.tick(6001);
    await check;
  }
});

test('a stalled history read cannot cancel a concurrent clipboard stream', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const parent = new AbortController();
  const signals: AbortSignal[] = [];
  let clipboardBody!: ReadableStreamDefaultController<Uint8Array>;
  t.mock.method(globalThis, 'fetch', async (url: string, { signal }: { signal: AbortSignal }) => {
    signals.push(signal);
    if (url.endsWith('/history')) {
      return new Promise<Response>((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)));
    }
    return new Response(new ReadableStream({ start(controller) { clipboardBody = controller; } }));
  });
  const target = 'http://clipboard.local';
  const snapshot = getClipboard(target, parent.signal);
  const history = assert.rejects(getClipboardHistory(target, parent.signal, ''), { name: 'AbortError' });
  await nextTurn();
  t.mock.timers.tick(5000);
  const encoder = new TextEncoder();
  clipboardBody.enqueue(encoder.encode('{"text":'));
  await nextTurn();
  t.mock.timers.tick(1100);
  await history;
  assert.equal(parent.signal.aborted, false);
  assert.equal(signals[0].aborted, false);
  clipboardBody.enqueue(encoder.encode('"共享"}'));
  clipboardBody.close();
  assert.deepEqual(await snapshot, { text: '共享' });
});

test('superseding a clipboard selection cancels its stalled detail stream', async t => {
  const oldSelection = new AbortController();
  t.mock.method(globalThis, 'fetch', async (url: string, { signal }: { signal: AbortSignal }) => {
    if (url.endsWith('/new')) return Response.json({ item: { event_id: 'new' } });
    return new Response(new ReadableStream({
      start(controller) { signal.addEventListener('abort', () => controller.error(signal.reason)); },
    }));
  });
  const target = 'http://clipboard.local';
  const discarded = assert.rejects(getClipboardHistoryDetail('old', oldSelection.signal, target), { name: 'AbortError' });
  await nextTurn();
  oldSelection.abort();
  const selected = await getClipboardHistoryDetail('new', new AbortController().signal, target);
  await discarded;
  assert.equal(selected.item.event_id, 'new');
});

test('clipboard responses distinguish unchanged snapshots, new versions, and malformed JSON', async t => {
  const calls: string[] = [];
  const snapshot = {
    event_id: 'image & text',
    clock: { physical_ms: 12, logical: 3, node_id: 'peer/a' },
    text: '共享',
  };
  const base = await serveHttp(t, ({ url = '' }, response) => {
    calls.push(url);
    const known = new URLSearchParams(url.split('?')[1]).get('known_event_id');
    if (known === snapshot.event_id) response.writeHead(204).end();
    else response.end(known ? JSON.stringify(snapshot) : '{"text":');
  });
  assert.equal(await getClipboard(base, undefined, snapshot), undefined);
  assert.deepEqual(await getClipboard(base, undefined, { ...snapshot, event_id: 'older' }), snapshot);
  await assert.rejects(getClipboard(base), error =>
    error instanceof Error && error.message.includes('/api/v1/clipboard') && error.cause instanceof SyntaxError);
  assert.equal(calls[0], '/api/v1/clipboard?known_event_id=image%20%26%20text&known_clock=12%3A3%3Apeer%2Fa');
  assert.equal(clipboardPreviewPath(snapshot), '/api/v1/clipboard/preview/image%20%26%20text?clock=12%3A3%3Apeer%2Fa');
});

test('clipboard responses use the node clock ordering when they reach the interface out of order', () => {
  const snapshot = (physical_ms: number, logical: number, node_id: string) =>
    ({ event_id: 'event', clock: { physical_ms, logical, node_id } });
  const current = snapshot(100, 5, 'peer');
  assert.equal(isNewerClipboardSnapshot(current, null), true);
  assert.equal(isNewerClipboardSnapshot(current, current), false);
  assert.equal(isNewerClipboardSnapshot(snapshot(101, 0, 'a'), current), true);
  assert.equal(isNewerClipboardSnapshot(snapshot(99, 8, 'z'), current), false);
  assert.equal(isNewerClipboardSnapshot(snapshot(100, 6, 'a'), current), true);
  assert.equal(isNewerClipboardSnapshot(snapshot(100, 4, 'z'), current), false);
  assert.equal(isNewerClipboardSnapshot(snapshot(100, 5, '😺'), snapshot(100, 5, '豈')), true);
  assert.equal(isNewerClipboardSnapshot(snapshot(100, 5, 'peer-2'), current), true);
});

test('prepare status and cancellation stay on their creating node across target changes', async (t) => {
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, options: RequestInit) => {
    calls.push(url);
    if (url.endsWith('/info')) return Response.json({ node_id: 'a', protocol_version: NODE_PROTOCOL_VERSION });
    assert.equal(new Headers(options.headers).get('X-MeshShare-Target'), 'a');
    return Response.json({});
  });
  const paths = outgoingPathsApi('http://node-a.local', 'a', true);
  setApiTarget('http://node-b.local');
  await paths.status('prepare');
  await paths.cancel('prepare');
  assert.deepEqual(calls, [
    'http://node-a.local/api/v1/management/outgoing/prepare',
    'http://node-a.local/api/v1/info',
    'http://node-a.local/api/v1/management/outgoing/prepare/cancel',
  ]);
});

test('a missing prepare is a handoff only when its original owner confirms the send record', async t => {
  let transfer: { transfer_id: string; direction: string; offer: { source_node_id: string } } | null = null;
  const bases = ['http://local-owner', 'http://managed-owner'];
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, options: RequestInit) => {
    calls.push(url);
    assert.equal(new Headers(options.headers).get('X-MeshShare-Target'), 'owner');
    if (url.endsWith('/status') && transfer) return Response.json(transfer);
    return Response.json({ error: 'task missing' }, { status: 404 });
  });
  setApiTarget('http://other-node');
  for (const [index, base] of bases.entries()) {
    const paths = outgoingPathsApi(base, 'owner', index === 1);
    transfer = null;
    await assert.rejects(paths.status('task'), /节点未确认接管/);
    transfer = { transfer_id: 'task', direction: 'receive', offer: { source_node_id: 'owner' } };
    await assert.rejects(paths.status('task'), /节点未确认接管/);
    transfer = { ...transfer, direction: 'send' };
    assert.equal(await paths.status('task'), null);
    const root = (index ? '/api/v1/management/outgoing' : '/api/v1/outgoing');
    assert.deepEqual(calls.splice(0), Array.from({ length: 3 }).flatMap(() => [
      base + root + '/task', base + '/api/v1/transfers/task/status',
    ]));
  }
});

test('peer routes skip invalid identities and stop on a business rejection', async t => {
  const paths: string[] = [];
  const origin = await serveHttp(t, ({ url = '' }, response) => {
    paths.push(url);
    if (!url.endsWith('/info')) {
      response.writeHead(403).end('{"error":"访问已关闭"}');
      return;
    }
    response.end(JSON.stringify({
      node_id: url.startsWith('/other/') ? 'other' : 'target',
      protocol_version: url.startsWith('/outdated/') ? NODE_PROTOCOL_VERSION - 1 : NODE_PROTOCOL_VERSION,
    }));
  });
  const bases = ['other', 'outdated', 'correct', 'unused'].map(name => `${origin}/${name}`);
  await assert.rejects(withPeerAddress('target', bases, base => getSettings(base)), { status: 403, message: '访问已关闭' });
  assert.deepEqual(paths, ['/other/api/v1/info', '/outdated/api/v1/info', '/correct/api/v1/info', '/correct/api/v1/settings']);
});

test('an address takeover suspends management until the original node is rediscovered', async t => {
  const oldBase = 'http://old.local';
  const newBase = 'http://new.local';
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, options: RequestInit) => {
    calls.push(url);
    if (url.endsWith('/info')) return Response.json({ node_id: url.startsWith(oldBase) ? 'other' : 'nas', protocol_version: NODE_PROTOCOL_VERSION });
    assert.equal(new Headers(options.headers).get('X-MeshShare-Target'), 'nas');
    return Response.json({});
  });
  const managed = { nodeId: 'nas', onMismatch: () => setApiTarget('') };
  setApiTarget(oldBase, managed);
  t.after(() => setApiTarget(''));
  const publish = () => request('/api/v1/clipboard', { method: 'POST', body: JSON.stringify({ text: 'draft' }) });
  await assert.rejects(publish(), { status: 421 });
  await assert.rejects(getClipboard(), { status: 421 });
  await assert.rejects(getClipboard(oldBase), { status: 421 });
  await assert.rejects(publish(), { status: 421 });
  assert.deepEqual(calls, [oldBase + '/api/v1/info']);

  await withPeerAddress('nas', [oldBase, newBase], async base => setApiTarget(base, managed));
  await publish();
  assert.deepEqual(calls.slice(1), [
    oldBase + '/api/v1/info', newBase + '/api/v1/info', newBase + '/api/v1/info', newBase + '/api/v1/clipboard',
  ]);
});

test('a pending identity probe cannot publish after switching back to the local node', async t => {
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    setApiTarget('http://home.local');
    return Response.json({ node_id: 'nas', protocol_version: NODE_PROTOCOL_VERSION });
  });
  setApiTarget('http://nas.local', { nodeId: 'nas', onMismatch: () => assert.fail('obsolete context') });
  await assert.rejects(request('/api/v1/clipboard', { method: 'POST', body: '{}' }), { status: 421 });
  assert.deepEqual(calls, ['http://nas.local/api/v1/info']);
});

test('explicit management binds remote requests without changing the local target', async t => {
  const calls: Array<[method: string | undefined, path: string | undefined, target: string | string[] | undefined]> = [];
  const origin = await serveHttp(t, ({ url, method, headers }, response) => {
    calls.push([method, url, headers['x-meshshare-target']]);
    if (url?.endsWith('/info')) response.end(JSON.stringify({ node_id: 'desk', protocol_version: NODE_PROTOCOL_VERSION }));
    else if (url?.endsWith('/service/restart')) response.writeHead(202).end();
    else response.end('{}');
  });
  const local = `${origin}/local`;
  setApiTarget(local);
  t.after(() => setApiTarget(''));
  const target: ManagedRequestTarget = {
    base: `${origin}/remote`, nodeId: 'desk', isCurrent: () => true, onMismatch: () => assert.fail('unexpected mismatch'),
  };
  await getSettings(target);
  await getManagedRoots(target);
  await browseManagedPath('/incoming', target);
  await patchSettings({ receive_settings: { mode: 'auto', default_path: '/incoming' } }, target);
  await requestUpdateCheck(target);
  await restartService(target);
  await request('/api/v1/peers');
  assert.deepEqual(calls, [
    ['GET', '/remote/api/v1/settings', 'desk'],
    ['GET', '/remote/api/v1/management/files/roots', 'desk'],
    ['GET', '/remote/api/v1/management/files?path=%2Fincoming', 'desk'],
    ['GET', '/remote/api/v1/info', undefined],
    ['PATCH', '/remote/api/v1/settings', 'desk'],
    ['GET', '/remote/api/v1/info', undefined],
    ['POST', '/remote/api/v1/settings/update-check', 'desk'],
    ['GET', '/remote/api/v1/info', undefined],
    ['POST', '/remote/api/v1/management/service/restart', 'desk'],
    ['GET', '/local/api/v1/peers', undefined],
  ]);
});

test('remote file browsing can finish after the standard read timeout', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const roots = { home: '/nas', roots: [] };
  const listing = { path: '/nas', parent: '/', entries: [], truncated: false };
  t.mock.method(globalThis, 'fetch', (url: string, { signal }: RequestInit) => {
    assert.ok(signal);
    return new Promise<Response>((resolve, reject) => {
      const timer = setTimeout(() => resolve(Response.json(url.endsWith('/roots') ? roots : listing)), 7000);
      signal.addEventListener('abort', () => {
        clearTimeout(timer);
        reject(signal.reason);
      }, { once: true });
    });
  });
  const base = 'http://nas.local';
  const result = Promise.all([getManagedRoots(base), browseManagedPath('/nas', base)]);
  t.mock.timers.tick(7000);
  assert.deepEqual(await result, [roots, listing]);
});

test('remote file browsing aborts stalled reads and honors caller cancellation', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(globalThis, 'fetch', (_url: string, { signal }: RequestInit) => {
    assert.ok(signal);
    return new Promise<Response>((_, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), { once: true });
    });
  });
  const base = 'http://nas.local';
  const stalled = assert.rejects(browseManagedPath('/nas', base), { name: 'AbortError' });
  t.mock.timers.tick(60_000);
  await stalled;

  const controller = new AbortController();
  const pending = assert.rejects(getManagedRoots(base, controller.signal), { name: 'AbortError' });
  controller.abort();
  await pending;
});

test('explicit writes reject a replacement before submission or when the address changes after verification', async t => {
  for (const takeoverBeforeProbe of [true, false]) {
    const calls: string[] = [];
    let mismatches = 0;
    const target: ManagedRequestTarget = {
      base: 'http://desk.local', nodeId: 'desk', isCurrent: () => true, onMismatch: () => { mismatches += 1; },
    };
    const fetch = t.mock.method(globalThis, 'fetch', async (url: string, options: RequestInit) => {
      calls.push(options.method ?? 'GET');
      if (url.endsWith('/info')) {
        return Response.json({ node_id: takeoverBeforeProbe ? 'different' : 'desk', protocol_version: NODE_PROTOCOL_VERSION });
      }
      assert.equal(new Headers(options.headers).get('X-MeshShare-Target'), 'desk');
      return Response.json({ error: '地址上的设备与目标不匹配' }, { status: 421 });
    });
    await assert.rejects(patchSettings({ autostart_enabled: true }, target), { status: 421 });
    assert.deepEqual(calls, takeoverBeforeProbe ? ['GET'] : ['GET', 'PATCH']);
    assert.equal(mismatches, 1);
    fetch.mock.restore();
  }
});

test('closing an explicit settings session stops discovery or a pending write before submission', async t => {
  const base = 'http://desk.local';
  const calls: string[] = [];
  let open = true;
  const target: ManagedRequestTarget = {
    base, nodeId: 'desk', isCurrent: () => open, onMismatch: () => assert.fail('closed session'),
  };
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    assert.ok(url.endsWith('/info'));
    open = false;
    return Response.json({ node_id: 'desk', protocol_version: NODE_PROTOCOL_VERSION });
  });
  await assert.rejects(withPeerAddress('desk', [base, 'http://next.local'], () => getSettings(target), target.isCurrent));
  open = true;
  await assert.rejects(patchSettings({ autostart_enabled: true }, target), { status: 421 });
  assert.deepEqual(calls, [base + '/api/v1/info', base + '/api/v1/info']);
});
