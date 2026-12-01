#[cfg(not(target_os = "linux"))]
use crate::current_monitor_capabilities;
#[cfg(target_os = "macos")]
use crate::monitor::layout::monitor_height;
#[cfg(target_os = "windows")]
use crate::monitor::layout::point_is_in_work_area;
#[cfg(not(target_os = "linux"))]
use crate::monitor::layout::{MonitorPlacement, MONITOR_WIDTH};
#[cfg(target_os = "windows")]
use crate::windows;
use crate::{
    effective_monitor_locked,
    monitor::{devices::MonitorTarget, Controller},
    NodeRuntime,
};
#[cfg(not(target_os = "linux"))]
use crate::{model::MonitorPosition, monitor::devices::MonitorDevices};
#[cfg(not(target_os = "linux"))]
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::sync::Arc;
#[cfg(not(target_os = "linux"))]
use tauri::menu::{Menu, MenuItem};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
#[cfg(target_os = "macos")]
use tauri::{LogicalPosition, PhysicalPosition, PhysicalRect};
#[cfg(not(target_os = "linux"))]
use tauri::{LogicalSize, Monitor, PhysicalSize};

#[cfg(not(target_os = "linux"))]
#[derive(serde::Serialize)]
pub(super) struct MonitorView {
    devices: Option<Arc<MonitorDevices>>,
    can_persist_position: bool,
    locked: bool,
    double_click_ms: Option<u32>,
}

#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub(super) fn monitor_view(
    app: AppHandle,
    state: State<'_, Arc<NodeRuntime>>,
    controller: State<'_, Controller>,
) -> MonitorView {
    MonitorView {
        devices: controller.devices(),
        can_persist_position: current_monitor_capabilities(&app).can_persist_position,
        locked: effective_monitor_locked(&app, &state),
        // 单击等待系统双击时间，双击锁定时不会顺带打开主窗口。
        #[cfg(target_os = "windows")]
        double_click_ms: Some(unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime()
        }),
        #[cfg(not(target_os = "windows"))]
        double_click_ms: None,
    }
}

#[derive(Default)]
pub(super) struct PendingSelection(Mutex<Option<MonitorTarget>>);

pub(crate) fn open_device(app: &AppHandle, target: MonitorTarget) -> Result<(), String> {
    let runtime = app.state::<Arc<NodeRuntime>>();
    if !runtime.monitor_visible() || effective_monitor_locked(app, &runtime) {
        return Ok(());
    }
    let devices = app.state::<Controller>().devices();
    if devices
        .as_ref()
        .and_then(|devices| devices.find(&target))
        .is_none()
    {
        return Err("设备已离开悬浮条列表".into());
    }
    // 托盘唤出的窗口可能仍在创建。先保存选择，主页面挂载后主动读取。
    *app.state::<PendingSelection>().0.lock() = Some(target);
    super::tray::set_main_window_visible(app, true);
    if let Err(error) = app.emit_to("main", "monitor-device-selected", ()) {
        eprintln!("通知主窗口切换设备失败：{error}");
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub(super) fn open_monitor_device(
    window: WebviewWindow,
    target: MonitorTarget,
) -> Result<(), String> {
    if window.label() != "monitor" {
        return Err("设备选择仅由悬浮条发起".into());
    }
    open_device(window.app_handle(), target)
}

#[tauri::command]
pub(super) fn take_monitor_selection(
    window: WebviewWindow,
    pending: State<'_, PendingSelection>,
) -> Option<MonitorTarget> {
    (window.label() == "main")
        .then(|| pending.0.lock().take())
        .flatten()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn get(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("monitor")
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn release_window(
    window: &WebviewWindow,
    runtime: &NodeRuntime,
    placement: Option<MonitorPlacement>,
) -> anyhow::Result<()> {
    if let Some(mut placement) = placement.filter(|_| window.is_visible().unwrap_or(false)) {
        if let Err(error) = save_window_position(window, runtime, &mut placement, None) {
            eprintln!("保存悬浮条位置失败：{error:#}");
        }
    }
    Ok(window.destroy()?)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn save_window_position(
    window: &WebviewWindow,
    runtime: &NodeRuntime,
    placement: &mut MonitorPlacement,
    event_position: Option<(i32, i32)>,
) -> Result<()> {
    // WebView 会延迟提交移动事件，只接收与当前屏幕坐标一致的事件。
    if let Some(position) = current_position(window)?
        .filter(|point| event_position.is_none_or(|event| event == (point.x, point.y)))
    {
        if position != placement.position {
            placement.observe_move(
                position,
                window.outer_size()?.height,
                window.scale_factor()?,
            );
        }
        placement.save(runtime)?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn current_position(window: &WebviewWindow) -> anyhow::Result<Option<MonitorPosition>> {
    #[cfg(target_os = "windows")]
    return windows::fullscreen::on_screen_position(window);

    #[cfg(not(target_os = "windows"))]
    {
        let position = window.outer_position()?;
        let position = MonitorPosition::new(position.x, position.y);
        #[cfg(target_os = "macos")]
        let position = MonitorPosition {
            scale_factor: Some(window.scale_factor()?),
            ..position
        };
        Ok(Some(position))
    }
}

#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub(super) fn popup_monitor_menu(
    app: AppHandle,
    state: State<'_, Arc<NodeRuntime>>,
) -> Result<(), String> {
    if effective_monitor_locked(&app, &state) {
        return Ok(());
    }
    let Some(window) = app.get_webview_window("monitor") else {
        return Err("悬浮监控条尚未创建".to_string());
    };
    let hide = MenuItem::with_id(&app, "monitor-hide-now", "隐藏悬浮条", true, None::<&str>)
        .map_err(|error| error.to_string())?;
    let lock = MenuItem::with_id(
        &app,
        "monitor-lock-now",
        "锁定悬浮条",
        current_monitor_capabilities(&app).can_click_through,
        None::<&str>,
    )
    .map_err(|error| error.to_string())?;
    let menu = Menu::with_items(&app, &[&hide, &lock]).map_err(|error| error.to_string())?;
    window
        .popup_menu(&menu)
        .map_err(|error| format!("无法打开悬浮条菜单：{error}"))
}

/// 悬浮条双击手势使用；写入状态与窗口应用走同一入口。
#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub(super) fn set_monitor_locked(
    app: AppHandle,
    state: State<'_, Arc<NodeRuntime>>,
    locked: bool,
) -> Result<(), String> {
    crate::apply_monitor_locked(&app, &state, locked)
}

#[cfg(not(target_os = "linux"))]
#[tauri::command]
pub(super) fn set_monitor_position(
    app: AppHandle,
    state: State<'_, Arc<NodeRuntime>>,
    x: i32,
    y: i32,
) -> Result<(), String> {
    if !current_monitor_capabilities(&app).can_persist_position {
        return Err("当前桌面环境不支持保存悬浮条全局坐标".to_string());
    }
    let window = get(&app).ok_or_else(|| "悬浮条窗口不存在".to_string())?;
    app.state::<Controller>()
        .save_moved_position(&window, &state, (x, y))
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "windows")]
pub(crate) const MONITOR_CORNER_RADIUS: u32 =
    include!("../../../frontend/src/monitorCornerRadius.json");

#[cfg(target_os = "macos")]
fn macos_monitor_overlap(
    point: LogicalPosition<f64>,
    bounds: PhysicalRect<i32, u32>,
    scale: f64,
) -> f64 {
    let origin = bounds.position.to_logical::<f64>(scale);
    let size = bounds.size.to_logical::<f64>(scale);
    let width =
        (point.x + f64::from(MONITOR_WIDTH)).min(origin.x + size.width) - point.x.max(origin.x);
    let height = (point.y + f64::from(monitor_height(0))).min(origin.y + size.height)
        - point.y.max(origin.y);
    width.max(0.0) * height.max(0.0)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn position_monitor_window(
    window: &tauri::WebviewWindow,
    runtime: &NodeRuntime,
    height: i32,
) -> Result<MonitorPlacement> {
    let monitors = window.available_monitors()?;
    let first = monitors.first().context("未找到活动显示器")?;
    let saved = runtime.monitor_position().and_then(|position| {
        #[cfg(target_os = "macos")]
        {
            let scale = position
                .scale_factor
                .filter(|scale| scale.is_finite() && *scale > 0.0)?;
            let point = PhysicalPosition::new(position.x, position.y).to_logical::<f64>(scale);
            // AppKit 按窗口与屏幕的交集确定归属。只看左上角会选错跨屏窗口。
            let (monitor, _) = monitors
                .iter()
                .filter_map(|monitor| {
                    let bounds = PhysicalRect {
                        position: *monitor.position(),
                        size: *monitor.size(),
                    };
                    let overlap = macos_monitor_overlap(point, bounds, monitor.scale_factor());
                    (overlap > 0.0).then_some((monitor, overlap))
                })
                .max_by(|(left, left_area), (right, right_area)| {
                    left_area.total_cmp(right_area).then_with(|| {
                        (left.scale_factor() == scale).cmp(&(right.scale_factor() == scale))
                    })
                })?;
            let physical = point.to_physical(monitor.scale_factor());
            Some((
                Some(MonitorPosition::new(physical.x, physical.y)),
                monitor.clone(),
            ))
        }
        #[cfg(not(target_os = "macos"))]
        monitors
            .iter()
            .find(|monitor| point_is_in_work_area(&position, monitor.work_area()))
            .map(|monitor| (Some(position), monitor.clone()))
    });
    let (position, monitor) = saved.unwrap_or_else(|| {
        let monitor = window
            .primary_monitor()
            .ok()
            .flatten()
            .unwrap_or_else(|| first.clone());
        (None, monitor)
    });
    let scale = monitor.scale_factor();
    let size = monitor_size(&monitor, height)?;
    let mut placement = MonitorPlacement::restore(position, monitor.work_area(), size, scale);
    placement.position = place(window, placement.position, size, scale, true)?;
    Ok(placement)
}

#[cfg(not(target_os = "linux"))]
fn monitor_size(monitor: &Monitor, height: i32) -> Result<PhysicalSize<u32>> {
    let area = monitor.work_area();
    anyhow::ensure!(
        area.size.width > 0 && area.size.height > 0,
        "显示器工作区尚未就绪"
    );
    let size = LogicalSize::new(MONITOR_WIDTH, height).to_physical::<u32>(monitor.scale_factor());
    Ok(PhysicalSize::new(
        size.width.min(area.size.width),
        size.height.min(area.size.height),
    ))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn resize(
    window: &WebviewWindow,
    runtime: &NodeRuntime,
    placement: &mut MonitorPlacement,
    height: i32,
) -> Result<()> {
    let monitor = window.current_monitor()?.context("悬浮条尚未关联显示器")?;
    let size = monitor_size(&monitor, height)?;
    let previous = window.outer_size()?;
    if size == previous {
        return Ok(());
    }
    let scale = monitor.scale_factor();
    if let Some(position) = current_position(window)? {
        placement.observe_move(position, previous.height, scale);
    }
    let position = placement.position_for_size(monitor.work_area(), size, scale);
    placement.position = place(window, position, size, scale, false)?;
    if let Err(error) = placement.save(runtime) {
        eprintln!("保存悬浮条位置失败：{error:#}");
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn place(
    window: &WebviewWindow,
    position: MonitorPosition,
    size: PhysicalSize<u32>,
    scale: f64,
    hide: bool,
) -> Result<MonitorPosition> {
    #[cfg(target_os = "windows")]
    {
        let _ = scale;
        windows::fullscreen::place_monitor(window, position, size, hide)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = hide;
        window.set_size(size.to_logical::<f64>(scale))?;
        // 物理坐标会被 Tao 按新窗口当前屏幕的比例换算。
        let logical = PhysicalPosition::new(position.x, position.y).to_logical::<f64>(scale);
        window.set_position(logical)?;
        Ok(MonitorPosition {
            scale_factor: Some(scale),
            ..position
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::monitor::layout::point_is_in_work_area;

    #[test]
    fn macos_restores_logical_position_across_mixed_scale_displays() {
        let saved = MonitorPosition {
            x: -1000,
            y: 80,
            scale_factor: Some(1.0),
        };
        let left = PhysicalRect {
            position: PhysicalPosition::new(-1920, 0),
            size: PhysicalSize::new(1920, 1040),
        };

        // 右侧 1× 副屏和 2× 主屏的物理坐标重叠，桌面的逻辑坐标可确定目标屏。
        let primary = PhysicalRect {
            position: PhysicalPosition::new(0, 0),
            size: PhysicalSize::new(2880, 1800),
        };
        let right = PhysicalRect {
            position: PhysicalPosition::new(1440, 0),
            size: PhysicalSize::new(1920, 1080),
        };
        assert!(point_is_in_work_area(&saved, &left));
        let point = PhysicalPosition::new(saved.x, saved.y).to_logical(saved.scale_factor.unwrap());
        assert_eq!(macos_monitor_overlap(point, left, 1.0), 26_520.0);
        assert_eq!(macos_monitor_overlap(point, primary, 2.0), 0.0);
        let point = LogicalPosition::new(1700.0, 100.0);
        assert_eq!(macos_monitor_overlap(point, primary, 2.0), 0.0);
        assert_eq!(macos_monitor_overlap(point, right, 1.0), 26_520.0);
        // 左上角在主屏，窗口主体仍在右侧副屏。
        let point = LogicalPosition::new(1380.0, 100.0);
        assert_eq!(macos_monitor_overlap(point, primary, 2.0), 4_680.0);
        assert_eq!(macos_monitor_overlap(point, right, 1.0), 21_840.0);
        let stored = serde_json::to_vec(&saved).unwrap();
        assert_eq!(
            serde_json::from_slice::<MonitorPosition>(&stored).unwrap(),
            saved
        );
    }
}
