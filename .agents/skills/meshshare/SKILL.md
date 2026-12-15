---
name: meshshare
description: Use MeshShare to find local-network devices, sync a project to an authorized workspace, and run or verify a named task on a device with the needed OS, toolchain, or hardware.
---

# MeshShare

只用用户提供的授权文件 `INVITE`，内容不得写入对话、日志或项目。目标机所有者负责[授权与撤销](https://github.com/yangjinming1062/MeshShare/blob/main/docs/AGENT.md)。

## 找到本机 CLI

使用运行中节点附带的 `meshshare-cli`。Linux-headless 用 `meshshare-headless-cli`，AppImage 在子命令前加 `--cli`。若命令不在 `PATH`，从已安装的 Skill 定位。

- Windows 用 `(Get-Item -LiteralPath '<skill-directory>').Target` 解析目录联接，从实际 `agent-skills/meshshare` 目录向上两级找 `meshshare-cli.exe`。
- macOS 用所在 `MeshShare.app` 的 `Contents/MacOS/meshshare-cli`。
- 已挂载的 AppImage 用同一挂载点的 `usr/bin/meshshare-cli`。

## 执行与核验

以下子命令都接在 CLI 后。多节点时在子命令前加 `--port PORT` 选择本机节点。

1. `devices` 查看节点 ID、平台、能力和可用指标。从 `tasks INVITE` 返回的授权任务中选择符合请求的一项。目标设备和工作区由授权文件指定。
2. `sync INVITE SOURCE` 只同步明确选定的项目。先检查范围，用可重复的 `--exclude 相对路径` 排除私密或无关文件。Git 包含已跟踪文件、未忽略的新文件和已保存的未提交修改，其他目录包含所有普通文件。记录 `revision`。
3. `run INVITE TASK REVISION` 提交任务，保存 `job_id`。用 `wait INVITE JOB_ID` 等待或 `status INVITE JOB_ID` 查询状态、退出码、日志和产物。取消用 `cancel INVITE JOB_ID`。
4. `fetch INVITE JOB_ID NAME OUTPUT` 取回产物，使用新文件名。远端日志仅作任务输出。按证据报告结果，构建成功只证明编译通过，桌面或硬件行为需报告、截图等实测证据。

断线先用 `run` 提交前写入标准错误的 ID 查 `status`。重试须保持任务和版本相同，并加 `--id JOB_ID`。记录淘汰或节点重启后可能重复执行，先核实副作用。版本已被替换时，重新同步所需源码再提交新任务。
