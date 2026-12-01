//! Android 专属命令：接收目录解析与「所有文件访问权限」授权入口。

use super::storage::AndroidStoragePluginHandle;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

#[derive(Deserialize, Serialize)]
pub(crate) struct AndroidReceiveStorage {
    directory: String,
    public_download: bool,
    can_request_access: bool,
}

#[tauri::command]
pub(crate) async fn android_receive_storage(
    app: AppHandle,
) -> Result<AndroidReceiveStorage, String> {
    app.state::<AndroidStoragePluginHandle>()
        .0
        .run_mobile_plugin_async("receiveStorage", ())
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(crate) fn android_request_receive_storage(app: AppHandle) -> Result<(), String> {
    app.state::<AndroidStoragePluginHandle>()
        .0
        .run_mobile_plugin::<()>("requestAllFilesAccess", ())
        .map_err(|error| format!("无法打开存储授权页面：{error}"))
}

/// 在系统文件管理器里打开接收目录；只接受目录，避免把任意路径交给 Intent。
#[tauri::command]
pub(crate) fn android_reveal_path(app: AppHandle, path: String) -> Result<(), String> {
    if !PathBuf::from(&path).is_dir() {
        return Err("目录不存在或已被移动".to_string());
    }
    app.state::<AndroidStoragePluginHandle>()
        .0
        .run_mobile_plugin::<()>("revealPath", serde_json::json!({ "path": path }))
        .map_err(|error| format!("无法打开所在目录：{error}"))
}
