import { memoryPercent } from './format.ts';
import type { GpuMetrics, HardwareMetrics, HardwarePercentages } from './types';

type HardwareUsage = {
  readonly percentages: HardwarePercentages;
  readonly vramGpu: GpuMetrics | undefined;
};

const emptyUsage: HardwareUsage = { percentages: [null, null, null, null], vramGpu: undefined };

function boundedPercent(value: number | null | undefined): number | null {
  return value != null && Number.isFinite(value) ? Math.max(0, Math.min(100, value)) : null;
}

export function summarizeHardware(metrics: HardwareMetrics | null | undefined): HardwareUsage {
  if (!metrics) return emptyUsage;

  let peakGpu: number | undefined;
  let peakVram: number | undefined;
  let vramGpu: GpuMetrics | undefined;
  for (const gpu of metrics.gpus) {
    const utilization = gpu.utilization_percent;
    if (utilization != null && Number.isFinite(utilization) && (peakGpu === undefined || utilization > peakGpu)) {
      peakGpu = utilization;
    }

    if (gpu.memory_kind !== 'dedicated') continue;
    const usage = memoryPercent(gpu);
    if (usage !== undefined && Number.isFinite(usage) && (peakVram === undefined || usage > peakVram)) {
      peakVram = usage;
      vramGpu = gpu;
    }
  }

  return {
    percentages: [
      boundedPercent(metrics.cpu_usage_percent), boundedPercent(peakGpu),
      boundedPercent(memoryPercent(metrics)), boundedPercent(peakVram),
    ],
    vramGpu,
  };
}
