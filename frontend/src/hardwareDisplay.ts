import { formatPercent } from './format.ts';
import metricLabels from './hardwareMetricLabels.json' with { type: 'json' };
import hardwareLoadWarningPercent from './hardwareLoadWarningPercent.json' with { type: 'json' };
import type { HardwarePercentages } from './types';

export const hardwareMetricLabels: readonly string[] = metricLabels;
export { hardwareLoadWarningPercent };

export function describeHardwarePercentages(percentages: HardwarePercentages): string[] {
  return hardwareMetricLabels.map((label, index) => {
    const value = percentages[index];
    return label + ' ' + (value === null ? '不可读' : formatPercent(value));
  });
}
