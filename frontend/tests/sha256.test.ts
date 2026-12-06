import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { Sha256 } from '../src/sha256.ts';

test('streaming SHA-256 matches native SHA-256 across offsets and padding boundaries', () => {
  const source = Uint8Array.from({ length: 4096 }, (_, index) => index % 251);
  for (const length of [0, 1, 55, 56, 63, 64, 65, 119, 120, 128, 3983]) {
    const bytes = source.subarray(7, 7 + length);
    const reference = createHash('sha256').update(bytes).digest('hex');
    for (const chunkSize of [1, 7, 64, 67, 1024]) {
      const digest = new Sha256();
      for (let offset = 0; offset < bytes.length; offset += chunkSize) digest.update(bytes.subarray(offset, offset + chunkSize));
      assert.equal(digest.digestHex(), reference);
    }
  }
});
