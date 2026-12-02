<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import monitorCornerRadius from '../monitorCornerRadius.json';
  import { snapshotRead } from '../snapshotRead';
  import type { MonitorDevice, MonitorTarget } from '../types';
  import Icon from './Icon.svelte';
  import MonitorRow from './MonitorRow.svelte';

  type MonitorView = {
    devices: { home: MonitorDevice; peers: MonitorDevice[] } | null;
    locked: boolean;
    double_click_ms: number | null;
    can_persist_position: boolean;
  };

  const monitor = getCurrentWindow();
  let view: MonitorView | null = null;
  let stopped = false;
  let scroller: HTMLDivElement;
  let fade = false;
  let press: { x: number; y: number; lock: boolean; time: number } | null = null;
  let dragged = false;
  let clickTimer: number | undefined;
  $: devices = view?.devices;
  $: peerCount = devices?.peers.length ?? 0;
  $: if (peerCount) void tick().then(updateScrollFade);
  else fade = false;

  const viewRead = snapshotRead(async () => {
    const next = await invoke<MonitorView>('monitor_view');
    if (!stopped) view = next;
  });

  onMount(() => {
    let moveTimer: number | undefined;
    const unlisteners: (() => void)[] = [];
    const keep = (unlisten: () => void) => {
      if (stopped) unlisten();
      else unlisteners.push(unlisten);
    };
    const refresh = () => {
      if (!stopped) void viewRead.refresh(true).catch((error) => console.error('读取悬浮条状态失败', error));
    };
    void monitor.listen('monitor-view-changed', refresh).then(keep)
      .catch((error) => console.error('监听悬浮条状态失败', error)).finally(refresh);
    void monitor.onMoved(({ payload }) => {
      if (stopped || !view?.can_persist_position) return;
      window.clearTimeout(moveTimer);
      moveTimer = window.setTimeout(() => {
        void invoke('set_monitor_position', { x: payload.x, y: payload.y })
          .catch((error) => console.error('保存悬浮条位置失败', error));
      }, 200);
    }).then(keep).catch((error) => console.error('监听悬浮条移动失败', error));
    const observer = new ResizeObserver(updateScrollFade);
    observer.observe(scroller);
    return () => {
      stopped = true;
      viewRead.reset();
      observer.disconnect();
      unlisteners.forEach((unlisten) => unlisten());
      window.clearTimeout(moveTimer);
      window.clearTimeout(clickTimer);
    };
  });

  function updateScrollFade() {
    if (!stopped && scroller) fade = scroller.scrollHeight - scroller.scrollTop > scroller.clientHeight + 1;
  }

  function onMouseDown(event: MouseEvent) {
    if (event.button !== 0 || view?.locked) return;
    dragged = false;
    const lock = event.detail === 2 && view?.double_click_ms != null;
    if (lock) {
      window.clearTimeout(clickTimer);
      event.preventDefault();
    }
    press = { x: event.screenX, y: event.screenY, lock, time: event.timeStamp };
  }

  function onMouseMove(event: MouseEvent) {
    if (!press || !(event.buttons & 1) || view?.locked) return;
    if (Math.hypot(event.screenX - press.x, event.screenY - press.y) < 4) return;
    press = null;
    dragged = true;
    window.clearTimeout(clickTimer);
    void monitor.startDragging().catch((error) => console.warn('拖动悬浮条失败', error));
  }

  function onMouseUp(event: MouseEvent) {
    if (event.button !== 0) return;
    const current = press;
    press = null;
    // 在松开后开启穿透，避免释放事件落到下层窗口。
    if (current?.lock && event.timeStamp - current.time <= 600) {
      void invoke('set_monitor_locked', { locked: true })
        .catch((error) => console.warn('锁定悬浮条失败', error));
    }
  }

  function openDevice(event: MouseEvent, target: MonitorTarget) {
    if (view?.locked || (event.detail > 0 && dragged) || event.detail > 1) return;
    window.clearTimeout(clickTimer);
    const activate = () => {
      void invoke('open_monitor_device', { target })
        .catch((error) => console.warn('打开设备失败', error));
    };
    if (event.detail === 1 && view?.double_click_ms) {
      clickTimer = window.setTimeout(activate, view.double_click_ms);
    } else {
      activate();
    }
  }

  function openMenu(event: MouseEvent) {
    event.preventDefault();
    window.clearTimeout(clickTimer);
    void invoke('popup_monitor_menu').catch((error) => console.warn('打开悬浮条菜单失败', error));
  }
</script>

<svelte:window on:mousemove={onMouseMove} on:mouseup={onMouseUp} />

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<main
  aria-label="设备监控条"
  on:contextmenu={openMenu}
  on:mousedown={onMouseDown}
  style:border-radius={monitorCornerRadius + 'px'}
>
  {#if devices}
    <MonitorRow device={devices.home} onOpen={openDevice} />
  {/if}
  <div class="divider">
    <span class="rule"></span>
    {#if peerCount}<span class="count">其他设备 · {peerCount}</span>{/if}
    <span class="rule rule--right"></span>
    <span class="lock" class:locked={view?.locked} role="status" title={view?.locked ? '已锁定点击穿透' : '未锁定，可点击'}>
      <Icon name={view?.locked ? 'lock' : 'lock-open'} size={10} stroke={2.2} />
      {#if view?.locked}<span>锁定</span>{:else}<span class="sr-only">未锁定</span>{/if}
    </span>
  </div>
  <div class="peer-wrap" class:fade>
    <div class="peers" bind:this={scroller} on:scroll={updateScrollFade}>
      {#each devices?.peers ?? [] as device (device.target.kind === 'home' ? 'home' : device.target.kind + device.target.id)}
        <MonitorRow {device} onOpen={openDevice} />
      {/each}
    </div>
  </div>
</main>

<style>
  main {
    --font-data: "Cascadia Mono", "SF Mono", ui-monospace, Menlo, Consolas, "Liberation Mono", monospace;
    box-sizing: border-box;
    height: 100%;
    display: flex;
    flex-direction: column;
    padding: 6px;
    overflow: hidden;
    color: #f3f8ff;
    border: 1px solid #b9d0f533;
    background: linear-gradient(#172339d6, #0a111edb);
    box-shadow: inset 0 1px 0 #ffffff1a, inset 0 -1px 0 #ffffff08;
    font: 12px/1.6 "Segoe UI Variable Text", "Segoe UI", system-ui, "PingFang SC", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif;
    cursor: move;
    user-select: none;
  }
  main > :global(.row) { flex: none; }
  .divider { display: flex; flex: 0 0 18px; align-items: center; gap: 7px; padding: 0 2px; }
  .rule { flex: 1; height: 1px; background: linear-gradient(90deg, transparent, #b9d0f538); }
  .rule--right { background: linear-gradient(90deg, #b9d0f538, #b9d0f512); }
  .count { white-space: nowrap; color: #9aafcd; font-size: 8px; letter-spacing: .06em; }
  .lock { box-sizing: border-box; display: inline-flex; align-items: center; gap: 3px; height: 15px; padding: 0 4px; border: 1px solid transparent; border-radius: 999px; color: #8ba0ba; font-size: 8px; font-weight: 600; white-space: nowrap; }
  .locked { color: #ffd79a; background: #f0b03c26; border-color: #f0b03c5c; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }

  .peer-wrap { position: relative; flex: 1; min-height: 0; }
  .peers { height: 100%; overflow: hidden auto; scrollbar-width: none; }
  .peers::-webkit-scrollbar { display: none; }
  .fade::after {
    content: "";
    position: absolute;
    inset: auto 0 0;
    height: 28px;
    pointer-events: none;
    background: linear-gradient(transparent, #0b121ff2);
    border-radius: 0 0 6px 6px;
  }
  .peer-wrap:focus-within::after { display: none; }
</style>
