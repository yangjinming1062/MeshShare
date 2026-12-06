use super::{workspace::Snapshot, Task, Workspace};
use anyhow::{ensure, Context, Result};
use cap_std::fs::{Dir, OpenOptions};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const LOG_LIMIT: usize = 256 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunRequest {
    pub(crate) job_id: Uuid,
    pub(crate) revision: String,
    pub(crate) task: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum JobState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct JobView {
    pub(crate) job_id: Uuid,
    task: String,
    revision: String,
    state: JobState,
    exit_code: Option<i32>,
    error: Option<String>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    artifacts: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    artifact_errors: BTreeMap<String, String>,
}

impl JobView {
    pub(crate) fn running(&self) -> bool {
        self.state == JobState::Running
    }

    pub(crate) fn succeeded(&self) -> bool {
        self.state == JobState::Succeeded
    }
}

struct JobStatus {
    state: JobState,
    exit_code: Option<i32>,
    error: Option<String>,
    artifacts: BTreeMap<String, u64>,
    artifact_errors: BTreeMap<String, String>,
}

#[derive(Default)]
struct Log {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl Log {
    fn push(&mut self, chunk: &[u8]) {
        let excess = (self.bytes.len() + chunk.len()).saturating_sub(LOG_LIMIT);
        if excess != 0 {
            self.bytes.drain(..excess);
            self.truncated = true;
        }
        self.bytes.extend(chunk);
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes.iter().copied().collect::<Vec<_>>()).into_owned()
    }
}

pub(crate) struct Job {
    pub(crate) id: Uuid,
    name: String,
    revision: String,
    task: Task,
    artifact_root: OnceLock<Dir>,
    directory: tempfile::TempDir,
    pub(crate) cancel: CancellationToken,
    status: Mutex<JobStatus>,
    stdout: Mutex<Log>,
    stderr: Mutex<Log>,
}

impl Job {
    pub(crate) fn new(
        request: RunRequest,
        task: Task,
        directory: tempfile::TempDir,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            id: request.job_id,
            name: request.task,
            revision: request.revision,
            task,
            artifact_root: OnceLock::new(),
            directory,
            cancel,
            status: Mutex::new(JobStatus {
                state: JobState::Running,
                exit_code: None,
                error: None,
                artifacts: BTreeMap::new(),
                artifact_errors: BTreeMap::new(),
            }),
            stdout: Mutex::default(),
            stderr: Mutex::default(),
        }
    }

    pub(crate) fn matches(&self, request: &RunRequest) -> bool {
        self.name == request.task && self.revision == request.revision
    }

    pub(crate) fn running(&self) -> bool {
        self.status.lock().state == JobState::Running
    }

    pub(crate) fn view(&self) -> JobView {
        let status = self.status.lock();
        let stdout = self.stdout.lock();
        let stderr = self.stderr.lock();
        JobView {
            job_id: self.id,
            task: self.name.clone(),
            revision: self.revision.clone(),
            state: status.state,
            exit_code: status.exit_code,
            error: status.error.clone(),
            stdout: stdout.text(),
            stderr: stderr.text(),
            stdout_truncated: stdout.truncated,
            stderr_truncated: stderr.truncated,
            artifacts: status.artifacts.clone(),
            artifact_errors: status.artifact_errors.clone(),
        }
    }

    fn source(&self) -> PathBuf {
        self.directory.path().join("source")
    }

    pub(crate) fn artifact(&self, name: &str) -> Option<(File, u64)> {
        if !self.status.lock().artifacts.contains_key(name) {
            return None;
        }
        self.open_artifact(self.task.artifacts.get(name)?).ok()
    }

    fn open_artifact(&self, relative: &str) -> Result<(File, u64)> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = self
            .artifact_root
            .get()
            .context("任务工作副本不可用")?
            .open_with(relative, &options)
            .with_context(|| format!("无法打开产物 {relative}"))?;
        let metadata = file.metadata()?;
        ensure!(metadata.is_file(), "产物 {relative} 不是普通文件");
        Ok((file.into_std(), metadata.len()))
    }

    pub(crate) async fn execute(
        self: Arc<Self>,
        workspace: Arc<Workspace>,
        snapshot: Arc<Snapshot>,
    ) {
        let execution = self.execute_inner(workspace.clone(), snapshot);
        tokio::pin!(execution);
        let mut timed_out = false;
        let result = tokio::select! {
            result = &mut execution => result,
            _ = workspace.revoked() => {
                self.cancel.cancel();
                execution.await
            }
            _ = tokio::time::sleep(Duration::from_secs(self.task.timeout_seconds)) => {
                timed_out = true;
                self.cancel.cancel();
                execution.await
            }
        };
        let mut artifacts = BTreeMap::new();
        let mut artifact_errors = BTreeMap::new();
        for (name, relative) in &self.task.artifacts {
            match self.open_artifact(relative) {
                Ok((_, size)) => {
                    artifacts.insert(name.clone(), size);
                }
                Err(error) => {
                    artifact_errors.insert(name.clone(), format!("{error:#}"));
                }
            }
        }
        let mut status = self.status.lock();
        status.artifacts = artifacts;
        status.artifact_errors = artifact_errors;
        status.state = if timed_out {
            JobState::TimedOut
        } else if self.cancel.is_cancelled() {
            JobState::Cancelled
        } else {
            match result {
                Ok(code) if code.success() && status.artifact_errors.is_empty() => {
                    JobState::Succeeded
                }
                _ => JobState::Failed,
            }
        };
        match result {
            Ok(code) => {
                status.exit_code = code.code();
                if code.success() && status.state == JobState::Failed {
                    let missing = status.artifact_errors.keys().cloned().collect::<Vec<_>>();
                    status.error = Some(format!("缺少或无法读取必需产物：{}", missing.join("、")));
                }
            }
            Err(error) if status.state == JobState::Failed => {
                status.error = Some(format!("{error:#}"));
            }
            Err(_) => {}
        }
    }

    async fn execute_inner(
        self: &Arc<Self>,
        workspace: Arc<Workspace>,
        snapshot: Arc<Snapshot>,
    ) -> Result<ExitStatus> {
        let source = self.source();
        let executor = self.clone();
        tokio::task::spawn_blocking(move || {
            let source = executor.source();
            snapshot.materialize(&workspace, &source, &executor.cancel)?;
            // 任务启动前打开工作副本，后续按这个目录句柄约束产物读取。
            let root = Dir::open_ambient_dir(source, cap_std::ambient_authority())?;
            executor.artifact_root.get_or_init(|| root);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        ensure!(!self.cancel.is_cancelled(), "任务已取消");
        self.run_process(&source).await
    }

    async fn run_process(self: &Arc<Self>, source: &Path) -> Result<ExitStatus> {
        let mut command = task_command(&self.task)?;
        let mut child = command
            .current_dir(source)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("无法启动目标机任务")?;
        #[cfg(unix)]
        let process_group = ProcessGroup(child.id().context("无法获取任务进程号")? as libc::pid_t);
        #[cfg(windows)]
        let process_job = {
            use tokio::io::AsyncWriteExt;
            let job = crate::windows::process::kill_on_close_job(
                child.raw_handle().context("无法获取任务进程句柄")?,
            )?;
            child
                .stdin
                .take()
                .context("任务启动管道不可用")?
                .write_all(&[1])
                .await?;
            job
        };
        let stdout = child.stdout.take().context("任务标准输出管道不可用")?;
        let stderr = child.stderr.take().context("任务标准错误管道不可用")?;
        let readers = async {
            let stdout = capture(stdout, &self.stdout);
            let stderr = capture(stderr, &self.stderr);
            tokio::try_join!(stdout, stderr)?;
            Ok::<_, std::io::Error>(())
        };
        tokio::pin!(readers);
        let mut readers_active = true;
        let result = {
            #[cfg(unix)]
            let exit = process_group.wait_for_leader_exit();
            #[cfg(windows)]
            let exit = async { child.wait().await.map(|_| ()) };
            tokio::pin!(exit);
            loop {
                tokio::select! {
                    biased;
                    _ = self.cancel.cancelled() => break Ok(()),
                    result = &mut exit => break result,
                    result = &mut readers, if readers_active => {
                        readers_active = false;
                        if result.is_err() {
                            break result;
                        }
                    }
                }
            }
        };
        #[cfg(unix)]
        drop(process_group);
        #[cfg(windows)]
        drop(process_job);
        if self.cancel.is_cancelled() || result.is_err() {
            let _ = child.start_kill();
        }
        let code = child.wait().await?;
        result?;
        if !readers_active {
            return Ok(code);
        }
        match tokio::time::timeout(Duration::from_secs(2), readers).await {
            Ok(result) => result?,
            Err(_) => {
                // 后台子进程继承管道时，主进程退出仍能结束输出收集。
                self.stdout.lock().truncated = true;
                self.stderr.lock().truncated = true;
            }
        }
        Ok(code)
    }
}

async fn capture(mut stream: impl AsyncRead + Unpin, output: &Mutex<Log>) -> io::Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        let count = stream.read(&mut buffer).await?;
        if count == 0 {
            return Ok(());
        }
        output.lock().push(&buffer[..count]);
    }
}

#[cfg(unix)]
struct ProcessGroup(libc::pid_t);

#[cfg(unix)]
impl ProcessGroup {
    async fn wait_for_leader_exit(&self) -> io::Result<()> {
        use tokio::signal::unix::{signal, SignalKind};

        let mut child_exit = signal(SignalKind::child())?;
        loop {
            let exited = {
                // 先观察退出，清理进程组之后才回收组长，避免进程组号被重用。
                let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        self.0 as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
                    )
                };
                if result == 0 {
                    unsafe { info.si_pid() == self.0 }
                } else {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error);
                }
            };
            if exited {
                return Ok(());
            }
            if child_exit.recv().await.is_none() {
                return Err(io::Error::other("任务进程退出信号监听已停止"));
            }
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

#[cfg(unix)]
fn task_command(task: &Task) -> Result<Command> {
    let mut command = Command::new(&task.program);
    command
        .args(&task.args)
        .stdin(Stdio::null())
        .process_group(0);
    Ok(command)
}

#[cfg(windows)]
const CHILD_COMMAND: &str = "--meshshare-agent-job-child";

#[cfg(windows)]
fn task_command(task: &Task) -> Result<Command> {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let executable = std::env::current_exe()?;
    #[cfg(test)]
    let mut command = test_task_command(&executable, task)?;
    #[cfg(not(test))]
    let mut command = windows_child_command(&executable, task);
    command
        .stdin(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

#[cfg(windows)]
fn windows_child_command(executable: &Path, task: &Task) -> Command {
    let mut command = Command::new(executable);
    command
        .arg(CHILD_COMMAND)
        .arg(&task.program)
        .args(&task.args);
    command
}

#[cfg(windows)]
pub fn run_windows_job_child() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(CHILD_COMMAND)) {
        return;
    }
    let Some(program) = args.next() else {
        std::process::exit(1);
    };
    windows_job_child(Path::new(&program), args);
}

#[cfg(windows)]
fn windows_job_child(program: &Path, args: impl IntoIterator<Item: AsRef<std::ffi::OsStr>>) -> ! {
    use std::io::Read;

    // 父进程分配 Job Object 后才放行，任务无法在被纳入进程树之前创建子进程。
    let result = (|| -> Result<ExitStatus> {
        let mut ready = [0];
        std::io::stdin().read_exact(&mut ready)?;
        ensure!(ready == [1], "任务启动已取消");
        Ok(std::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .status()?)
    })();
    let status = match result {
        Ok(code) => code.code().unwrap_or(1),
        Err(error) => {
            eprintln!("启动任务失败：{error:#}");
            1
        }
    };
    std::process::exit(status);
}

#[cfg(all(test, windows))]
const TEST_TASK: &str = "MESHSHARE_AGENT_TEST_TASK";

#[cfg(all(test, windows))]
fn test_task_command(executable: &Path, task: &Task) -> Result<Command> {
    if let Some(cli) = std::env::var_os("MESHSHARE_AGENT_TEST_CLI") {
        return Ok(windows_child_command(Path::new(&cli), task));
    }
    let mut command = Command::new(executable);
    command
        .args(["--exact", "agent::job::agent_job_test_child", "--nocapture"])
        .env(TEST_TASK, serde_json::to_string(task)?);
    Ok(command)
}

#[cfg(all(test, windows))]
#[test]
fn agent_job_test_child() {
    if let Ok(task) = std::env::var(TEST_TASK) {
        let task: Task = serde_json::from_str(&task).unwrap();
        windows_job_child(&task.program, &task.args);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    fn job(args: Vec<String>) -> Job {
        Job::new(
            RunRequest {
                job_id: Uuid::new_v4(),
                revision: String::new(),
                task: "verify".into(),
            },
            Task {
                program: "/bin/sh".into(),
                args,
                timeout_seconds: 5,
                artifacts: BTreeMap::new(),
            },
            tempfile::tempdir().unwrap(),
            CancellationToken::new(),
        )
    }

    #[test]
    fn artifact_opens_relative_to_the_original_source_directory() {
        let job = job(Vec::new());
        let source = job.source();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(&source).unwrap();
        fs::write(source.join("report"), b"original").unwrap();
        fs::write(outside.path().join("report"), b"outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), source.join("outside")).unwrap();
        job.artifact_root
            .get_or_init(|| Dir::open_ambient_dir(&source, cap_std::ambient_authority()).unwrap());
        assert!(job.open_artifact("outside/report").is_err());

        fs::rename(&source, source.with_extension("original")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &source).unwrap();
        let (file, size) = job.open_artifact("report").unwrap();
        let contents = io::read_to_string(file).unwrap();
        assert_eq!(contents, "original");
        assert_eq!(size, contents.len() as u64);
    }

    #[tokio::test]
    async fn leader_exit_stops_background_processes_even_after_logs_close() {
        let script = "(sleep 1; printf late > leftover) </dev/null >/dev/null 2>&1 & exit 0";
        let job = Arc::new(job(vec!["-c".into(), script.into()]));
        let source = job.source();
        fs::create_dir(&source).unwrap();
        let status = tokio::time::timeout(Duration::from_secs(5), job.run_process(&source))
            .await
            .unwrap()
            .unwrap();
        assert!(status.success());
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(!source.join("leftover").exists());
    }
}
