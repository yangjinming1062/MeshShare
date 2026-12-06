# 维护导航

先读[项目维护规则](RULES.md)，再按问题选择入口：

| 要解决的问题 | 文档 |
| --- | --- |
| 项目有什么用，如何安装并连接？ | [项目首页](README.md) |
| 项目服务哪些使用场景，有什么目标和取舍？ | [产品设计](docs/DESIGN.md) |
| 谁拥有状态，数据如何流动，哪里需要授权？ | [架构](docs/ARCHITECTURE.md) |
| 协议与恢复约定是什么，接口定义在哪里？ | [节点协议](docs/PROTOCOL.md) |
| 如何启动、检查、发布和验收？ | [开发指南](docs/DEVELOPMENT.md) |
| 如何让 Agent 按设备能力运行项目任务？ | [Agent 使用指南](docs/AGENT.md) |
| 代码入口与模块约束在哪里？ | [Rust/Tauri 节点](backend/README.md) · [Svelte 客户端](frontend/README.md) |

改动前核对生产方、消费方与恢复路径。公开接口、持久化结构或文件生命周期变动时，同步所属文档与正式检查；临时验证代码不入库。
