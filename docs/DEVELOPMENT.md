# MeshShare 开发指南

## 环境准备

- 使用 Git、Node.js 22 和 Rust stable。Rust 最低版本见 [Cargo 配置](../backend/Cargo.toml)。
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

构建 arm64 调试 APK 用 `npm --prefix backend run tauri -- android build --debug --apk --target aarch64`。修改原生插件、权限或应用资源后重跑准备脚本。[原生插件](../backend/android/) · [准备脚本](../.github/scripts/prepare_android_project.py)

### Linux-headless

用 Ubuntu 22.04 amd64 构建。以下命令生成本地测试包，打包约束见 [DEB 脚本](../backend/packaging/headless/build-deb.sh)。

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

在受影响的平台用安装包验证安装、首次运行、升级和卸载。连接与传输改动覆盖跨设备、断线恢复和授权，系统集成改动覆盖对应的托盘、悬浮条、终端或 Android 权限。

验收 Agent 接入时，检查 CLI 和 Skill 随安装包安装、升级和卸载，发现链接能读取包内文件并保留已有同名技能。启动两个节点授权一个临时项目，连跑两版源码，检查增量上传、任务退出码、日志、产物和撤销授权后的访问结果。图形场景用能产生截图的桌面任务验收。[操作入口](AGENT.md)

在一次性 Linux 环境按 CI 的 `headless` 任务隔离更新源，再进行 systemd 安装、重装和服务检查。冒烟测试会写入样例数据。[冒烟测试](../backend/tests/headless-smoke.mjs)

## 发布

- 完成平台验收后推送 `vMAJOR.MINOR.PATCH` 标签。工作流构建并校验安装包和更新清单，发布后将版本标记为 Latest。[发布工作流](../.github/workflows/release.yml)
- 按工作流配置 Actions Secrets。更换桌面与 Linux-headless 更新公钥后，已安装客户端需手动升级。Android 覆盖安装需要沿用发布证书。[更新公钥配置](../backend/tauri.conf.json)
- 失败后可重跑标签对应任务并续传草稿。修改代码后用指向修复提交的新版本标签。安装包清单和说明入口见[下载指南模板](../.github/release-download-guide.md)。

## 资源入口

| 任务 | 来源 |
| --- | --- |
| 更新应用图标 | [源图](../frontend/public/meshshare.svg) · [桌面资源配置](../backend/tauri.conf.json) · [Android 资源脚本](../.github/scripts/prepare_android_project.py) |
| 更新项目首页截图 | [截图目录](../.github/assets/screenshots/) |
