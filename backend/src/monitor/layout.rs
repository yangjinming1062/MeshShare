use crate::{model::MonitorPosition, runtime::NodeRuntime};
use tauri::{PhysicalRect, PhysicalSize};

pub(crate) const MONITOR_WIDTH: i32 = 340;
pub(crate) const HOME_HEIGHT: i32 = 46;
pub(crate) const DIVIDER_HEIGHT: i32 = 18;
pub(crate) const ROW_HEIGHT: i32 = 38;
pub(crate) const PEER_VIEWPORT_HEIGHT: i32 = 168;
pub(crate) const FRAME_INSET: i32 = 7;
const MONITOR_MARGIN: f64 = 22.0;

pub(crate) fn monitor_height(peer_count: usize) -> i32 {
    let peers = peer_count
        .saturating_mul(ROW_HEIGHT as usize)
        .min(PEER_VIEWPORT_HEIGHT as usize);
    2 * FRAME_INSET + HOME_HEIGHT + DIVIDER_HEIGHT + peers as i32
}

#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn point_is_in_work_area(
    position: &MonitorPosition,
    area: &PhysicalRect<i32, u32>,
) -> bool {
    let left = i64::from(area.position.x);
    let top = i64::from(area.position.y);
    let right = left + i64::from(area.size.width);
    let bottom = top + i64::from(area.size.height);
    let x = i64::from(position.x);
    let y = i64::from(position.y);
    x >= left && x < right && y >= top && y < bottom
}

fn clamp_position_to_work_area(
    position: Option<MonitorPosition>,
    area: &PhysicalRect<i32, u32>,
    size: PhysicalSize<u32>,
    scale: f64,
) -> MonitorPosition {
    let margin = (MONITOR_MARGIN * scale).round() as i64;
    let (x, y) = (i64::from(area.position.x), i64::from(area.position.y));
    let horizontal_room = i64::from(area.size.width.saturating_sub(size.width));
    let vertical_room = i64::from(area.size.height.saturating_sub(size.height));
    let inset_x = margin.min(horizontal_room / 2);
    let inset_y = margin.min(vertical_room / 2);
    let (right, bottom) = (x + horizontal_room - inset_x, y + vertical_room - inset_y);
    let (x_at, y_at) = position
        .map(|position| (i64::from(position.x), i64::from(position.y)))
        .unwrap_or((right, bottom));
    MonitorPosition::new(
        x_at.clamp(x + inset_x, right) as i32,
        y_at.clamp(y + inset_y, bottom) as i32,
    )
}

fn height_above_home(height: u32, scale: f64) -> i64 {
    i64::from(height) - (f64::from(monitor_height(0)) * scale).round() as i64
}

fn offset_y(mut position: MonitorPosition, offset: i64) -> MonitorPosition {
    position.y =
        (i64::from(position.y) + offset).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    position
}

pub(crate) struct MonitorPlacement {
    pub(crate) position: MonitorPosition,
    // 保存只显示本机时的左上角。当前窗口贴边受限也不改变这个锚点。
    anchor: MonitorPosition,
    moved: bool,
}

impl MonitorPlacement {
    pub(crate) fn restore(
        anchor: Option<MonitorPosition>,
        area: &PhysicalRect<i32, u32>,
        size: PhysicalSize<u32>,
        scale: f64,
    ) -> Self {
        let offset = height_above_home(size.height, scale);
        let position = clamp_position_to_work_area(
            anchor.clone().map(|point| offset_y(point, -offset)),
            area,
            size,
            scale,
        );
        Self {
            anchor: anchor.unwrap_or_else(|| offset_y(position.clone(), offset)),
            position,
            moved: false,
        }
    }

    pub(crate) fn observe_move(&mut self, position: MonitorPosition, height: u32, scale: f64) {
        if position != self.position {
            self.anchor = offset_y(position.clone(), height_above_home(height, scale));
            self.position = position;
            self.moved = true;
        }
    }

    pub(crate) fn position_for_size(
        &self,
        area: &PhysicalRect<i32, u32>,
        size: PhysicalSize<u32>,
        scale: f64,
    ) -> MonitorPosition {
        let position = offset_y(self.anchor.clone(), -height_above_home(size.height, scale));
        clamp_position_to_work_area(Some(position), area, size, scale)
    }

    pub(crate) fn save(&mut self, runtime: &NodeRuntime) -> anyhow::Result<()> {
        if self.moved {
            runtime.set_monitor_position(self.anchor.clone())?;
            self.moved = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::{LogicalSize, PhysicalPosition};

    #[test]
    fn monitor_height_follows_visible_rows_and_caps_the_peer_viewport() {
        let heights = [0, 1, 2, 3, 4, 5, usize::MAX].map(monitor_height);
        assert_eq!(heights, [78, 116, 154, 192, 230, 246, 246]);
    }

    #[test]
    fn monitor_resize_preserves_bottom_on_negative_display_and_clamps_to_work_area() {
        let secondary = PhysicalRect {
            position: PhysicalPosition::new(-1920, -160),
            size: PhysicalSize::new(1920, 1040),
        };
        let primary = PhysicalRect {
            position: PhysicalPosition::new(0, 0),
            size: PhysicalSize::new(5120, 2100),
        };
        let saved = MonitorPosition::new(-800, -50);
        let parked = MonitorPosition::new(-32000, -32000);
        let size = |peers, scale| {
            LogicalSize::new(MONITOR_WIDTH, monitor_height(peers)).to_physical(scale)
        };
        assert!(point_is_in_work_area(&saved, &secondary));
        assert!(!point_is_in_work_area(&saved, &primary));
        assert!(!point_is_in_work_area(&parked, &secondary));
        assert!(!point_is_in_work_area(&parked, &primary));
        assert_eq!(
            clamp_position_to_work_area(Some(saved.clone()), &secondary, size(0, 1.5), 1.5),
            saved,
        );
        assert_eq!(
            clamp_position_to_work_area(None, &primary, size(0, 1.25), 1.25),
            MonitorPosition::new(4667, 1974),
        );
        let base = MonitorPlacement::restore(None, &secondary, size(0, 1.5), 1.5);
        let expanded = base.position_for_size(&secondary, size(5, 1.5), 1.5);
        assert_eq!(base.position.x, expanded.x);
        assert_eq!(base.position.y + 117, expanded.y + 369);
        let saved = MonitorPosition::new(-800, -100);
        let mut near_top =
            MonitorPlacement::restore(Some(saved.clone()), &secondary, size(0, 1.5), 1.5);
        near_top.position = near_top.position_for_size(&secondary, size(5, 1.5), 1.5);
        assert_eq!(near_top.position, MonitorPosition::new(-800, -127));
        near_top.observe_move(near_top.position.clone(), size(5, 1.5).height, 1.5);
        assert!(!near_top.moved);
        assert_eq!(
            near_top.position_for_size(&secondary, size(0, 1.5), 1.5),
            saved
        );
    }

    #[test]
    fn monitor_restores_a_saved_drag_with_any_online_device_count() {
        let area = PhysicalRect {
            position: PhysicalPosition::new(-1920, 0),
            size: PhysicalSize::new(1920, 1080),
        };
        let size = |peers| LogicalSize::new(MONITOR_WIDTH, monitor_height(peers)).to_physical(1.25);
        let mut placement = MonitorPlacement::restore(None, &area, size(5), 1.25);
        let dragged = MonitorPosition::new(-1000, 280);
        placement.observe_move(dragged.clone(), size(5).height, 1.25);
        assert!(placement.moved);

        let anchor = Some(placement.anchor.clone());
        let restarted = MonitorPlacement::restore(anchor.clone(), &area, size(0), 1.25);
        assert_eq!(restarted.position, anchor.clone().unwrap());
        assert_eq!(restarted.position_for_size(&area, size(5), 1.25), dragged);
        assert_eq!(
            MonitorPlacement::restore(anchor, &area, size(5), 1.25).position,
            dragged
        );
        assert!(!restarted.moved);
    }
}
