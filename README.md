<div align="center">
  <img src="frontend/public/meshshare.svg" width="72" alt="" />
  <h1>MeshShare</h1>
  <p>在一台电脑复制，在另一台粘贴。电脑、手机和 Linux 服务器还可以互传文件。</p>
  <p>通过局域网或 Tailscale 连接设备，无需注册账号，也无需上传到网盘。</p>
  <p><a href="https://github.com/yangjinming1062/MeshShare/releases/latest"><strong>下载 MeshShare</strong></a></p>
</div>

## 安装

| 设备 | 版本 |
| --- | --- |
| Windows、macOS、Linux 电脑 | 桌面版 |
| 无桌面的 Linux 服务器 | Linux-headless 版 |
| Android 手机 | Android App |

发布页提供各平台的安装包、安装说明和系统要求。

Linux-headless 版可用 `sudo apt install ./meshshare-headless_*_amd64.deb` 安装，请在目录中只保留一个匹配的安装包。首次安装后由 systemd 启动，可运行 `meshshare-headless status` 查看节点状态。

## 连接设备

| 连接方式 | 操作 |
| --- | --- |
| 同一局域网 | 连上允许 mDNS 的局域网并打开 MeshShare。连接成功后，对方会出现在「在线设备」。 |
| 跨局域网 | 将桌面或 Linux-headless 节点加入同一 Tailscale 组网，至少一端需能运行 Tailscale CLI。双向直传需要双方的[节点端口](docs/ARCHITECTURE.md#网络与权限)可达。 |
| 手机浏览器 | 在桌面版打开「浏览器访问」，用手机扫描二维码即可临时加入。也可打开 Linux-headless 节点的 `/mobile`。 |

连接后，可从「在线设备」选一台设备发送文件，或在两台开启剪贴板同步的电脑之间复制粘贴。桌面版可查看设备的硬件指标，点击设备名称进入远程管理。

仅在可信局域网或 Tailscale 组网内开放节点端口。远程终端以目标设备的系统账户运行。Linux-headless 版首次安装时默认开放远程文件访问和终端，均以专用服务账户运行。[网络与权限](docs/ARCHITECTURE.md#网络与权限)

## 给 Agent 使用

桌面和 Linux-headless 安装包自带 Agent CLI 和 Skill。Agent 可用它们发现设备，同步项目、调用目标设备已授权的任务，并读取日志和产物。[Agent 使用指南](docs/AGENT.md) · [Agent Skill](.agents/skills/meshshare/SKILL.md)

## 界面预览

| 桌面版 | 手机浏览器 |
| :---: | :---: |
| <a href=".github/assets/screenshots/desktop-overview.webp"><img src=".github/assets/screenshots/desktop-overview.webp" width="710" alt="桌面版的在线设备、本机硬件指标、共享剪贴板和待确认的传输" /></a> | <a href=".github/assets/screenshots/mobile-web.webp"><img src=".github/assets/screenshots/mobile-web.webp" width="190" alt="手机浏览器的在线设备、展开的连接详情和共享剪贴板" /></a> |

[产品设计](docs/DESIGN.md) · [源码构建](docs/DEVELOPMENT.md) · [维护导航](AGENTS.md) · [MIT 许可证](LICENSE)
