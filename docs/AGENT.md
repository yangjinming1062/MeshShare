# Agent 使用指南

MeshShare 的桌面与 Linux-headless 节点可以承接编译、测试、渲染等项目任务。运行 `meshshare-cli devices` 查看当前节点、已连接设备及可用指标。CLI 通过项目授权确定任务落在哪台设备。

## 安装节点与 Skill

- CLI 随 MeshShare 桌面和 Linux-headless 节点一起安装、升级和卸载。先启动本机节点，再运行命令。Windows 的命令位于安装目录，macOS 位于 `MeshShare.app/Contents/MacOS/meshshare-cli`，Linux 桌面软件包提供系统命令 `meshshare-cli`。
- Linux-headless 安装包提供系统命令 `meshshare-headless-cli`，可直接用它执行下文中的 CLI 子命令。桌面版和 headless 版的命令路径各自归所属安装包管理。
- Linux AppImage 可直接运行 `./MeshShare.AppImage --cli devices`。其他 CLI 子命令也可接在 `--cli` 后。
- 安装包附带 [MeshShare Skill](../.agents/skills/meshshare/SKILL.md)。Windows 安装和桌面节点启动时会为当前账户建立通用入口 `~/.agents/skills/meshshare`。Linux 软件包在 `sudo` 安装时为调用账户注册，也会在常规登录时建立入口。
- 入口指向安装包内的同一份 Skill。升级后读取新版，卸载后包内文件随节点移除，已有的同名个人 Skill 会保留。使用自定义技能目录的 Agent 可通过 `meshshare-cli skill` 查到包内文件。[Agent Skills 发现规则](https://agentskills.io/client-implementation/adding-skills-support#where-to-scan)

## 在目标设备授权

打开目标节点，安装好本机工具链。创建一个本机任务配置文件，`program` 使用目标机上已存在的绝对路径，`args` 是固定参数数组。进程在对应源码副本中启动。`artifacts` 将必需产物名映射到工作区内的相对文件路径。进程退出码为 0 时，仍须产出全部必需产物。缺失或不可读的产物会在任务状态中逐项说明。以下为 Windows 目标端的配置示例。

```json
{
  "name": "Windows 项目验证",
  "tasks": {
    "verify": {
      "program": "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe",
      "args": ["-NoProfile", "-NonInteractive", "-File", "tools/verify.ps1"],
      "timeout_seconds": 900,
      "artifacts": { "report": "out/report.json", "screenshot": "out/window.png" }
    }
  }
}
```

将示例脚本和产物路径替换成项目实际用法。需要一起使用构建产物的编译与运行步骤可以放进同一个任务。任务以目标节点的账户权限运行，项目脚本及其依赖可在该权限下执行代码。运行桌面程序的任务需要目标桌面会话可用，截图或测试报告由项目任务生成。

在目标机执行下面的命令。目标机需要把授权文件通过可信的加密渠道交给获授权的设备。持有文件即可操作该工作区，请保存在用户私有目录。

```sh
meshshare-cli grant project.json /private/path/invite.json
```

Linux-headless 版由服务账户管理授权，从目标机使用 `sudo -u meshshare-headless meshshare-headless-cli --data-dir /var/lib/meshshare-headless grant …`，配置文件须对服务账户可读，输出目录须对该账户可写。安装在同一台机上的多个节点可用 `--port` 选择。撤销时在目标机运行 `meshshare-cli revoke WORKSPACE_ID`，无界面版同样使用服务账户和对应数据目录。

## 从 Agent 所在设备执行

```sh
meshshare-cli tasks /private/path/invite.json
meshshare-cli sync /private/path/invite.json ./project
meshshare-cli run /private/path/invite.json verify REVISION
meshshare-cli wait /private/path/invite.json JOB_ID
meshshare-cli fetch /private/path/invite.json JOB_ID report ./report.json
```

使用 `sync` 返回的 `revision` 和 `run` 返回的 `job_id`。Git 目录会同步已跟踪文件和未忽略的新文件，包含本地已保存的未提交改动，已删除的文件从下一份工作副本消失。稀疏检出时请先检出需要同步的文件，或用 `--exclude RELATIVE_PATH` 显式排除。同步逐项读取工作树，请在修改完成后开始同步。扫描检测到文件内容或元数据发生变动时会终止并指出路径，其中 Unix 检查包括可执行权限。其他目录会选择普通文件。可重复使用 `--exclude RELATIVE_PATH` 缩小同步范围，例如跳过依赖和构建缓存。工作区同步使用普通文件与跨平台相对路径。

从 Windows 同步 Git 工作树时，可执行位取自 Git 索引。需要在 Linux 或 macOS 上直接运行的脚本可用 `git update-index --chmod=+x PATH` 标记。

任务可用 `status` 查询和 `cancel` 取消。连接中断时按原任务 ID 查询，然后决定是否以同一个 `--id` 重新提交。任务日志保留尾部，截断标志随状态返回。产物下载需要一个尚未使用的本地文件名。任务记录和产物会随之后的任务淘汰或随目标节点重启清理，需保存的结果应及时取回。[恢复规则](PROTOCOL.md#agent-工作区与任务)
