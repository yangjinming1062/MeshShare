import assert from 'node:assert/strict';
import test from 'node:test';
import { desktopOverviewDue, snapshotRead } from '../src/snapshotRead.ts';

test('desktop idle reconciliation runs once per six polling ticks and interactive views still read every tick', () => {
  for (const interactive of [false, true]) {
    const times: number[] = [];
    let last = 0;
    for (let now = 2500; now <= 60_000; now += 2500) {
      if (!desktopOverviewDue(now - last, interactive)) continue;
      last = now;
      times.push(now);
    }
    assert.deepEqual(times, interactive
      ? Array.from({ length: 24 }, (_, index) => (index + 1) * 2500)
      : [15_000, 30_000, 45_000, 60_000]);
  }
});

test('concurrent timers share one read and later events request one fresh snapshot', async () => {
  const finishes: Array<() => void> = [];
  const reader = snapshotRead(() => new Promise(resolve => finishes.push(resolve)));
  const polling = [reader.refresh(), reader.refresh()];
  await Promise.resolve();
  assert.equal(finishes.length, 1);
  const invalidated = [reader.refresh(true), reader.refresh(true)];
  polling.push(reader.refresh());
  finishes[0]();
  await Promise.all(polling);
  assert.equal(finishes.length, 2);
  const third = reader.refresh(true);
  finishes[1]();
  await Promise.all(invalidated);
  assert.equal(finishes.length, 3);
  finishes[2]();
  await third;
});

test('switching owner drops the old queued read and keeps the new read in flight', async () => {
  const finishes: Array<() => void> = [];
  const reader = snapshotRead(() => new Promise(resolve => finishes.push(resolve)));
  const old = reader.refresh();
  await Promise.resolve();
  const cancelled = reader.refresh(true);
  reader.reset();
  const current = reader.refresh();
  await Promise.resolve();
  finishes[0]();
  await Promise.all([old, cancelled]);
  const polling = reader.refresh();
  await Promise.resolve();
  assert.equal(finishes.length, 2);
  finishes[1]();
  await Promise.all([current, polling]);
});

test('a queued invalidation still reads after a failed request', async () => {
  const failed = Promise.withResolvers<void>();
  let reads = 0;
  const reader = snapshotRead(async () => {
    if (++reads === 1) await failed.promise;
  });
  const first = reader.refresh();
  await Promise.resolve();
  const retry = reader.refresh(true);
  failed.reject(new Error('offline'));
  await assert.rejects(first, /offline/);
  await retry;
  assert.equal(reads, 2);
});
