import assert from 'node:assert/strict';
import test from 'node:test';
import { filterClipboardHistory } from '../src/clipboardSearch.ts';
import type { ClipboardHistoryItem } from '../src/types.ts';

function item(overrides: Partial<ClipboardHistoryItem> & { event_id: string }): ClipboardHistoryItem {
  return {
    source_node_id: 'node',
    source_name: '演示笔记本',
    updated_at_ms: 0,
    recorded_at_ms: 0,
    has_text: true,
    has_image: false,
    size_bytes: 10,
    ...overrides,
  };
}

test('each query token can match text subsequences, a source device, or the content type', () => {
  const items = [
    item({ event_id: 'text', text_preview: 'Project clipboard' }),
    item({ event_id: 'image', has_text: false, has_image: true, source_name: '演示设计机' }),
  ];
  assert.deepEqual(filterClipboardHistory(items, ' PJC 笔记本 '), [items[0]]);
  assert.deepEqual(filterClipboardHistory(items, '设计机 图'), [items[1]]);
  assert.deepEqual(filterClipboardHistory(items, 'PJC 图'), []);
  assert.deepEqual(filterClipboardHistory(items, '   '), items);
});

test('contiguous and prefix matches rank first, then recency breaks ties', () => {
  const items = [
    item({ event_id: 'scattered', text_preview: 'a-b-c', updated_at_ms: 4 }),
    item({ event_id: 'after-space', text_preview: '记录 abc', updated_at_ms: 3 }),
    item({ event_id: 'prefix', text_preview: 'abc 记录', updated_at_ms: 1 }),
    item({ event_id: 'newer-prefix', text_preview: 'abc 新记录', updated_at_ms: 2 }),
  ];
  assert.deepEqual(filterClipboardHistory(items, 'abc').map((entry) => entry.event_id), [
    'newer-prefix',
    'prefix',
    'after-space',
    'scattered',
  ]);
});

test('repeated Unicode whitespace retains prefix and separator rankings', () => {
  const items = [
    item({ event_id: 'separated', text_preview: 'A\t\u3000B', updated_at_ms: 3 }),
    item({ event_id: 'after-space', text_preview: 'x\r\n\u00A0AB', updated_at_ms: 2 }),
    item({ event_id: 'prefix', text_preview: '\n\u3000\u00A0AB', updated_at_ms: 1 }),
  ];
  assert.deepEqual(filterClipboardHistory(items, '\u3000AB\t笔记本\r\n').map(({ event_id }) => event_id), [
    'prefix', 'after-space', 'separated',
  ]);
});
