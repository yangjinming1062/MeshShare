import assert from 'node:assert/strict';
import test from 'node:test';
import {
  diskUsedBytes,
  diskUsedPercent,
  formatDuration,
  formatFrequency,
  formatLoadAverage,
  formatRateCompact,
} from '../src/format.ts';
import { describeHardwarePercentages } from '../src/hardwareDisplay.ts';
import { summarizeHardware } from '../src/hardwareMetrics.ts';
import type { GpuMetrics, HardwareMetrics } from '../src/types.ts';

test('formats extended hardware metrics', () => {
  assert.equal(formatFrequency(4_200), '4.20 GHz');
  assert.equal(formatFrequency(800), '800 MHz');
  assert.equal(formatDuration(90_061), '1 天 1 小时 1 分钟 1 秒');
  assert.equal(formatLoadAverage({ one: 1.234, five: 0.5, fifteen: 0.25 }), '1.23 / 0.50 / 0.25');
});

test('calculates disk usage from bounded available space', () => {
  const disk = {
    name: 'System',
    mount_point: '/',
    file_system: 'ext4',
    total_bytes: 100,
    available_bytes: 40,
    removable: false,
  };
  assert.equal(diskUsedBytes(disk), 60);
  assert.equal(diskUsedPercent(disk), 60);
  assert.equal(diskUsedBytes({ ...disk, available_bytes: 120 }), 0);
});

test('hardware summaries use only readable dedicated GPU memory', () => {
  const dedicated: GpuMetrics = { name: 'First GPU', memory_kind: 'dedicated', memory_used_bytes: 2, memory_total_bytes: 8 };
  const second: GpuMetrics = { ...dedicated, name: 'Second GPU', memory_used_bytes: 6 };
  const unified: GpuMetrics = { ...dedicated, name: 'Integrated GPU', memory_kind: 'unified', memory_used_bytes: 7 };
  const unknown: GpuMetrics = { ...dedicated, name: 'Unknown GPU', memory_kind: 'unknown', memory_used_bytes: 8 };
  const metrics: HardwareMetrics = { node_id: 'sample', sampled_at_ms: 0, gpus: [], disks: [] };

  assert.equal(summarizeHardware({ ...metrics, gpus: [dedicated, second, unified, unknown] }).percentages[3], 75);
  assert.equal(summarizeHardware({ ...metrics, gpus: [unified, unknown] }).percentages[3], null);
  assert.equal(summarizeHardware({ ...metrics, gpus: [{ ...dedicated, memory_used_bytes: undefined }] }).percentages[3], null);
  assert.equal(summarizeHardware({ ...metrics, gpus: [{ ...dedicated, memory_total_bytes: 0 }] }).percentages[3], null);
  assert.equal(summarizeHardware({ ...metrics, gpus: [{ ...dedicated, memory_used_bytes: 0 }] }).percentages[3], 0);
});

test('the VRAM caption uses the GPU that supplied the peak dedicated memory percentage', () => {
  const busiest: GpuMetrics = { name: 'First GPU', utilization_percent: 95, memory_kind: 'dedicated', memory_used_bytes: 16, memory_total_bytes: 32 };
  const peak: GpuMetrics = { name: 'Second GPU', utilization_percent: 20, memory_kind: 'dedicated', memory_used_bytes: 6, memory_total_bytes: 8 };
  const unified: GpuMetrics = { name: 'Integrated GPU', memory_kind: 'unified', memory_used_bytes: 12, memory_total_bytes: 12 };
  const metrics: HardwareMetrics = { node_id: 'sample', sampled_at_ms: 0, gpus: [busiest, peak, unified], disks: [] };

  assert.deepEqual(summarizeHardware(metrics), { percentages: [null, 95, null, 75], vramGpu: peak });
});

test('chart and accessible summary use the same bounded percentages', () => {
  const overloaded: GpuMetrics = { name: 'GPU', utilization_percent: 91.5, memory_kind: 'dedicated', memory_used_bytes: 12, memory_total_bytes: 8 };
  const metrics: HardwareMetrics = {
    node_id: 'sample', sampled_at_ms: 0, cpu_usage_percent: -1,
    memory_used_bytes: 1, memory_total_bytes: Infinity, disks: [],
    gpus: [{ ...overloaded, utilization_percent: NaN, memory_used_bytes: 9 }, overloaded],
  };
  const result = summarizeHardware(metrics);
  assert.deepEqual(result.percentages, [0, 91.5, null, 100]);
  assert.equal(result.vramGpu, overloaded);
  assert.deepEqual(describeHardwarePercentages(result.percentages), ['CPU 0%', 'GPU 92%', '内存 不可读', '显存 100%']);
  assert.deepEqual(summarizeHardware(null).percentages, [null, null, null, null]);
});

test('compact network rates distinguish missing data, zero, and gigabytes per second', () => {
  assert.equal(formatRateCompact(null), '—');
  assert.equal(formatRateCompact(0), '0B');
  assert.equal(formatRateCompact(9 * 1024), '9K');
  assert.equal(formatRateCompact(9 * 1024 ** 2), '9.0M');
  assert.equal(formatRateCompact(2.5 * 1024 ** 3), '2.5G');
  assert.equal(formatRateCompact(1024 ** 3 - 1), '1024M');
  assert.equal(formatRateCompact(2048 * 1024 ** 3), '2048.0G');
});
