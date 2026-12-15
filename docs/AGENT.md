# 用 Agent 在其他设备运行任务

两端均需运行桌面或 Linux-headless 节点。**授权文件指定目标设备和工作区。**

## CLI 与 Skill

| 安装方式 | 命令 |
| --- | --- |
| Windows | 安装目录下的 `meshshare-cli.exe` |
| macOS | `MeshShare.app/Contents/MacOS/meshshare-cli` |
| Linux 桌面包 / Linux-headless | `meshshare-cli` / `meshshare-headless-cli` |
| AppImage | 在实际文件名后加 `--cli`，再接子命令 |

下文以 `meshshare-cli` 为例。用 `meshshare-cli devices` 查看设备和能力。多节点时在子命令前加 `--port PORT` 选择本机节点。

[Skill](../.agents/skills/meshshare/SKILL.md) 随包更新。桌面启动、Windows 安装、Linux 登录或通过 `sudo` 安装时会尝试建立 `~/.agents/skills/meshshare` 链接，保留同名个人 Skill。`meshshare-cli skill` 可刷新链接并显示包内路径。

## 在目标设备授权

**只授权可信项目。** 脚本和依赖以节点账户权限运行。先安装工具链。每次任务使用独立源码副本，需共享产物的步骤放在同一任务。图形测试需桌面会话，截图由任务生成。

将任务写入 `project.json`。以下示例在 Linux 或 macOS 检查 `README.md` 非空并输出系统名称。

```json
{
  "name": "项目检查",
  "tasks": {
    "verify": {
      "program": "/bin/sh",
      "args": ["-c", "test -s README.md && uname -s > system.txt"],
      "timeout_seconds": 60,
      "artifacts": { "report": "system.txt" }
    }
  }
}
```

`program` 须为目标机已有程序的绝对路径，`args` 固定。成功要求退出码为零且 `artifacts` 中所有相对路径均为可读文件，产物错误见 `artifact_errors`。

1. 运行 `meshshare-cli grant project.json INVITE`，记下 `workspace_id`。将 `INVITE` 换成项目外私有目录中尚不存在的文件路径。
2. 通过可信加密渠道交付授权文件。持有者即可操作该工作区。
3. 需撤销时在目标机运行 `meshshare-cli revoke WORKSPACE_ID`。

Linux-headless 的 `grant` 和 `revoke` 使用 `sudo -u meshshare-headless meshshare-headless-cli --data-dir /var/lib/meshshare-headless` 作为命令前缀。服务账户须能读取配置并写入授权文件目录。

## 在发起设备执行

将 `INVITE` 和 `./project` 换成本机授权文件和项目路径。逐步填入 `sync` 返回的 `revision` 和 `run` 返回的 `job_id`。

```sh
meshshare-cli tasks INVITE
meshshare-cli sync INVITE ./project
meshshare-cli run INVITE verify REVISION
meshshare-cli wait INVITE JOB_ID
meshshare-cli fetch INVITE JOB_ID report ./report.txt
```

- **同步范围**　Git 目录取已跟踪文件和未忽略的新文件，含已保存的未提交修改，跳过已删除项。其他目录递归扫描。仅支持普通文件和跨平台相对路径。可多次用 `--exclude 相对路径` 排除私密文件、链接和缓存。稀疏检出缺失项须检出或排除。扫描时若文件变化导致中断，停止编辑后重试。
- **可执行位**　Unix 读文件权限，Windows 读 Git 索引，可用 `git update-index --chmod=+x PATH` 标记。
- **结果**　任务失败时 `wait` 返回非零退出码。日志保留尾部并标记截断。用新文件名及时下载产物，避免记录被后续任务淘汰或重启清除。
- **断线**　`run` 提交前会把 ID 写入标准错误。先用 `meshshare-cli status INVITE JOB_ID` 查询。重试原请求时追加 `--id JOB_ID`。记录失效后可能重复执行，先核实副作用。取消用 `meshshare-cli cancel INVITE JOB_ID`。
