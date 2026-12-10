<script lang="ts">
  import { invoke } from '@tauri-apps/api/core';
  import Dialog from './Dialog.svelte';
  import { clientPlatform, clientPlatformName, type ClientPlatform } from '../format';
  import type { AddressInfo } from '../types';

  export let open = false;
  export let nodeReady = false;
  export let addresses: AddressInfo[] = [];
  export let selectedAddress = '';
  export let mobileUrl = '';
  export let secureUrl = '';
  export let caUrl = '';
  export let onSelect: (url: string) => void = () => {};
  export let onClose: () => void = () => {};

  let caSave: { url: string; pending?: true; path?: string; error?: string } = { url: '' };
  let guideOpen = false;

  $: if (caUrl !== caSave.url) {
    caSave = { url: caUrl };
    guideOpen = false;
  }
  $: qr = open && mobileUrl
    ? import('qrcode').then(({ default: code }) => code.toDataURL(mobileUrl, { width: 192, margin: 1, color: { dark: '#111827', light: '#ffffff' } }))
    : null;

  const platform = clientPlatform(navigator.userAgent);
  const installSteps: Record<ClientPlatform, string[]> = {
    windows: [
      '双击保存的证书文件，选择「安装证书」。',
      '存储位置选择「当前用户」。',
      '选择「将所有的证书都放入下列存储」，再浏览到「受信任的根证书颁发机构」。',
      '完成后重启浏览器，再打开 HTTPS 地址。'
    ],
    macos: [
      '双击保存的证书文件，在「钥匙串访问」的「系统」钥匙串中找到 MeshShare Local CA。',
      '双击该证书并展开「信任」，把「使用此证书时」改为「始终信任」。',
      '输入登录密码确认后，重启浏览器再打开 HTTPS 地址。'
    ],
    linux: [
      'Debian/Ubuntu：复制到 /usr/local/share/ca-certificates/，再执行 sudo update-ca-certificates。',
      'Fedora：复制到 /etc/pki/ca-trust/source/anchors/，再执行 sudo update-ca-trust。',
      'Firefox 使用自己的信任库，需要在浏览器设置里单独导入该证书。',
      '完成后重启浏览器，再打开 HTTPS 地址。'
    ],
    other: [
      '在系统或浏览器的证书设置中导入保存的证书，并信任为证书颁发机构。',
      '完成后重启浏览器，再打开 HTTPS 地址。'
    ]
  };
  const installHint = installSteps[platform];

  async function saveCaCertificate() {
    if (!caUrl || caSave.pending) return;
    guideOpen = false;
    const pending = { url: caUrl, pending: true } as const;
    caSave = pending;
    try {
      const path = await invoke<string | null>('save_ca_certificate', { url: pending.url });
      if (caSave !== pending) return;
      caSave = { url: pending.url, path: path ?? undefined };
      guideOpen = !!path;
    } catch (error) {
      if (caSave === pending) caSave = { url: pending.url, error: error instanceof Error ? error.message : String(error) };
    }
  }
</script>

<Dialog {open} title="浏览器访问" width={420} {onClose}>
  {#if addresses.length}
    <div class="qr-wrap">
      {#await qr}
        <div class="qr-placeholder">二维码生成中</div>
      {:then image}
        {#if image}<img class="qr" src={image} alt="浏览器访问二维码" />{/if}
      {:catch}
        <div class="qr-placeholder">无法生成二维码，请使用访问地址</div>
      {/await}
    </div>
    <label class="field-label" for="address-select">选择访问地址</label>
    <select id="address-select" class="field" value={selectedAddress} on:change={(event) => onSelect(event.currentTarget.value)}>
      {#each addresses as address (address.url)}
        <option value={address.url}>{address.address}</option>
      {/each}
    </select>
    <div class="code-block">{mobileUrl}</div>
    <p class="hint">HTTP 地址无需安装证书，打开后即可临时加入并下载文件；手机也可以扫描二维码。浏览器加入后本窗口自动关闭。HTTP 不提供链路加密和完整性保护，仅适用于受信任网络。</p>
    {#if secureUrl}
      <p class="hint">
        如需选择本地目录并直接写入，请先
        <button type="button" class="link" on:click={saveCaCertificate} disabled={!caUrl || caSave.pending}>
          {caSave.pending ? '正在保存 CA 证书…' : '下载本节点 CA 证书'}
        </button>
        并完成安装，再打开 HTTPS 地址。
      </p>
      {#if caSave.error}
        <p class="hint hint-danger" role="status">{caSave.error}</p>
      {:else if caSave.path}
        <p class="hint" role="status">证书已保存到：</p>
        <div class="code-block">{caSave.path}</div>
      {/if}
      <details class="install-guide" bind:open={guideOpen}>
        <summary>安装步骤（{clientPlatformName(platform)}）</summary>
        <ol>
          {#each installHint as step}
            <li>{step}</li>
          {/each}
        </ol>
      </details>
      <div class="code-block">{secureUrl}</div>
    {/if}
  {:else}
    <div class="empty" role="status">
      {nodeReady ? '暂无可用的网络地址。连接局域网或 Tailscale 后会自动更新。' : '正在读取网络地址…'}
    </div>
  {/if}
  <svelte:fragment slot="footer">
    <button type="button" class="btn" on:click={onClose}>关闭</button>
  </svelte:fragment>
</Dialog>
