# 节点协议

[HTTP 接口](../backend/src/server.rs)以 `/api/v1` 为前缀，[WebSocket](../backend/src/model.rs) 连接 `/api/v1/ws`。原生节点交换 `Hello`，通过[协议版本](../backend/protocol-version.json)校验才上线。界面读取 `info` 时也检查版本。部署条件见[网络与权限](ARCHITECTURE.md#网络与权限)。

## 目标与权限

- **管理请求**按节点 ID 和通告能力选择目标。用 `GET /api/v1/info` 核对地址，写入时以 `X-MeshShare-Target` 绑定 ID。地址变化或目标不符（421）时按原 ID 重新发现。重启 Linux-headless 服务必须带该头，响应中断先重连查状态。
- [设置](../backend/src/control.rs)每次 `PATCH` 一项。接收设置可同时传 `mode` 和 `default_path`，省略字段沿用现值。`default_path: null` 清除目录，自动接收须有有效目录。
- **文件**由持有节点解析绝对路径。远程浏览和按路径发送要求该节点开启远程文件访问。`/api/v1/outgoing` 仅限回环访问。
- [远程终端](../backend/src/terminal/ssh/)通过 HTTP 升级为 SSH，须来自非本机的原生节点，无 `Origin`，用 `X-MeshShare-Terminal-Target` 指定目标。双方核对当前节点连接通告的密钥指纹，退出原因随通道返回。

## 事件与剪贴板

[界面连接](../backend/src/server/socket.rs)用 `Ping` 订阅事件。收到 `ClipboardChanged` 后用 HTTP 读快照。事件积压导致遗漏时节点断开连接，界面重连后重读状态。

| 阶段 | 约定 |
| --- | --- |
| 传输 | 原生节点读写并行。支持 `clipboard.stream.v1` 时，大快照先发元数据和长度，再按文本、PNG Base64 顺序发[二进制块](../backend/src/server/socket/clipboard_stream.rs)，每块至多 64 KiB。允许穿插控制消息，校验完整后提交。停流时断开，重连补发当前快照 |
| 限额 | 不支持分块时用 JSON，超出单帧限制则跳过快照并保持连接。HTTP 限制编码后的 JSON 长度，另校验文本和 PNG 大小。系统剪贴板超限时记录原因，内容变化后再处理 |
| 存储 | 当前快照落盘后才发布。历史另存，失败向调用方报告。读取或恢复时区分条目不存在和载荷不可读。启动读取快照失败时记录原因并尝试从历史恢复 |

## 文件传输

接收目录须为可用的现有绝对目录。清单只列文件，使用 UTF-8 相对路径，省略空目录。拒绝路径穿越、符号链接和归一化后重名。WebSocket 清单须带 SHA-256，HTTP 建单可留空。接收方校验大小和已声明的摘要，缺失时计算回填。提交不覆盖已有文件。

| 场景 | 确认与恢复 |
| --- | --- |
| [节点直传](../backend/src/runtime/transfer.rs) | 准备超时取消并保留失败原因。建单响应丢失可按原 ID 和清单重提，返回已有进度。确认接收后，上传和报错均带当前 `retry_count`。单文件上传只返回进度，完整清单通过任务查询获取 |
| 重试与重连 | 暂时失败后重新验证同一接收节点的地址再续传。接收方手动重试递增 `retry_count`，保留已提交项。原生节点重连后发送方重发活动清单，接收方补发待协调状态 |
| [网页发送](../frontend/src/peers.ts) | HTTP 可直达对端。HTTPS 跨节点发送走同源代理，网页请求绑定接入节点，转发请求绑定接收节点 |
| [网页收件](../backend/src/runtime/mobile.rs) | 建单结果不明时按原接入节点、会话和任务 ID 补查，重复建单会被拒绝。默认下载只记为已提供，暂存期间可重试。指定目录写入并校验后才确认完成。确认失败先复验再补发，文件不可读可换目录重存 |
| [历史删除](../backend/src/runtime/transfer_history.rs) | 支持 `transfer.history.v1` 的配对节点按传输 ID 和重试代次同步删除。对端落盘后回执，仍可能生成该代历史时暂缓回执。未确认删除持久化并重发，重连补发 |

## Agent 工作区与任务

1. [鉴权](../backend/src/server/agent.rs)　桌面和 Linux-headless 声明 `agent.workspace.v2`。CLI 用授权文件中的 CA 和节点 ID 验证目标。工作区仅接受可信地址上无 `Origin` 的 HTTPS 请求，须带 `X-MeshShare-Target` 和工作区 Bearer 令牌。本机 HTTPS 端口查询也须绑定目标，限无 `Origin` 的回环请求。
2. [版本](../backend/src/agent/workspace.rs)　按相对路径排序，由路径、大小、摘要和可执行位计算版本。路径最多 4096 个 UTF-8 字节、128 个分量。新清单每个分量最多 255 字节，已存清单仍可读取和替换。
3. [同步](../backend/src/agent/cli/sync.rs)　按版本申请缺失列表，断线后可重查。每段先发 64 字节小写十六进制 SHA-256，再发清单声明长度的内容。逐段校验，同一工作区同一摘要串行写入并复用。提交前复核授权，提交成功才切换当前版本。
4. [执行](../backend/src/agent/job.rs)　新任务锁定当前版本，校验源码并创建独立副本。每个工作区一次一个任务。记录保留期间，同 ID、任务名和版本返回原任务，同 ID 不同参数冲突。
5. **清理**　正常结束、超时、取消、撤权或节点退出时清理进程组或 Windows Job Object。按启动时打开的副本目录句柄读取声明的产物，禁止通过链接越界。重启时清理未完成上传和已撤权工作区。
