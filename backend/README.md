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

## 测试入口

[节点状态](src/runtime/tests.rs) · [HTTP 接口](src/server/tests.rs) · [SSH 会话](src/terminal/ssh/tests.rs) · [systemd 冒烟测试](tests/headless-smoke.mjs)
