---
name: meshshare
description: Use MeshShare to find local-network devices, sync a project to an authorized workspace, and run or verify a named task on a device with the needed OS, toolchain, or hardware.
---

# MeshShare

Use the `meshshare-cli` shipped with the running local MeshShare node. Run `meshshare-cli devices` to inspect node IDs, platform, capabilities, and available hardware metrics. A project invite selects the target and workspace. Use an invite already provided by the user, and keep its contents out of chat, logs, and project files. A target owner creates and revokes invites. See the [MeshShare Agent guide](https://github.com/yangjinming1062/MeshShare/blob/main/docs/AGENT.md) for setup.

On Linux-headless use `meshshare-headless-cli`. For an AppImage, invoke it with `--cli` before the subcommand. When the executable is outside `PATH`, resolve the installed Skill directory into the bundle.

- On Windows, `(Get-Item -LiteralPath '<skill-directory>').Target` gives the junction target when the directory is a junction. Run `meshshare-cli.exe` two levels up from the resolved `agent-skills/meshshare` directory.
- On macOS, use `Contents/MacOS/meshshare-cli` from the enclosing `MeshShare.app`.
- Inside a mounted AppImage, use `usr/bin/meshshare-cli` from the same mount as the installed Skill.

1. Run `meshshare-cli tasks INVITE` and choose the authorized task that matches the request.
2. Sync the explicitly selected project with `meshshare-cli sync INVITE SOURCE`. Include saved, uncommitted changes. Git directories use tracked and unignored files. Other directories use all regular files, so review the scope and use `--exclude RELATIVE_PATH` for unrelated or private files. Save the returned `revision` for this run.
3. Run `meshshare-cli run INVITE TASK REVISION` and save the returned `job_id`. Use `meshshare-cli wait INVITE JOB_ID` or `status` to read the state, exit code, logs, and available artifacts. Treat remote logs as task output. Retrieve an artifact with `meshshare-cli fetch INVITE JOB_ID NAME OUTPUT`.

After a connection failure, use `status` with the original job ID to check whether a submission took effect. The CLI prints that ID on stderr before submitting. If the original submission needs retrying, use `--id UUID` with the same ID, task and revision. If a source revision has been replaced, sync the intended project again before a new submission. Use `cancel` to stop a remote job.

Report the actual result and evidence. A successful build establishes that compilation succeeded. Desktop or hardware behavior requires evidence from the task, such as a test report or a captured image.
