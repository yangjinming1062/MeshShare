# MeshShare 开发指南

## 环境准备

- 使用 Git、Node.js 和 Rust stable。Node.js 版本见 [CI 检查](../.github/workflows/ci.yml)，Rust 最低版本见 [Cargo 配置](../backend/Cargo.toml)。
- 桌面需安装系统依赖。[Tauri 环境要求](https://v2.tauri.app/start/prerequisites/#system-dependencies) · [Linux 安装命令](../.github/workflows/ci.yml)

以下命令从仓库根目录运行。先安装依赖。

```sh
npm --prefix frontend ci
```

## 启动与构建

### 桌面

| 操作 | 命令 |
| --- | --- |
| 启动开发环境 | `npm --prefix backend run tauri -- dev -- --locked` |
| 构建调试程序 | `npm --prefix backend run tauri -- build --debug --no-bundle -- --locked` |
| 更新节点提供的网页 | `npm --prefix frontend run build`，重启调试节点后刷新网页 |

### Android

安装 Python 3、JDK、SDK 和 NDK，设置 `JAVA_HOME`、`ANDROID_HOME` 和 `NDK_HOME`。[工具链版本](../.github/actions/setup-android/action.yml)

```sh
rustup target add aarch64-linux-android
npm --prefix backend run tauri -- android init --ci --skip-targets-install
python3 .github/scripts/prepare_android_project.py
npm --prefix backend run tauri -- android dev
```

构建 arm64 调试 APK 用 `npm --prefix backend run tauri -- android build --debug --apk --target aarch64`。准备脚本将原生插件、权限和应用资源写入生成的项目。[原生插件](../backend/android/) · [准备脚本](../.github/scripts/prepare_android_project.py)

### Linux-headless

在 CI 的 `headless` 任务所用环境生成本地测试包。[CI 检查](../.github/workflows/ci.yml) · [DEB 脚本](../backend/packaging/headless/build-deb.sh)

```sh
version=0.0.0
npm --prefix frontend run build
MESHSHARE_VERSION="$version" cargo build --manifest-path backend/Cargo.toml \
  --locked --release --no-default-features --features headless --bins
backend/packaging/headless/build-deb.sh "$version" backend/target/release/meshshare-headless dist/headless
```

## 检查与验收

在本地运行与改动对应的检查。[CI 检查](../.github/workflows/ci.yml)

| 检查 | 命令 |
| --- | --- |
| 前端类型、测试和构建 | `npm --prefix frontend run check`、`npm --prefix frontend test`、`npm --prefix frontend run build` |
| Rust 格式 | `cargo fmt --manifest-path backend/Cargo.toml --all -- --check` |
| Rust 静态检查 | `cargo clippy --manifest-path backend/Cargo.toml --all-targets --all-features --locked -- -D warnings` |
| Rust 回归测试 | `cargo test --manifest-path backend/Cargo.toml --all-features --locked` |
| 无桌面依赖的构建和测试、Android APK | 分别见 CI 的 `headless`、`android` 任务 |

### 并发、断线与性能

常规 Rust 套件包含写侧停流时的 WebSocket 读取、Agent 并发分片续传、文件提交冲突和存储故障。接近剪贴板传输上限的双向测试按需运行。

```sh
cargo test --manifest-path backend/Cargo.toml --all-features --locked --lib \
  large_mixed_clipboard_reaches_both_websocket_endpoints -- --ignored
```

从待测工作树的根目录运行以下命令。将 `MESHSHARE_BENCH_INPUT_REF` 设为输入树的 Git 引用，将 `MESHSHARE_BENCH_COMPARE_REF` 设为对照源码的 Git 引用。文件发送准备读取输入树的 `frontend/src`，Agent 冷同步读取该树的所有已跟踪文件。对照工作树缺少测试入口时，脚本从待测工作树补入夹具。两边使用同一设备、输入和构建配置。

```sh
input_ref=$(git rev-parse --verify "${MESHSHARE_BENCH_INPUT_REF:?请设置性能测试输入的 Git 引用}^{commit}")
compare_ref=${MESHSHARE_BENCH_COMPARE_REF:?请设置对照源码的 Git 引用}
bench_dir=$(mktemp -d)
git worktree add --detach "$bench_dir/input" "$input_ref"
git worktree add --detach "$bench_dir/compare" "$compare_ref"
node backend/tests/backport-benchmarks.mjs "$bench_dir/compare"

for checkout in "$bench_dir/compare" "$PWD"; do
  MESHSHARE_OUTGOING_BENCH_REVISION="$input_ref" \
    cargo test --manifest-path "$checkout/backend/Cargo.toml" --release --no-default-features \
    --features headless --locked --lib outgoing_real_source_tree -- --ignored --nocapture
  MESHSHARE_AGENT_BENCH_SOURCE="$bench_dir/input" \
    cargo test --manifest-path "$checkout/backend/Cargo.toml" --no-default-features --features node-cli \
    --locked --lib workspace_sync_benchmark -- --ignored --nocapture
done
```

首次缩略图生成在同一构建中对照完整解码（`full`）和按行取样（`sample`）。使用同一张仓库截图转换出的 PNG。下例使用 macOS 的 `sips` 转换截图。测量峰值内存时，用平台计时工具直接运行 Cargo 输出的测试二进制，每次只运行一种算法。

```sh
sips -s format png .github/assets/screenshots/desktop-overview.webp \
  --out "$bench_dir/thumbnail.png"
for workload in full sample; do
  MESHSHARE_BENCH_PNG="$bench_dir/thumbnail.png" MESHSHARE_BENCH_THUMBNAIL="$workload" \
    cargo test --manifest-path backend/Cargo.toml --release --no-default-features \
    --features headless --locked --lib thumbnail_measure_real_png -- --ignored --nocapture
done
```

### 安装包验收

在受影响的平台用安装包验证安装、首次运行、升级和卸载。连接与传输改动覆盖跨设备、断线恢复和授权，系统集成改动覆盖对应的托盘、悬浮条、终端或 Android 权限。

验收 Agent 接入时，检查 CLI 和 Skill 随安装包安装、升级和卸载，发现链接能读取包内文件并保留已有同名技能。启动两个节点授权一个临时项目，连跑两版源码，检查增量上传、任务退出码、日志、产物和撤销授权后的访问结果。图形场景用能产生截图的桌面任务验收。[操作入口](AGENT.md)

在一次性 Linux 环境按 CI 的 `headless` 任务隔离更新源，再进行 systemd 安装、重装和服务检查。冒烟测试会写入样例数据。[冒烟测试](../backend/tests/headless-smoke.mjs)

## 发布

- 完成平台验收后推送 `vMAJOR.MINOR.PATCH` 标签。工作流构建并校验安装包和更新清单，发布后将版本标记为 Latest。[发布工作流](../.github/workflows/release.yml)
- 按工作流配置 Actions Secrets。桌面和 Linux-headless 自动更新要求客户端信任更新签名的公钥。使用其他更新公钥签发的版本需手动安装。Android 覆盖安装要求相同的发布证书。[更新公钥配置](../backend/tauri.conf.json)
- 重跑标签对应的构建任务可以继续草稿。发布不同源码使用新的版本标签。[下载指南模板](../.github/release-download-guide.md)

## 资源入口

| 任务 | 来源 |
| --- | --- |
| 更新应用图标 | [源图](../frontend/public/meshshare.svg) · [桌面资源配置](../backend/tauri.conf.json) · [Android 资源脚本](../.github/scripts/prepare_android_project.py) |
| 更新项目首页截图 | [截图目录](../.github/assets/screenshots/) |
