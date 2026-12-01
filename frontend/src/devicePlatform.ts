import type { IconName } from './icons';

const platforms = new Map<string, { icon: IconName; label: string }>([
  ['macos', { icon: 'apple-outline', label: 'macOS' }],
  ['linux', { icon: 'penguin', label: 'Linux' }],
  ['windows', { icon: 'window-grid', label: 'Windows' }],
  ['android', { icon: 'phone', label: 'Android' }],
  ['ios', { icon: 'phone', label: 'iOS' }],
]);

export function devicePlatform(platform: string | undefined, browser: boolean): { icon: IconName; label: string } {
  if (browser) return { icon: 'globe', label: '浏览器' };
  return platforms.get(platform ?? '') ?? { icon: 'monitor', label: '未知系统' };
}
