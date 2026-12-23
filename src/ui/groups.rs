//! Tabs in five labelled groups (`[island] tab_groups`): Now, Search, Plan,
//! Files and System across the top, and a switch over the open group's tabs
//! under it. Every tab stays a panel of its own, so keys, notifications and
//! the search key still go straight to theirs; only the row is drawn
//! differently, and the panels are put in group order (`arranged`).
//!
//! Twelve icons in a row are hard to tell apart; a few labelled tabs are
//! not (Apple's HIG on tab bars, NN/g on tabs).

use std::cell::RefCell;

use crate::config::Rgba;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::panels::PanelId;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::ui::tabs::TAB_ROW_HEIGHT;

pub struct Group {
    /// Its name, in English: translate it with `tr`.
    pub name: &'static str,
    pub glyph: char,
    members: &'static [PanelId],
}

pub const GROUPS: [Group; 5] = [
    Group { name: k!("Now"), glyph: '\u{E8D6}', members: &[PanelId::Music, PanelId::Notifications] },
    Group { name: k!("Search"), glyph: '\u{E721}', members: &[PanelId::Search, PanelId::Ai] },
    Group { name: k!("Plan"), glyph: '\u{E787}', members: &[PanelId::Calendar, PanelId::Todo, PanelId::Notes] },
    Group { name: k!("Files"), glyph: '\u{E8B7}', members: &[PanelId::Shelf, PanelId::Clipboard] },
    Group {
        name: k!("System"),
        glyph: '\u{E770}',
        members: &[PanelId::Widgets, PanelId::Tools, PanelId::TaskMgr, PanelId::ScreenTime, PanelId::Controls, PanelId::Wallpapers],
    },
];

/// Room kept on both sides of the row, as `tabs.rs` keeps it.
const SIDE: f32 = 44.0;
const CELL_MAX: f32 = 92.0;
const CELL_H: f32 = 28.0;
const PANEL_INSET: f32 = 16.0;
const SWITCH_H: f32 = 24.0;
const SWITCH_PAD: f32 = 24.0;
const GAP: f32 = 8.0;

/// The group a tab is in.
pub fn group_of(id: PanelId) -> usize {
    GROUPS.iter().position(|g| g.members.contains(&id)).unwrap_or(GROUPS.len() - 1)
}

/// `order` with each group's tabs together, the groups in their own order
/// and the tabs of one group in the order the user gave them.
pub fn arranged(order: &[PanelId]) -> Vec<PanelId> {
    let mut out = order.to_vec();
    out.sort_by_key(|id| group_of(*id));
    out
}

/// The groups that have a tab, each with its tabs.
pub fn present(order: &[PanelId]) -> Vec<(usize, Vec<PanelId>)> {
    (0..GROUPS.len())
        .map(|g| (g, order.iter().copied().filter(|id| group_of(*id) == g).collect::<Vec<_>>()))
        .filter(|(_, tabs)| !tabs.is_empty())
        .collect()
}

thread_local! {
    /// The tab each group showed last: a group opens on it again.
    static LAST: RefCell<[Option<PanelId>; 5]> = const { RefCell::new([None; 5]) };
}

/// The tab a click on group `g` opens: the one it showed last, else its first.
fn opens(g: usize, tabs: &[PanelId]) -> PanelId {
    LAST.with(|l| l.borrow()[g]).filter(|id| tabs.contains(id)).unwrap_or(tabs[0])
}

/// Where `n` group tabs go: the first one's left edge and each one's width.
fn row(full: RectF, n: usize) -> (f32, f32) {
    let n = n.max(1) as f32;
    let step = ((full.w - 2.0 * SIDE) / n).min(CELL_MAX);
    (full.x + (full.w - n * step) / 2.0, step)
}

/// The switch's parts for labels `widths` wide, centred in `area`'s top.
/// Too many for the room: all as wide.
fn segments(area: RectF, widths: &[f32]) -> Vec<RectF> {
    let wanted: Vec<f32> = widths.iter().map(|w| w + SWITCH_PAD).collect();
    let total: f32 = wanted.iter().sum();
    let fit: Vec<f32> = if total <= area.w { wanted } else { vec![area.w / widths.len().max(1) as f32; widths.len()] };
    let mut x = area.x + (area.w - fit.iter().sum::<f32>()) / 2.0;
    fit.iter()
        .map(|w| {
            let r = RectF { x, y: area.y, w: *w, h: SWITCH_H };
            x += w;
            r
        })
        .collect()
}

/// Draws the groups across the top, and the open group's switch when it has
/// more than one tab; returns the area left for the tab.
pub fn draw_groups(p: &mut Painter, full: RectF, order: &[PanelId], active: PanelId, hits: &mut Vec<HitRegion>) -> RectF {
    let theme = p.theme.clone();
    let groups = present(order);
    let open = group_of(active);
    LAST.with(|l| l.borrow_mut()[open] = Some(active));
    let (mut x, step) = row(full, groups.len());
    let y = full.y + (TAB_ROW_HEIGHT - CELL_H) / 2.0 + 4.0;
    let t = theme.text;
    for (g, tabs) in &groups {
        let cell = RectF { x: x + 2.0, y, w: step - 4.0, h: CELL_H };
        let on = *g == open;
        if on {
            p.round_rect(cell, CELL_H / 2.0, Rgba(t.0, t.1, t.2, 0x24));
        }
        let color = if on { theme.text } else { theme.subtext };
        let st = TextStyle { size: 12.0, weight: if on { 600 } else { 400 }, color, align: Align::Left, ..TextStyle::default() };
        let name = tr(GROUPS[*g].name);
        let icon_w = 16.0;
        let text_w = p.text_width(name, &st).ceil().min(cell.w - icon_w - 18.0);
        let inner = icon_w + 6.0 + text_w;
        let left = cell.x + (cell.w - inner) / 2.0;
        p.icon(GROUPS[*g].glyph, RectF { x: left, w: icon_w, ..cell }, 13.0, color);
        p.text(name, RectF { x: left + icon_w + 6.0, w: text_w + 1.0, ..cell }, &st);
        p.light_as(cell, CELL_H / 2.0);
        hits.push(HitRegion { rect: cell, action: Action::SelectTab(opens(*g, tabs)), drag: false });
        x += step;
    }
    let mut area = RectF {
        x: full.x + PANEL_INSET,
        y: full.y + TAB_ROW_HEIGHT + 6.0,
        w: full.w - 2.0 * PANEL_INSET,
        h: full.h - TAB_ROW_HEIGHT - 6.0 - PANEL_INSET,
    };
    let tabs = groups.iter().find(|(g, _)| *g == open).map(|(_, tabs)| tabs.clone()).unwrap_or_default();
    if tabs.len() > 1 {
        let st = |on: bool| TextStyle { size: 12.0, weight: if on { 600 } else { 400 }, color: if on { t } else { theme.subtext }, align: Align::Center, ..TextStyle::default() };
        let widths: Vec<f32> = tabs.iter().map(|id| p.text_width(tr(id.title()), &st(true)).ceil()).collect();
        let parts = segments(area, &widths);
        let track = RectF { x: parts[0].x, w: parts.iter().map(|r| r.w).sum(), ..parts[0] };
        p.round_rect(track, SWITCH_H / 2.0, Rgba(t.0, t.1, t.2, 0x16));
        for (id, r) in tabs.iter().zip(&parts) {
            let on = *id == active;
            if on {
                p.round_rect(r.inset(2.0), SWITCH_H / 2.0 - 2.0, Rgba(t.0, t.1, t.2, 0x38));
            }
            p.text(tr(id.title()), *r, &st(on));
            hits.push(HitRegion { rect: *r, action: Action::SelectTab(*id), drag: false });
        }
        area.y += SWITCH_H + GAP;
        area.h = (area.h - SWITCH_H - GAP).max(0.0);
    }
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [PanelId; 12] = [
        PanelId::Music,
        PanelId::Search,
        PanelId::Ai,
        PanelId::Calendar,
        PanelId::Todo,
        PanelId::Widgets,
        PanelId::Tools,
        PanelId::Shelf,
        PanelId::TaskMgr,
        PanelId::ScreenTime,
        PanelId::Clipboard,
        PanelId::Notifications,
    ];

    #[test]
    fn every_tab_has_one_group() {
        for id in ALL.iter().chain(&[PanelId::Notes, PanelId::Controls, PanelId::Wallpapers]) {
            assert_eq!(GROUPS.iter().filter(|g| g.members.contains(id)).count(), 1, "{id:?}");
        }
    }

    #[test]
    fn tabs_are_put_together_by_group_keeping_the_users_order() {
        let order = arranged(&ALL);
        assert_eq!(
            order,
            [
                PanelId::Music,
                PanelId::Notifications,
                PanelId::Search,
                PanelId::Ai,
                PanelId::Calendar,
                PanelId::Todo,
                PanelId::Shelf,
                PanelId::Clipboard,
                PanelId::Widgets,
                PanelId::Tools,
                PanelId::TaskMgr,
                PanelId::ScreenTime,
            ]
        );
        assert_eq!(arranged(&[PanelId::Ai, PanelId::Search]), [PanelId::Ai, PanelId::Search]);
    }

    #[test]
    fn groups_without_tabs_are_left_out() {
        let shown = present(&[PanelId::Music, PanelId::Clipboard]);
        assert_eq!(shown, [(0, vec![PanelId::Music]), (3, vec![PanelId::Clipboard])]);
    }

    #[test]
    fn a_group_opens_on_the_tab_it_showed_last() {
        let tabs = [PanelId::Shelf, PanelId::Clipboard];
        LAST.with(|l| l.borrow_mut()[3] = None);
        assert_eq!(opens(3, &tabs), PanelId::Shelf);
        LAST.with(|l| l.borrow_mut()[3] = Some(PanelId::Clipboard));
        assert_eq!(opens(3, &tabs), PanelId::Clipboard);
        // A tab switched off since: the first.
        assert_eq!(opens(3, &[PanelId::Shelf]), PanelId::Shelf);
    }

    #[test]
    fn the_row_leaves_room_at_the_sides() {
        let full = RectF { x: 0.0, y: 0.0, w: 520.0, h: 260.0 };
        let (x, step) = row(full, 5);
        assert!(x >= SIDE && x + 5.0 * step <= 520.0 - SIDE + 0.01);
        assert_eq!(row(RectF { w: 800.0, ..full }, 5).1, CELL_MAX);
    }

    #[test]
    fn a_switch_too_wide_for_its_room_is_shared_evenly() {
        let area = RectF { x: 10.0, y: 0.0, w: 300.0, h: 100.0 };
        let fits = segments(area, &[40.0, 60.0]);
        assert_eq!((fits[0].w, fits[1].w), (64.0, 84.0));
        assert!((fits[0].x - (10.0 + (300.0 - 148.0) / 2.0)).abs() < 0.01);
        let squeezed = segments(area, &[100.0, 100.0, 100.0]);
        assert!(squeezed.iter().all(|r| (r.w - 100.0).abs() < 0.01));
        assert!((squeezed[2].x + squeezed[2].w - 310.0).abs() < 0.01);
    }

    #[test]
    #[ignore = "a picture"]
    fn picture_grouped_tabs() {
        for (name, active) in [("tab-groups", PanelId::Clipboard), ("tab-groups-system", PanelId::TaskMgr), ("tab-groups-now", PanelId::Music)] {
            crate::ui::painter::shot::clear(name, 536, 260, |p| {
                let full = RectF { x: 0.0, y: 0.0, w: 536.0, h: 260.0 };
                draw_groups(p, full, &arranged(&ALL), active, &mut Vec::new());
            });
        }
    }
}
