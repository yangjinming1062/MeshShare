<div align="center">
  <img src="frontend/public/meshshare.svg" width="72" alt="" />
  <h1>MeshShare</h1>
  <p>在一台电脑复制文字或图片，在另一台粘贴。电脑、手机和 Linux 服务器之间也能互传文件。</p>
  <p><a href="https://github.com/yangjinming1062/MeshShare/releases/latest"><strong>下载 MeshShare</strong> · 系统要求与安装说明</a></p>
</div>

MeshShare 面向个人和小团队，设备通过局域网或 Tailscale 直连，无需账号或网盘。

**只在可信网络中使用。** 节点间的剪贴板、文件和管理请求使用明文。终端以目标节点账户运行。Linux-headless 默认开放远程文件访问和终端。[网络与权限](docs/ARCHITECTURE.md#网络与权限)

## 安装与连接

- **电脑**　Windows、macOS 和 Linux 使用桌面版。
- **手机**　临时使用可扫描桌面版「浏览器访问」的二维码。Android 也可安装 App，通过面板手动操作共享剪贴板。
- **无人值守的 Linux 服务器**　在下载目录运行 `sudo apt install ./meshshare-headless_*_amd64.deb`（确保只匹配一个包）。首次安装由 systemd 启动服务。用 `meshshare-headless status` 查看状态，手机浏览器可打开 `addresses` 中可达的 `url`。

同一局域网允许 mDNS 时，打开各设备上的 MeshShare 即可自动发现。跨网时，将桌面或 Linux-headless 节点加入同一 Tailscale 网络，至少一端能运行 Tailscale CLI。双向直传需要双方的节点端口互通。

## 连接后

| 操作 | 方法 |
| --- | --- |
| 同步剪贴板 | 在两台电脑上开启剪贴板同步，照常复制粘贴。 |
| 发送文件 | 在「在线设备」选择接收方。桌面和 Linux-headless 可逐次确认并选择目录，或设置自动接收。 |
| 管理设备 | 在桌面版查看硬件指标，点击桌面或 Linux-headless 节点名称进入远程管理。 |
| [Agent 任务](docs/AGENT.md) | 用桌面或 Linux-headless 自带的 CLI 和 [Skill](.agents/skills/meshshare/SKILL.md) 同步项目，在授权设备上编译、测试并取回产物。 |

## 界面预览

| 桌面版 | 手机浏览器 |
| :---: | :---: |
| <a href=".github/assets/screenshots/desktop-overview.webp"><img src=".github/assets/screenshots/desktop-overview.webp" width="710" alt="在线设备、硬件指标、共享剪贴板和传输" /></a> | <a href=".github/assets/screenshots/mobile-web.webp"><img src=".github/assets/screenshots/mobile-web.webp" width="190" alt="手机上的设备列表和共享剪贴板" /></a> |

[开发指南](docs/DEVELOPMENT.md) · [维护导航](AGENTS.md) · [MIT 许可证](LICENSE)
