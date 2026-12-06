# MeshShare 节点协议

HTTP 和 WebSocket 接口使用 `/api/v1`。原生节点交换 `Hello` 时核对[节点协议版本](../backend/protocol-version.json)，版本一致才能互连。网页和桌面界面读取节点信息时也检查版本。连接方式与权限边界见[节点架构](ARCHITECTURE.md)。

## 接口索引

| 要查什么 | 源码入口 |
| --- | --- |
| HTTP 路径、参数与返回值 | [路由和处理函数](../backend/src/server.rs) · [设置类型](../backend/src/control.rs) |
| WebSocket 握手、消息与重连同步 | [消息类型](../backend/src/model.rs) · [连接和消息处理](../backend/src/server/socket.rs) |
| 直传、发送准备、网页会话 | [直传状态](../backend/src/runtime/transfer.rs) · [发送准备](../backend/src/runtime/outgoing.rs) · [网页会话](../backend/src/runtime/mobile.rs) |
| 网页和原生界面的 HTTP 调用 | [API 封装](../frontend/src/api.ts) · [节点地址选择](../frontend/src/peers.ts) · [上传和续传](../frontend/src/upload.ts) · [网页保存](../frontend/src/mobileSave.ts) |
| 远程终端 | [SSH 升级与通道约定](../backend/src/terminal/ssh.rs) · [发起端](../backend/src/terminal/ssh/client.rs) · [接收端](../backend/src/terminal/ssh/server.rs) |
| Agent 工作区与任务 | [路由和鉴权](../backend/src/server/agent.rs) · [CLI](../backend/src/agent/cli.rs) |

## 身份与权限

- 以节点 ID 选择管理目标。写入前用 `GET /api/v1/info` 核对候选地址，再用 `X-MeshShare-Target` 绑定目标。地址变更或返回目标不匹配（421）时，按同一节点 ID 重新发现。服务重启必须带此请求头，响应中断时先重连确认状态。
- 按目标节点通告的能力开放操作。远程文件浏览和按路径发送还要求目标节点开启远程文件访问，绝对路径由持有文件的节点解析。本机发送准备接口 `/api/v1/outgoing` 限回环访问。
- 网页收件沿用接入节点和原会话。HTTPS 网页向其他节点发送时，经接入节点同源代理转发。网页请求绑定接入节点，转发请求绑定最终接收节点。
- 远程终端通过 HTTP 升级进入 SSH，双方用当前原生节点连接通告的指纹验证密钥。节点连接断开后需重新打开终端会话。

## 事件与恢复

- 界面连接用 `Ping` 订阅节点事件。收到剪贴板变化通知时，通过 HTTP 读取快照。重连时重新查询目标节点状态。
- 节点直传由接收方确认进度。建单响应丢失时，用原 ID 和同一清单重提即可查询现有进度。确认接收后按当前 `retry_count` 上传和报告失败。接收方手动重试会开启新代次，已提交项目继续有效。
- 网页选择目录时，文件在本地写入并校验后再确认完成。确认失败可补发。浏览器默认下载由节点在提供完整响应内容时确认，会话内仍可重新下载暂存的文件。会话到期后，接入节点回收暂存内容。

## 传输安全约束

接收目录须是接收节点可用的现有绝对目录。清单须使用接收目录内的相对路径，路径穿越、符号链接和归一化后重复的路径会被拒绝。接收方校验大小和摘要后提交文件，保留已有文件。[清单与文件写入](../backend/src/server.rs)

## Agent 工作区与任务

- 桌面和 Linux-headless 节点声明 `agent.workspace.v1`。CLI 以节点 ID 和授权文件中的 CA 验证目标。工作区路由仅接收原生 HTTPS 请求并校验工作区凭据。访问本机工作区时，CLI 从仅对本机原生请求开放的查询接口获取回环 HTTPS 端口。
- 源码清单按相对路径排序，以路径、大小、文件摘要和可执行位生成版本。目标节点只请求缺失的内容，校验通过并收齐后提交清单。同一版本可重新同步，继续利用已校验的文件。每个授权工作区只保留一个当前版本，可见源码以该清单为准。
- 提交任务时绑定当前版本和调用方生成的任务 ID。目标节点从源码清单创建独立工作副本，同一工作区一次运行一个任务。任务记录保留期间，相同任务 ID、版本和任务名的请求返回原结果。目标节点继续执行已受理的任务，直到程序结束、任务超时、收到取消请求、授权被撤销或节点退出。节点重启后可继续使用已提交的源码版本，任务和运行目录会清理。
- 任务终结时清理所属进程组或 Windows Job Object。节点从任务启动时打开的工作副本目录读取配置的产物，链接无法把读取范围移到目录外。

## 验证入口

- [节点路由与协议测试](../backend/src/server/tests.rs) · [状态与恢复测试](../backend/src/runtime/tests.rs) · [SSH 联通测试](../backend/src/terminal/ssh/tests.rs)
- [客户端请求测试](../frontend/tests/api.test.ts) · [上传续传测试](../frontend/tests/upload.test.ts) · [网页保存测试](../frontend/tests/mobileSave.test.ts)
