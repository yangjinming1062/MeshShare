# Rust 节点

本模块负责节点运行、数据持久化和系统集成。[Cargo 清单](Cargo.toml)定义 Tauri 应用与 Linux-headless 版的构建入口。

## 代码入口

| 修改内容 | 入口 |
| --- | --- |
| Tauri 装配、托盘与窗口 | [启动](src/lib.rs) · [桌面集成](src/desktop/) |
| Linux-headless 版与 systemd | [节点入口](src/headless.rs) · [服务控制](src/headless_service/) · [打包](packaging/headless/) |
| 发现与监听 | [设备发现](src/discovery.rs) · [监听端口](src/listeners.rs) · [网页证书](src/mobile_tls.rs) |
| HTTP、WebSocket 与协议类型 | [路由](src/server.rs) · [消息处理](src/server/socket.rs) · [数据类型](src/model.rs) |
| 运行状态、配置与历史 | [`src/runtime/`](src/runtime/) |
| 硬件指标与桌面原生功能 | [指标](src/metrics.rs) · [悬浮条](src/monitor.rs) · [系统剪贴板](src/clipboard.rs) |
| 节点设置与终端 | [管理操作](src/control.rs) · [终端与 SSH](src/terminal/) |
| Agent CLI、工作区和任务 | [节点路由](src/server/agent.rs) · [Agent 模块](src/agent/) · [命令入口](src/bin/cli.rs) |
| 更新与 Android 原生接入 | [更新](src/updater.rs) · [Android Rust 接口](src/android/) · [Kotlin 插件](android/) |

## 修改时核对

- 同时持有对端记录和消息通道的锁时，按 `peers` → `peer_channels` 的顺序获取。[对端会话](src/runtime/peers.rs)
- 改动持久化数据或接收临时文件时，一并核对启动恢复和失败清理。[配置](src/runtime/config.rs) · [剪贴板存储](src/runtime/history.rs) · [临时文件登记](src/runtime/transfer.rs) · [启动流程](src/runtime/mod.rs)
- 网页和 Agent 共用节点持久化的 CA。监听器启动或启用新地址时，签发进程内 HTTPS 证书。成对备份和恢复 `mobile-tls/ca.pem` 与 `mobile-tls/ca-key.pem` 可延续已分发的信任。私钥缺失时会重建 CA，浏览器和 Agent 需重新信任。不匹配的文件会阻止启动，恢复配对文件后可重启。[证书签发](src/mobile_tls.rs) · [监听器](src/listeners.rs)
- 启动时根据 `desktop-transfer-temp-files/` 中的逐文件标记回收未完成的桌面接收文件。升级时处理旧 `desktop-transfer-temp-files.json`，无法清理的记录转为标记。无法写入标记的记录仍保存在旧登记中，下次启动重试。损坏的旧登记保留供检查，节点仍可启动。[启动恢复](src/runtime/config.rs)

## 测试入口

[节点状态](src/runtime/tests.rs) · [HTTP 接口](src/server/tests.rs) · [SSH 会话](src/terminal/ssh/tests.rs) · [systemd 冒烟测试](tests/headless-smoke.mjs)
