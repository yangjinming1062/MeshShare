# Svelte 客户端

[启动](src/main.ts) · [主界面与事件协调](src/App.svelte) · [Android 和临时网页](src/components/MobileApp.svelte) · [Windows、macOS 悬浮条](src/components/Monitor.svelte)

## 界面状态

- [节点请求](src/api.ts)绑定发起时的[目标](src/peers.ts)和界面会话。切换目标后丢弃旧设置和目录响应，后台上传继续跟踪原节点。[接口类型](src/types.ts)
- [本机桌面](src/snapshotRead.ts)靠推送更新指标，空闲时低频补读。推送异常、打开设置或「浏览器访问」时恢复常规频率。隐藏到托盘后暂停例行补读，继续检查活动传输。窗口重显或推送重连立即补读。
- [剪贴板](src/components/ClipboardPanel.svelte)与[历史](src/components/ClipboardHistoryDialog.svelte)分别合并读取、检测停流。发布、恢复或刷新不能覆盖后续草稿。清空后只接受新发起的历史请求结果。切换条目或节点时取消旧详情流。
- [终端标签](src/components/TerminalWorkspace.svelte)与[会话](src/terminal.ts)分开管理。升级 xterm 时核对 [Vite 的 CSP 补丁](vite.config.ts)，在安装包中验证[真彩色渲染](src/terminalRenderer.ts)。

## 文件传输

[选择与拖放](src/drop.ts)共用发送入口。接收响应丢失时先查原任务，避免重复确认。

| 环节 | 界面处理 |
| --- | --- |
| 节点接管 | 准备记录消失后，须确认源节点已登记同一出站任务。[合并进度](src/transferProgress.ts)时沿用已有清单，缺失则查详情，重连再读完整快照 |
| [浏览器上传](src/upload.ts) | 保留源文件，按接收方重试代次上传。每批验证地址，每个请求绑定目标。换址跳过已确认项。只剩失败通知待确认时，仅补发通知 |
| 网页收件建单 | 结果不明时保留源文件，按原会话和任务逐渐延长补查间隔。隐藏到托盘或切换目标后继续 |
| [网页目录保存](src/mobileSave.ts) | 分任务跟踪正在写入和待确认的文件，补发确认前重新校验本地文件 |

[npm 脚本](package.json) · [单元测试](tests/)
