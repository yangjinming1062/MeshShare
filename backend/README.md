# Rust 节点

[构建入口](Cargo.toml) · [Tauri](src/lib.rs) · [Linux-headless](src/headless.rs) · [CLI](src/bin/cli.rs)

| 职责 | 入口 |
| --- | --- |
| 连接 | [发现](src/discovery.rs) · [监听](src/listeners.rs) · [会话](src/runtime/peers.rs) |
| 协议 | [路由](src/server.rs) · [消息](src/server/socket.rs) · [类型](src/model.rs) · [设置](src/control.rs) |
| 远程执行 | [Agent](src/agent/) · [终端](src/terminal/) |
| 桌面 | [窗口与托盘](src/desktop/) · [指标](src/metrics.rs) · [悬浮条](src/monitor.rs) · [剪贴板](src/clipboard.rs) · [更新](src/updater.rs) |
| Android | [Rust 接口](src/android/) · [Kotlin 插件](android/) |
| systemd | [服务控制](src/headless_service/) · [打包](packaging/headless/) |

## 并发与恢复

- 同时持有对端与消息通道的锁时，先取 `peers` 再取 `peer_channels`。
- 桌面与无界面节点使用独立数据目录。修改存储时核对[启动恢复](src/runtime/mod.rs)、[剪贴板历史](src/runtime/history.rs)和[接收文件登记](src/runtime/transfer.rs)。
- [启动清理](src/runtime/config.rs)按 `desktop-transfer-temp-files/` 标记回收未完成的接收文件。若存在 `desktop-transfer-temp-files.json`，清理失败项转为标记，写标记失败则保留原记录下次重试。损坏的旧登记保留备查，不阻止启动。
- [HTTPS 证书](src/mobile_tls.rs)在启动或新增监听地址时签发，仅存内存。浏览器和 Agent 共用持久化 CA。成对备份和恢复 `mobile-tls/ca.pem` 与 `mobile-tls/ca-key.pem`。私钥丢失会重建 CA，浏览器和 Agent 须重新信任。文件不匹配会阻止启动，恢复配对文件后重启。

## 测试

[状态](src/runtime/tests.rs) · [路由](src/server/tests.rs) · [Agent](src/server/agent/tests.rs) · [SSH](src/terminal/ssh/tests.rs) · [systemd](tests/headless-smoke.mjs)
