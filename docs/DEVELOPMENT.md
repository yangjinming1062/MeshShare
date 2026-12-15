# 开发指南

## 环境

准备 Git、Node.js 和 Rust stable。桌面开发还需 [Tauri 系统依赖](https://v2.tauri.app/start/prerequisites/#system-dependencies)。Node.js 版本、Linux 依赖和各平台检查见 [CI](../.github/workflows/ci.yml)，最低 Rust 版本见 [Cargo 清单](../backend/Cargo.toml)。

在仓库根目录安装依赖，生成 Tauri 所需的 `frontend/dist`。

```sh
npm --prefix frontend ci
npm --prefix frontend run build
```

## 启动与构建

### 桌面

- 启动开发环境用 `npm --prefix backend run tauri -- dev -- --locked`。更新节点提供的网页后，重新构建前端、重启调试节点并刷新网页。
- 构建调试程序用 `npm --prefix backend run tauri -- build --debug --no-bundle -- --locked`。

### Android

安装 Python 3 和 [Android 工具链](../.github/actions/setup-android/action.yml)，设置 `JAVA_HOME`、`ANDROID_HOME`、`NDK_HOME`。初始化后用[准备脚本](../.github/scripts/prepare_android_project.py)写入插件、权限和资源。

```sh
rustup target add aarch64-linux-android
npm --prefix backend run tauri -- android init --ci --skip-targets-install
python3 .github/scripts/prepare_android_project.py
npm --prefix backend run tauri -- android dev
```

构建 arm64 调试 APK 时，最后一行改用 `npm --prefix backend run tauri -- android build --debug --apk --target aarch64`。

### Linux-headless

使用 CI 的 `headless` 环境，节点、CLI 与 [DEB](../backend/packaging/headless/build-deb.sh) 版本须一致。

```sh
version=0.0.0
MESHSHARE_VERSION="$version" cargo build --manifest-path backend/Cargo.toml --locked --release --no-default-features --features headless --bins
backend/packaging/headless/build-deb.sh "$version" backend/target/release/meshshare-headless dist/headless
```

## 检查与验收

按改动范围执行。前端构建命令见[环境](#环境)。

```sh
npm --prefix frontend run check
npm --prefix frontend test
cargo fmt --manifest-path backend/Cargo.toml --all -- --check
cargo clippy --manifest-path backend/Cargo.toml --all-targets --all-features --locked -- -D warnings
cargo test --manifest-path backend/Cargo.toml --all-features --locked
```

- **安装包**　在受影响平台检查安装、首次运行、升级和卸载。跨设备验证传输、断线恢复与授权，按需验证托盘、悬浮条、终端和 Android 权限。
- **Agent**　按 CI 的 `rust-tests` 另跑 `installed_cli_synchronizes`。检查 CLI 和 Skill 随包安装、更新和移除，发现链接可用且保留同名个人技能。在两个节点间[授权临时项目](AGENT.md)，连跑两版源码，核对增量上传、退出码、日志和产物，确认撤权后拒绝访问。图形任务留存截图。
- **Linux-headless**　首启会检查更新，[冒烟测试](../backend/tests/headless-smoke.mjs)会写样例数据。按 CI 的 `headless` 任务，在一次性 Linux 环境先隔离网络，再验证安装、重装、卸载与 systemd 状态。
- **Android**　按 CI 的 `android` 任务测试准备脚本并构建 APK。

### 专项测试

在 `backend/` 按需运行 `cargo test --locked --lib 构建参数 测试名 -- --ignored --nocapture`。从下表选一行替换构建参数和测试名，运行前导出所需环境变量。

| 测试名 | 构建参数 | 输入 |
| --- | --- | --- |
| `large_mixed_clipboard_reaches_both_websocket_endpoints` | `--all-features` | 内置接近上限的双向剪贴板数据 |
| `outgoing_real_source_tree` | `--no-default-features --features headless --release` | `MESHSHARE_OUTGOING_BENCH_REVISION` 指定读取 `frontend/src` 的提交 |
| `workspace_sync_benchmark` | `--no-default-features --features node-cli` | `MESHSHARE_AGENT_BENCH_SOURCE` 指向干净工作树绝对路径，读取全部已跟踪文件 |
| `thumbnail_measure_real_png` | `--no-default-features --features headless --release` | `MESHSHARE_BENCH_PNG` 指向同一 PNG 的绝对路径，`MESHSHARE_BENCH_THUMBNAIL` 分别设 `full` 和 `sample` |

跨版本比较须固定设备、输入和构建配置。若独立对照工作树缺少发送准备或 Agent 基准，在待测仓库根目录执行 `node backend/tests/backport-benchmarks.mjs 对照工作树路径`。[脚本](../backend/tests/backport-benchmarks.mjs)会修改对照树，相关文件须无改动。测缩略图峰值内存时，直接运行测试二进制，每次测一种算法。

## 发布

1. 按[工作流](../.github/workflows/release.yml)配置签名和模型。提交摘要会发给模型生成发布说明。桌面与 Linux-headless 自动更新须信任[签名公钥](../backend/tauri.conf.json)，公钥不符须手动安装。Android 覆盖安装须沿用发布证书。
2. 验收通过后推送 `vMAJOR.MINOR.PATCH` 标签。工作流附加[下载指南](../.github/release-download-guide.md)，校验安装包与更新清单，发布并设为 Latest。同标签可重跑以续发草稿，源码变更须用新标签。

[图标源文件](../frontend/public/meshshare.svg) · [首页截图](../.github/assets/screenshots/)
