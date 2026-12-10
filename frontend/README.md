# Svelte 客户端

本模块提供桌面和 Android 界面、临时共享网页及桌面悬浮条的 Web 界面。

## 代码入口

| 修改内容 | 入口 |
| --- | --- |
| 主界面、目标切换与事件协调 | [入口](src/main.ts) · [主界面](src/App.svelte) |
| 节点通信 | [请求](src/api.ts) · [对端地址](src/peers.ts) · [数据类型](src/types.ts) |
| Android 与临时共享网页 | [移动布局](src/components/MobileApp.svelte) · [网页目录保存](src/mobileSave.ts) |
| 文件收集、上传与进度 | [文件收集](src/drop.ts) · [上传](src/upload.ts) · [进度](src/transferProgress.ts) |
| 剪贴板与历史 | [剪贴板面板](src/components/ClipboardPanel.svelte) · [历史对话框](src/components/ClipboardHistoryDialog.svelte) · [搜索](src/clipboardSearch.ts) |
| 终端 | [标签页](src/components/TerminalWorkspace.svelte) · [会话](src/terminal.ts) · [渲染](src/terminalRenderer.ts) |
| Windows、macOS 悬浮条 | [独立页面](monitor.html) · [界面](src/components/Monitor.svelte) |

## 状态与恢复

- 远程设置和目录操作绑定发起时的节点与界面会话。切换管理目标后丢弃旧响应，后台上传继续跟踪原节点。
- 文件选择和拖放共用发送入口。原生节点接管可持续后台发送的源文件，浏览器持有选中的文件并跟踪接收方的重试代次。
- 原生传输的进度事件可省略清单。已有清单随进度合并，缺失时读对应任务详情，重连后重新读取完整快照。未收到接收确认时，先读取原任务状态，避免自动重发接收请求。
- 快照刷新共用读调度，剪贴板发布、恢复与快照刷新都保留随后编辑的草稿。清空历史后仅应用新发起的历史读取结果。[读调度](src/snapshotRead.ts)
- 网页目录保存按传输任务记录正在保存的内容和待确认的文件。节点未及时确认时，下次先重新校验本地文件，再补发确认。
- 升级 xterm 时核对 CSP 补丁，并在安装包中验证真彩色渲染。[Vite 配置](vite.config.ts)

## 检查入口

[npm 脚本](package.json) · [单元测试](tests/)
