use crate::monitor::{
    devices::{MonitorDevice, MonitorDevices, MonitorRowState},
    layout::{DIVIDER_HEIGHT, FRAME_INSET, HOME_HEIGHT, ROW_HEIGHT},
};
use gtk::{cairo, gdk_pixbuf, pango, prelude::*};
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

const INSET: f64 = FRAME_INSET as f64;
const HOME: f64 = HOME_HEIGHT as f64;
const ROW: f64 = ROW_HEIGHT as f64;
const DIVIDER: f64 = DIVIDER_HEIGHT as f64;
const RADIUS: i32 = include!("../../../frontend/src/monitorCornerRadius.json");
const LABELS: [&str; 4] = include!("../../../frontend/src/hardwareMetricLabels.json");
const LOAD_WARNING_PERCENT: f64 = include!("../../../frontend/src/hardwareLoadWarningPercent.json");
const COLORS: [u32; 4] = [0x6b9bff, 0xb18cff, 0x35d0b0, 0xf5b64a];

pub(super) const PEER_TOP: f64 = INSET + HOME + DIVIDER;

type Area = [f64; 4];
type IconKey = (&'static str, i32, u32);

#[derive(Default)]
pub(super) struct Icons(RefCell<HashMap<IconKey, Option<gdk_pixbuf::Pixbuf>>>);

impl Icons {
    fn get(&self, name: &'static str, pixels: i32, color: u32) -> Option<gdk_pixbuf::Pixbuf> {
        self.0
            .borrow_mut()
            .entry((name, pixels, color))
            .or_insert_with(|| load_icon(name, pixels, color))
            .clone()
    }
}

fn load_icon(name: &str, size: i32, color: u32) -> Option<gdk_pixbuf::Pixbuf> {
    static PATHS: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    let paths = PATHS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../frontend/src/deviceIconPaths.json"))
            .expect("有效的设备图标资源")
    });
    let style = if matches!(name, "apple-outline" | "penguin" | "window-grid" | "globe") {
        format!("fill='#{color:06x}'")
    } else {
        format!("fill='none' stroke='#{color:06x}' stroke-width='1.9' stroke-linecap='round' stroke-linejoin='round'")
    };
    let mut svg = format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' {style}>");
    for path in paths.get(name)? {
        use std::fmt::Write;
        write!(svg, "<path d='{path}'/>").ok()?;
    }
    svg.push_str("</svg>");
    let loader = gdk_pixbuf::PixbufLoader::with_type("svg").ok()?;
    loader.set_size(size, size);
    loader.write(svg.as_bytes()).ok()?;
    loader.close().ok()?;
    loader.pixbuf()
}

pub(super) fn peer_area_height(canvas: &gtk::DrawingArea) -> f64 {
    (f64::from(canvas.allocated_height()) - PEER_TOP - INSET).max(0.0)
}

pub(super) struct Paint<'a> {
    pub devices: &'a MonitorDevices,
    pub locked: bool,
    pub offset: f64,
    pub hovered: Option<usize>,
}

pub(super) fn draw(
    widget: &gtk::DrawingArea,
    cr: &cairo::Context,
    icons: &Icons,
    view: Option<Paint<'_>>,
) -> Result<(), cairo::Error> {
    let width = f64::from(widget.allocated_width());
    let height = f64::from(widget.allocated_height());
    cr.save()?;
    cr.set_operator(cairo::Operator::Clear);
    cr.paint()?;
    cr.restore()?;
    let background = cairo::LinearGradient::new(0.0, 0.0, 0.0, height);
    for (at, rgb, alpha) in [(0.0, 0x172339, 0.84), (1.0, 0x0a111e, 0.86)] {
        let [r, g, b] = rgb_values(rgb);
        background.add_color_stop_rgba(at, r, g, b, alpha);
    }
    rounded(cr, [0.5, 0.5, width - 1.0, height - 1.0], f64::from(RADIUS));
    cr.set_source(&background)?;
    cr.fill_preserve()?;
    source(cr, 0xb9d0f5, 0.2);
    cr.set_line_width(1.0);
    cr.stroke()?;

    let Some(view) = view else { return Ok(()) };
    let painter = Painter {
        widget,
        cr,
        icons,
        width,
    };
    painter.row(&view.devices.home, INSET, view.hovered == Some(0))?;
    painter.divider(view.devices.peers.len(), view.locked)?;

    let viewport = peer_area_height(widget);
    cr.save()?;
    cr.rectangle(INSET, PEER_TOP, width - 2.0 * INSET, viewport);
    cr.clip();
    let first = (view.offset / ROW) as usize;
    for (index, device) in view.devices.peers.iter().enumerate().skip(first) {
        let y = PEER_TOP + index as f64 * ROW - view.offset;
        if y >= PEER_TOP + viewport {
            break;
        }
        painter.row(device, y, view.hovered == Some(index + 1))?;
    }
    if view.devices.peers.len() as f64 * ROW - view.offset > viewport + 1.0 {
        let bottom = PEER_TOP + viewport;
        let fade = cairo::LinearGradient::new(0.0, bottom - 28.0, 0.0, bottom);
        let [r, g, b] = rgb_values(0x0b121f);
        fade.add_color_stop_rgba(0.0, r, g, b, 0.0);
        fade.add_color_stop_rgba(1.0, r, g, b, 0.95);
        cr.rectangle(INSET, bottom - 28.0, width - 2.0 * INSET, 28.0);
        cr.set_source(&fade)?;
        cr.fill()?;
    }
    cr.restore()
}

struct Painter<'a> {
    widget: &'a gtk::DrawingArea,
    cr: &'a cairo::Context,
    icons: &'a Icons,
    width: f64,
}

impl Painter<'_> {
    fn row(&self, device: &MonitorDevice, y: f64, hovered: bool) -> Result<(), cairo::Error> {
        use MonitorRowState::*;
        let state = device.state;
        let home = state == Home;
        let height = if home { HOME } else { ROW };
        let middle = y + height / 2.0;
        let body = [INSET, y, self.width - 2.0 * INSET, height];
        if home {
            let high = cairo::LinearGradient::new(INSET, 0.0, self.width - INSET, 0.0);
            let [r, g, b] = rgb_values(0x7ea2ff);
            for (at, alpha) in [(0.0, 0.17), (0.48, 0.05), (0.8, 0.0)] {
                high.add_color_stop_rgba(at, r, g, b, alpha);
            }
            rounded(self.cr, body, 7.0);
            self.cr.set_source(&high)?;
            self.cr.fill_preserve()?;
            source(self.cr, 0x7ea2ff, 0.14);
            self.cr.stroke()?;
        }
        if hovered {
            self.fill(body, 7.0, 0xffffff, 0.05)?;
        }
        let rail = match state {
            Home => 0x8eaaff,
            Online => 0x3ddc97,
            Stale => 0xf0b03c,
            Web => 0x8b7bd8,
        };
        let rail_height = if home { 26.0 } else { 20.0 };
        self.fill(
            [INSET, middle - rail_height / 2.0, 3.0, rail_height],
            2.0,
            rail,
            1.0,
        )?;
        let (glyph_bg, glyph_color, alpha) = match state {
            Home => (0x7ea2ff, 0xdce7ff, 0.20),
            _ => (0xffffff, 0xb7cae6, 0.07),
        };
        self.fill(
            [INSET + 11.0, middle - 11.0, 22.0, 22.0],
            6.0,
            glyph_bg,
            alpha,
        )?;
        let name = match (state, device.platform.as_str()) {
            (Web, _) => "globe",
            (_, "macos") => "apple-outline",
            (_, "linux") => "penguin",
            (_, "windows") => "window-grid",
            (_, "android" | "ios") => "phone",
            _ => "monitor",
        };
        self.icon(name, INSET + 15.5, middle - 6.5, 13, glyph_color)?;

        let net_right = self.width - INSET - 6.0;
        let columns = net_right - 46.0 - 8.0 - 92.0;
        let name_area = (columns - 8.0 - 48.0 - if state == Stale { 32.0 } else { 0.0 }).max(0.0);
        let (font, color) = match state {
            Home => ("Sans Semi-Bold 12px", 0xf3f8ff),
            _ => ("Sans 11.5px", 0xcbd9ec),
        };
        let name_width = self.text(
            &device.name,
            [48.0, middle, name_area],
            font,
            color,
            pango::Alignment::Left,
        );
        if state == Stale {
            let left = 54.0 + name_width;
            self.fill([left, middle - 7.0, 26.0, 14.0], 7.0, 0xf0b03c, 0.16)?;
            self.text(
                "过期",
                [left, middle, 26.0],
                "Sans Semi-Bold 8px",
                0xffd79a,
                pango::Alignment::Center,
            );
        }
        if state == Web {
            self.text(
                "网页会话",
                [columns, middle, 92.0],
                "Sans 8.5px",
                0x99acc6,
                pango::Alignment::Right,
            );
        } else {
            self.metrics(device, columns, middle)?;
        }
        if state == Web {
            self.text(
                "—",
                [net_right - 46.0, middle, 46.0],
                "Monospace 8.5px",
                0x8298b9,
                pango::Alignment::Right,
            );
        } else {
            let left = net_right - 46.0;
            let (ink, arrow_ink) = if state == Stale {
                (0x647b9c, 0x586d8a)
            } else {
                (0xa0b5d2, 0x8298b9)
            };
            for (y, arrow, rate) in [
                (middle - 6.0, "↑", device.metrics.upload),
                (middle + 6.0, "↓", device.metrics.download),
            ] {
                self.text(
                    arrow,
                    [left, y, 7.0],
                    "Monospace 8.5px",
                    arrow_ink,
                    pango::Alignment::Center,
                );
                self.text(
                    &compact_rate(rate),
                    [left + 9.0, y, 37.0],
                    "Monospace 8.5px",
                    ink,
                    pango::Alignment::Left,
                );
            }
        }
        Ok(())
    }

    fn metrics(&self, device: &MonitorDevice, x: f64, middle: f64) -> Result<(), cairo::Error> {
        let home = device.state == MonitorRowState::Home;
        let stale = device.state == MonitorRowState::Stale;
        let alpha = if stale { 0.55 } else { 1.0 };
        let top = middle - if home { 13.0 } else { 17.5 };
        for (index, value) in device.metrics.percentages.iter().copied().enumerate() {
            let x = x + 24.0 * index as f64;
            if home {
                self.text(
                    LABELS[index],
                    [x, top - 5.0, 20.0],
                    "Sans 7.5px",
                    0x97abc8,
                    pango::Alignment::Center,
                );
            }
            self.fill(
                [x + 5.0, top, 10.0, 24.0],
                2.0,
                0xa0badc,
                if value.is_some() { 0.14 } else { 0.06 } * alpha,
            )?;
            if let Some(value) = value {
                let height = (24.0 * value / 100.0).max(2.0);
                let y = top + 24.0 - height;
                self.fill([x + 5.0, y, 10.0, height], 2.0, COLORS[index], alpha)?;
                if value >= LOAD_WARNING_PERCENT {
                    self.fill([x + 6.0, y, 8.0, 2.0], 1.0, 0xffffff, alpha)?;
                }
            }
            let text = value.map_or_else(|| "—".into(), |value| format!("{:.0}%", value.round()));
            self.text(
                &text,
                [x, top + 29.0, 20.0],
                "Monospace 7.5px",
                if stale { 0x8194b0 } else { 0x91a4c0 },
                pango::Alignment::Center,
            );
        }
        self.fill([x, top + 34.0, 92.0, 1.0], 0.0, 0xb9d0f5, 0.12 * alpha)
    }

    fn divider(&self, count: usize, locked: bool) -> Result<(), cairo::Error> {
        let y = INSET + HOME + DIVIDER / 2.0;
        let center = self.width / 2.0;
        let right = self.width - INSET - 2.0;
        let lock_width = if locked { 38.0 } else { 20.0 };
        let gap = if count == 0 { 0.0 } else { 34.0 };
        self.fill(
            [INSET + 2.0, y, center - INSET - 2.0 - gap, 1.0],
            0.0,
            0xb9d0f5,
            0.16,
        )?;
        self.fill(
            [
                center + gap,
                y,
                right - lock_width - 7.0 - center - gap,
                1.0,
            ],
            0.0,
            0xb9d0f5,
            0.16,
        )?;
        if count != 0 {
            self.text(
                &format!("其他设备 · {count}"),
                [center - gap, y, 2.0 * gap],
                "Sans 8px",
                0x9aafcd,
                pango::Alignment::Center,
            );
        }
        if locked {
            self.fill(
                [right - lock_width, y - 7.5, lock_width, 15.0],
                7.5,
                0xf0b03c,
                0.21,
            )?;
            self.text(
                "锁定",
                [right - 23.0, y, 20.0],
                "Sans Semi-Bold 8px",
                0xffd79a,
                pango::Alignment::Center,
            );
            self.icon("lock", right - 33.0, y - 5.0, 10, 0xffd79a)
        } else {
            self.icon("lock-open", right - 15.0, y - 5.0, 10, 0x8ba0ba)
        }
    }

    fn icon(
        &self,
        name: &'static str,
        x: f64,
        y: f64,
        size: i32,
        color: u32,
    ) -> Result<(), cairo::Error> {
        let scale = self.widget.scale_factor();
        if let Some(pixbuf) = self.icons.get(name, size * scale, color) {
            self.cr.save()?;
            self.cr.translate(x, y);
            self.cr
                .scale(1.0 / f64::from(scale), 1.0 / f64::from(scale));
            self.cr.set_source_pixbuf(&pixbuf, 0.0, 0.0);
            self.cr.paint()?;
            self.cr.restore()?;
        }
        Ok(())
    }

    fn text(
        &self,
        value: &str,
        [x, y, width]: [f64; 3],
        font: &str,
        rgb: u32,
        align: pango::Alignment,
    ) -> f64 {
        // GTK 使用 NUL 结尾的字符串。保留名称中该字符之后的内容。
        let sanitized;
        let value = if value.contains('\0') {
            sanitized = value.replace('\0', "\u{FFFD}");
            sanitized.as_str()
        } else {
            value
        };
        let layout = self.widget.create_pango_layout(Some(value));
        layout.set_font_description(Some(&pango::FontDescription::from_string(font)));
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_single_paragraph_mode(true);
        layout.set_width((width * f64::from(pango::SCALE)) as i32);
        layout.set_alignment(align);
        let attrs = pango::AttrList::new();
        let [r, g, b] = rgb_values(rgb);
        attrs.insert(pango::AttrColor::new_foreground(
            (r * 65535.0) as u16,
            (g * 65535.0) as u16,
            (b * 65535.0) as u16,
        ));
        layout.set_attributes(Some(&attrs));
        let (text_width, text_height) = layout.pixel_size();
        gtk::render_layout(
            &self.widget.style_context(),
            self.cr,
            x,
            y - f64::from(text_height) / 2.0,
            &layout,
        );
        f64::from(text_width)
    }

    fn fill(&self, area: Area, radius: f64, rgb: u32, alpha: f64) -> Result<(), cairo::Error> {
        rounded(self.cr, area, radius);
        source(self.cr, rgb, alpha);
        self.cr.fill()
    }
}

fn compact_rate(value: Option<u64>) -> String {
    match value {
        Some(value) if value >= 1 << 30 => format!("{:.1}G", value as f64 / (1u64 << 30) as f64),
        Some(value) if value >= 1 << 20 => format!("{:.1}M", value as f64 / (1u64 << 20) as f64),
        Some(value) if value >= 1024 => format!("{}K", (value + 512) / 1024),
        Some(value) => format!("{value}B"),
        None => "—".into(),
    }
}

fn rgb_values(rgb: u32) -> [f64; 3] {
    [16, 8, 0].map(|shift| f64::from((rgb >> shift) & 255) / 255.0)
}

fn source(cr: &cairo::Context, rgb: u32, alpha: f64) {
    let [r, g, b] = rgb_values(rgb);
    cr.set_source_rgba(r, g, b, alpha);
}

fn rounded(cr: &cairo::Context, [x, y, width, height]: Area, radius: f64) {
    let radius = radius.min(width / 2.0).min(height / 2.0);
    if radius <= 0.0 {
        cr.rectangle(x, y, width.max(0.0), height.max(0.0));
        return;
    }
    let turn = std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -turn, 0.0);
    cr.arc(x + width - radius, y + height - radius, radius, 0.0, turn);
    cr.arc(x + radius, y + height - radius, radius, turn, 2.0 * turn);
    cr.arc(x + radius, y + radius, radius, 2.0 * turn, 3.0 * turn);
    cr.close_path();
}
