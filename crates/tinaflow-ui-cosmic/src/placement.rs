use eframe::egui::{pos2, vec2, Pos2, Rect, Vec2};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{AtomEnum, ConnectionExt as _},
    },
};

pub(super) struct Anchor {
    work_area: Rect,
    pointer: Option<Pos2>,
}

impl Anchor {
    pub(super) fn query_x11() -> Option<Self> {
        let (connection, index) = x11rb::connect(None).ok()?;
        let screen = &connection.setup().roots[index];
        let root = screen.root;
        let pointer = connection
            .query_pointer(root)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .filter(|reply| reply.same_screen)
            .map(|reply| pos2(reply.root_x.into(), reply.root_y.into()));
        let monitors = connection
            .randr_get_monitors(root, true)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.monitors)
            .unwrap_or_default();
        let monitors = monitors.iter().map(|monitor| {
            (
                Rect::from_min_size(
                    pos2(monitor.x.into(), monitor.y.into()),
                    vec2(monitor.width.into(), monitor.height.into()),
                ),
                monitor.primary,
            )
        });
        let root_area = Rect::from_min_size(
            Pos2::ZERO,
            vec2(
                screen.width_in_pixels.into(),
                screen.height_in_pixels.into(),
            ),
        );
        let bounds = choose_monitor(pointer, monitors).unwrap_or(root_area);
        let work_area = (|| {
            let desktop = cardinal_property(&connection, root, b"_NET_CURRENT_DESKTOP", 0, 1)?;
            let offset = desktop.first()?.checked_mul(4)?;
            let area = cardinal_property(&connection, root, b"_NET_WORKAREA", offset, 4)?;
            let [x, y, width, height] = area.as_slice() else {
                return None;
            };
            let area = Rect::from_min_size(
                pos2(*x as i32 as f32, *y as i32 as f32),
                vec2(*width as f32, *height as f32),
            )
            .intersect(bounds);
            area.is_positive().then_some(area)
        })()
        .unwrap_or(bounds);
        Some(Self { work_area, pointer })
    }

    pub(super) fn layout(&self, size: Vec2, scale: f32) -> (Pos2, Vec2) {
        let bounds = Rect::from_min_max(self.work_area.min / scale, self.work_area.max / scale);
        let pointer = self.pointer.map(|pointer| pointer / scale);
        position(bounds, pointer, size)
    }
}

fn cardinal_property(
    connection: &impl Connection,
    root: u32,
    name: &[u8],
    offset: u32,
    count: u32,
) -> Option<Vec<u32>> {
    let atom = connection.intern_atom(true, name).ok()?.reply().ok()?.atom;
    if atom == 0 {
        return None;
    }
    let reply = connection
        .get_property(false, root, atom, AtomEnum::CARDINAL, offset, count)
        .ok()?
        .reply()
        .ok()?;
    let values = reply.value32()?;
    Some(values.collect())
}

fn choose_monitor(
    pointer: Option<Pos2>,
    monitors: impl Iterator<Item = (Rect, bool)>,
) -> Option<Rect> {
    let mut best = None;
    for (bounds, primary) in monitors {
        if pointer.is_some_and(|pointer| bounds.contains(pointer)) {
            return Some(bounds);
        }
        if best.is_none() || primary {
            best = Some(bounds);
        }
    }
    best
}

fn position(bounds: Rect, pointer: Option<Pos2>, preferred: Vec2) -> (Pos2, Vec2) {
    const GUTTER: f32 = 8.0;
    const GAP: f32 = 12.0;
    const PANEL: f32 = 32.0;
    let inset = vec2(GUTTER, GUTTER).min(bounds.size() / 2.0);
    let inner = Rect::from_min_max(bounds.min + inset, bounds.max - inset);
    let size = preferred.min(inner.size().max(Vec2::splat(1.0)));
    let last = (inner.max - size).max(inner.min);
    let target = match pointer {
        Some(pointer) => {
            let below = pointer.y + GAP;
            let above = pointer.y - GAP - size.y;
            let y = if below > last.y && above >= inner.min.y {
                above
            } else {
                below
            };
            pos2(pointer.x - size.x + 24.0, y)
        }
        None => pos2(last.x, bounds.top() + PANEL + GUTTER),
    };
    (target.clamp(inner.min, last), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Vec2 = vec2(400.0, 300.0);

    fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 900.0))
    }

    #[test]
    fn anchors_below_tray_cursor_and_clamps_right_edge() {
        assert_eq!(
            position(screen(), Some(pos2(1188.0, 20.0)), SIZE),
            (pos2(792.0, 32.0), SIZE)
        );
    }

    #[test]
    fn flips_above_a_bottom_panel_and_clamps_left_edge() {
        assert_eq!(
            position(screen(), Some(pos2(4.0, 880.0)), SIZE),
            (pos2(8.0, 568.0), SIZE)
        );
    }

    #[test]
    fn falls_back_to_top_right_on_an_offset_monitor() {
        let secondary = screen().translate(vec2(-1200.0, 50.0));
        assert_eq!(position(secondary, None, SIZE), (pos2(-408.0, 90.0), SIZE));
        let monitors = [(screen(), true), (secondary, false)];
        assert_eq!(
            choose_monitor(Some(pos2(-300.0, 80.0)), monitors.into_iter()),
            Some(secondary)
        );
        assert_eq!(choose_monitor(None, monitors.into_iter()), Some(screen()));
        assert_eq!(choose_monitor(None, std::iter::empty()), None);
    }

    #[test]
    fn shrinks_to_fit_small_work_areas_and_accounts_for_display_scale() {
        let anchor = Anchor {
            work_area: Rect::from_min_size(pos2(0.0, 60.0), vec2(600.0, 520.0)),
            pointer: Some(pos2(590.0, 40.0)),
        };
        assert_eq!(
            anchor.layout(SIZE, 2.0),
            (pos2(8.0, 38.0), vec2(284.0, 244.0))
        );
    }
}
