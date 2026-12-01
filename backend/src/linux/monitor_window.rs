#[path = "monitor_draw.rs"]
mod draw;

use crate::desktop::monitor_window::open_device;
use crate::model::MonitorPosition;
use crate::monitor::{
    devices::{MonitorDevice, MonitorDevices, MonitorTarget},
    layout::{
        point_is_in_work_area, MonitorPlacement, FRAME_INSET, HOME_HEIGHT, MONITOR_WIDTH,
        ROW_HEIGHT,
    },
};
use crate::{
    apply_monitor_locked, apply_monitor_visible, current_monitor_capabilities, NodeRuntime,
};
use gtk::{gdk, glib::Propagation, prelude::*};
use std::{cell::RefCell, sync::Arc};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalRect, PhysicalSize};

struct Press {
    point: (f64, f64),
    target: Option<MonitorTarget>,
}

struct MonitorWindow {
    window: gtk::Window,
    canvas: gtk::DrawingArea,
    devices: Option<Arc<MonitorDevices>>,
    icons: draw::Icons,
    locked: bool,
    offset: f64,
    hovered: Option<usize>,
    press: Option<Press>,
    placement: Option<MonitorPlacement>,
}

impl MonitorWindow {
    fn row_at(&self, (x, y): (f64, f64)) -> Option<(usize, &MonitorDevice)> {
        let devices = self.devices.as_ref()?;
        let inset = f64::from(FRAME_INSET);
        if x < inset || x >= f64::from(self.canvas.allocated_width()) - inset || y < inset {
            return None;
        }
        if y < inset + f64::from(HOME_HEIGHT) {
            return Some((0, &devices.home));
        }
        let local_y = y - draw::PEER_TOP;
        if local_y < 0.0 || local_y >= draw::peer_area_height(&self.canvas) {
            return None;
        }
        let index = ((local_y + self.offset) / f64::from(ROW_HEIGHT)) as usize;
        devices.peers.get(index).map(|device| (index + 1, device))
    }

    fn scroll(&mut self, offset: f64) {
        let count = self.devices.as_ref().map_or(0, |view| view.peers.len());
        let overflow = count as f64 * f64::from(ROW_HEIGHT) - draw::peer_area_height(&self.canvas);
        let offset = offset.clamp(0.0, overflow.max(0.0));
        if self.offset != offset {
            self.offset = offset;
            self.hovered = None;
            self.canvas.queue_draw();
        }
    }
}

thread_local! {
    static MONITOR: RefCell<Option<MonitorWindow>> = const { RefCell::new(None) };
}

fn with_window<T>(operation: impl FnOnce(&mut MonitorWindow) -> T) -> Option<T> {
    MONITOR.with_borrow_mut(|monitor| monitor.as_mut().map(operation))
}

pub(crate) fn get(_: &AppHandle) -> Option<gtk::Window> {
    MONITOR.with_borrow(|monitor| monitor.as_ref().map(|monitor| monitor.window.clone()))
}

pub(crate) fn ensure_window(app: &AppHandle, height: i32) -> bool {
    let runtime = app.state::<Arc<NodeRuntime>>();
    if get(app).is_some() || !runtime.monitor_visible() {
        return false;
    }
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("MeshShare · 硬件监控");
    window.set_default_size(MONITOR_WIDTH, height);
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    window.set_skip_taskbar_hint(true);
    window.set_keep_above(current_monitor_capabilities(app).can_keep_above);
    window.set_app_paintable(true);
    if let Some(visual) = WidgetExt::screen(&window).and_then(|screen| screen.rgba_visual()) {
        window.set_visual(Some(&visual));
    }
    let canvas = gtk::DrawingArea::new();
    canvas.set_size_request(MONITOR_WIDTH, height);
    canvas.connect_draw(|widget, context| {
        MONITOR.with_borrow(|monitor| {
            if let Some(window) = monitor.as_ref() {
                let view = window.devices.as_deref().map(|devices| draw::Paint {
                    devices,
                    locked: window.locked,
                    offset: window.offset,
                    hovered: window.hovered,
                });
                if let Err(error) = draw::draw(widget, context, &window.icons, view) {
                    eprintln!("绘制悬浮条失败：{error}");
                }
            }
        });
        Propagation::Proceed
    });
    canvas.connect_size_allocate(|_, _| {
        with_window(|monitor| monitor.scroll(monitor.offset));
    });
    window.add(&canvas);
    install_events(&window, &canvas, app);
    window.realize();
    let placement = if current_monitor_capabilities(app).can_persist_position {
        position_window(&window, &runtime, height)
    } else {
        None
    };
    MONITOR.with_borrow_mut(|monitor| {
        *monitor = Some(MonitorWindow {
            window,
            canvas,
            devices: None,
            icons: draw::Icons::default(),
            locked: false,
            offset: 0.0,
            hovered: None,
            press: None,
            placement,
        });
    });
    true
}

fn install_events(window: &gtk::Window, canvas: &gtk::DrawingArea, app: &AppHandle) {
    canvas.add_events(
        gdk::EventMask::BUTTON_PRESS_MASK
            | gdk::EventMask::BUTTON_RELEASE_MASK
            | gdk::EventMask::POINTER_MOTION_MASK
            | gdk::EventMask::LEAVE_NOTIFY_MASK
            | gdk::EventMask::SCROLL_MASK
            | gdk::EventMask::SMOOTH_SCROLL_MASK,
    );
    let menu = gtk::Menu::new();
    let hide = gtk::MenuItem::with_label("隐藏悬浮条");
    let handle = app.clone();
    hide.connect_activate(move |_| hide_monitor(&handle));
    let lock = gtk::MenuItem::with_label("锁定悬浮条");
    lock.set_sensitive(current_monitor_capabilities(app).can_click_through);
    let handle = app.clone();
    lock.connect_activate(move |_| {
        let node = handle.state::<Arc<NodeRuntime>>();
        if let Err(error) = apply_monitor_locked(&handle, &node, true) {
            eprintln!("{error}");
        }
    });
    menu.append(&hide);
    menu.append(&lock);
    menu.show_all();

    canvas.connect_button_press_event(move |_, event| {
        match (event.button(), event.event_type()) {
            (1, gdk::EventType::ButtonPress) => {
                with_window(|monitor| {
                    monitor.press = Some(Press {
                        point: event.root(),
                        target: monitor
                            .row_at(event.position())
                            .map(|(_, device)| device.target.clone()),
                    });
                });
            }
            (3, gdk::EventType::ButtonPress) => menu.popup_at_pointer(Some(event)),
            _ => return Propagation::Proceed,
        }
        Propagation::Stop
    });
    canvas.connect_motion_notify_event(|_, event| {
        let drag = with_window(|monitor| {
            let hover = monitor.row_at(event.position()).map(|(index, _)| index);
            if monitor.hovered != hover {
                monitor.hovered = hover;
                monitor.canvas.queue_draw();
            }
            let press = monitor.press.as_ref()?;
            let (x, y) = event.root();
            if !event.state().contains(gdk::ModifierType::BUTTON1_MASK) {
                monitor.press = None;
                return None;
            }
            if (x - press.point.0).hypot(y - press.point.1) < 4.0 {
                return None;
            }
            monitor.press = None;
            Some((monitor.window.clone(), x as i32, y as i32))
        })
        .flatten();
        if let Some((window, x, y)) = drag {
            window.begin_move_drag(1, x, y, event.time());
        }
        Propagation::Proceed
    });
    canvas.connect_leave_notify_event(|_, _| {
        with_window(|monitor| {
            monitor.hovered = None;
            monitor.canvas.queue_draw();
        });
        Propagation::Proceed
    });
    let handle = app.clone();
    canvas.connect_button_release_event(move |_, event| {
        if event.button() != 1 {
            return Propagation::Proceed;
        }
        let target = with_window(|monitor| {
            let target = monitor.press.take()?.target?;
            monitor
                .row_at(event.position())
                .filter(|(_, device)| device.target == target)
                .map(|_| target)
        })
        .flatten();
        if let Some(target) = target {
            if let Err(error) = open_device(&handle, target) {
                eprintln!("打开悬浮条中的设备失败：{error}");
            }
        }
        Propagation::Stop
    });
    canvas.connect_scroll_event(|canvas, event| {
        let y = event.position().1 - draw::PEER_TOP;
        if y < 0.0 || y >= draw::peer_area_height(canvas) {
            return Propagation::Proceed;
        }
        let rows = match event.direction() {
            gdk::ScrollDirection::Up => -1.0,
            gdk::ScrollDirection::Down => 1.0,
            gdk::ScrollDirection::Smooth => event.delta().1,
            _ => 0.0,
        };
        with_window(|monitor| monitor.scroll(monitor.offset + rows * f64::from(ROW_HEIGHT)));
        Propagation::Stop
    });
    let handle = app.clone();
    window.connect_delete_event(move |_, _| {
        hide_monitor(&handle);
        Propagation::Stop
    });
}

fn hide_monitor(app: &AppHandle) {
    if let Err(error) = apply_monitor_visible(app, &app.state::<Arc<NodeRuntime>>(), false) {
        eprintln!("{error}");
    }
}

pub(crate) fn set_click_through(window: &gtk::Window, locked: bool) {
    let empty_region = locked.then(gtk::cairo::Region::create);
    window.input_shape_combine_region(empty_region.as_ref());
}

pub(crate) fn release_window(window: &gtk::Window, runtime: &NodeRuntime) {
    save_position(window, runtime);
    MONITOR.with_borrow_mut(|monitor| *monitor = None);
    // 窗口及其所有 GTK 引用只在主线程使用。
    unsafe { window.destroy() };
}

pub(crate) fn refresh(
    window: &gtk::Window,
    runtime: &NodeRuntime,
    devices: &Arc<MonitorDevices>,
    locked: bool,
) {
    save_position(window, runtime);
    with_window(|monitor| {
        if monitor.locked != locked
            || monitor
                .devices
                .as_ref()
                .is_none_or(|previous| !Arc::ptr_eq(previous, devices))
        {
            monitor.locked = locked;
            monitor.devices = Some(devices.clone());
            monitor.scroll(monitor.offset);
            monitor.canvas.queue_draw();
        }
    });
}

fn work_area(monitor: &gdk::Monitor) -> PhysicalRect<i32, u32> {
    let rect = monitor.workarea();
    let scale = monitor.scale_factor();
    PhysicalRect {
        position: PhysicalPosition::new(rect.x() * scale, rect.y() * scale),
        size: PhysicalSize::new(
            (rect.width() * scale) as u32,
            (rect.height() * scale) as u32,
        ),
    }
}

fn position_window(
    window: &gtk::Window,
    runtime: &NodeRuntime,
    height: i32,
) -> Option<MonitorPlacement> {
    let display = window.display();
    let saved = runtime.monitor_position();
    let target = (0..display.n_monitors())
        .filter_map(|index| display.monitor(index))
        .find(|monitor| {
            saved
                .as_ref()
                .is_some_and(|point| point_is_in_work_area(point, &work_area(monitor)))
        });
    let position = target.as_ref().and(saved);
    let target = target
        .or_else(|| display.primary_monitor())
        .or_else(|| display.monitor(0))?;
    let scale = target.scale_factor();
    let size = PhysicalSize::new((MONITOR_WIDTH * scale) as u32, (height * scale) as u32);
    let mut placement =
        MonitorPlacement::restore(position, &work_area(&target), size, f64::from(scale));
    placement.position = move_window(window, placement.position, scale);
    Some(placement)
}

fn move_window(window: &gtk::Window, position: MonitorPosition, scale: i32) -> MonitorPosition {
    // GTK 将坐标量化到逻辑像素，记录实际请求的位置。
    let (x, y) = (position.x / scale, position.y / scale);
    window.move_(x, y);
    MonitorPosition::new(x * scale, y * scale)
}

pub(crate) fn resize(window: &gtk::Window, runtime: &NodeRuntime, height: i32) {
    let display = window.display();
    if display.backend().is_x11() {
        save_position(window, runtime);
        let (x, y) = window.position();
        let (width, old_height) = window.size();
        if let Some(target) = display.monitor_at_point(x + width / 2, y + old_height / 2) {
            let scale = target.scale_factor();
            let size = PhysicalSize::new((MONITOR_WIDTH * scale) as u32, (height * scale) as u32);
            with_window(|monitor| {
                if let Some(placement) = monitor.placement.as_mut() {
                    let position =
                        placement.position_for_size(&work_area(&target), size, f64::from(scale));
                    placement.position = move_window(window, position, scale);
                }
            });
        }
    }
    with_window(|monitor| monitor.canvas.set_size_request(MONITOR_WIDTH, height));
    window.resize(MONITOR_WIDTH, height);
}

fn save_position(window: &gtk::Window, runtime: &NodeRuntime) {
    if !window.display().backend().is_x11() || !window.is_mapped() {
        return;
    }
    with_window(|monitor| {
        let Some(placement) = monitor.placement.as_mut() else {
            return;
        };
        // X11 异步应用尺寸。等画布收到新尺寸再判断坐标是否由用户改变。
        let height = monitor.canvas.allocated_height();
        if height != monitor.canvas.height_request() {
            return;
        }
        let (x, y) = window.position();
        let scale = window.scale_factor();
        placement.observe_move(
            MonitorPosition::new(x * scale, y * scale),
            (height * scale) as u32,
            f64::from(scale),
        );
        if let Err(error) = placement.save(runtime) {
            eprintln!("保存悬浮条位置失败：{error:#}");
        }
    });
}
