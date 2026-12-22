//! Tasks and Notes in one tab: a two-part switch on top, as a Mac's
//! segmented control, and the chosen one under it. Each keeps its own file
//! and works as it does in a tab of its own; only the shown one is open.

use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;

use crate::events::AppEvent;
use crate::i18n::tr;
use crate::layout::RectF;
use crate::notes::panel::NotesPanel;
use crate::panels::{Ctx, Live, Panel, PanelId, StripIndicator};
use crate::popups::PopupKind;
use crate::todo::panel::{TodoAction, TodoPanel};
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const SWITCH_H: f32 = 24.0;
const SWITCH_W: f32 = 200.0;
const GAP: f32 = 8.0;

pub struct Both {
    tasks: TodoPanel,
    notes: NotesPanel,
    /// Notes are shown, not tasks.
    on_notes: bool,
    open: bool,
}

impl Both {
    pub fn new() -> Self {
        Self { tasks: TodoPanel::new(), notes: NotesPanel::new(), on_notes: false, open: false }
    }

    fn shown(&self) -> &dyn Panel {
        if self.on_notes { &self.notes } else { &self.tasks }
    }

    fn shown_mut(&mut self) -> &mut dyn Panel {
        if self.on_notes { &mut self.notes } else { &mut self.tasks }
    }

    /// Shows notes or tasks: the other one closes, as a tab left would.
    fn show(&mut self, notes: bool, ctx: &mut Ctx) -> bool {
        if notes == self.on_notes {
            return false;
        }
        if self.open {
            self.shown_mut().on_close(ctx);
        }
        self.on_notes = notes;
        if self.open {
            self.shown_mut().on_open(ctx);
        }
        true
    }
}

/// The switch's two halves in `area`'s top: tasks, then notes.
pub fn halves(area: RectF) -> (RectF, RectF) {
    let w = SWITCH_W.min(area.w);
    let x = area.x + (area.w - w) / 2.0;
    let half = RectF { x, y: area.y, w: w / 2.0, h: SWITCH_H };
    (half, RectF { x: x + w / 2.0, ..half })
}

impl Panel for Both {
    fn id(&self) -> PanelId {
        PanelId::Todo
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.open = true;
        self.shown_mut().on_open(ctx);
    }

    fn on_close(&mut self, ctx: &mut Ctx) {
        self.open = false;
        self.shown_mut().on_close(ctx);
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let (left, right) = halves(area);
        let track = RectF { w: left.w * 2.0, ..left };
        let t = theme.text;
        p.round_rect(track, SWITCH_H / 2.0, crate::config::Rgba(t.0, t.1, t.2, 0x16));
        let chosen = if self.on_notes { right } else { left };
        p.round_rect(chosen.inset(2.0), SWITCH_H / 2.0 - 2.0, crate::config::Rgba(t.0, t.1, t.2, 0x38));
        for (r, words, notes) in [(left, tr("Tasks"), false), (right, tr("Notes"), true)] {
            let on = notes == self.on_notes;
            let st = TextStyle { size: 12.0, weight: if on { 600 } else { 400 }, color: if on { t } else { theme.subtext }, align: Align::Center, ..TextStyle::default() };
            p.text(words, r, &st);
            hits.push(HitRegion { rect: r, action: Action::Todo(TodoAction::Pane(notes)), drag: false });
        }
        let below = RectF { y: area.y + SWITCH_H + GAP, h: (area.h - SWITCH_H - GAP).max(0.0), ..area };
        self.shown_mut().draw(p, below, hits);
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        match a {
            Action::Todo(TodoAction::Pane(notes)) => self.show(*notes, ctx),
            Action::Todo(_) => self.tasks.on_action(a, ctx),
            Action::Note(_) => self.notes.on_action(a, ctx),
            _ => self.shown_mut().on_action(a, ctx),
        }
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        let a = self.tasks.on_event(e, ctx);
        let b = self.notes.on_event(e, ctx);
        a || b
    }

    fn strip_indicator(&self) -> Option<StripIndicator> {
        self.tasks.strip_indicator().or_else(|| self.notes.strip_indicator())
    }

    fn tick_ms(&self) -> Option<u32> {
        self.shown().tick_ms()
    }

    fn on_char(&mut self, c: char, ctx: &mut Ctx) -> bool {
        self.shown_mut().on_char(c, ctx)
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, ctx: &mut Ctx) -> bool {
        self.shown_mut().on_key(key, ctx)
    }

    fn on_press(&mut self, x: f32, y: f32, ctx: &mut Ctx) -> bool {
        self.shown_mut().on_press(x, y, ctx)
    }

    fn on_press_move(&mut self, x: f32, y: f32) {
        self.shown_mut().on_press_move(x, y);
    }

    fn on_press_end(&mut self, let_go: bool, ctx: &mut Ctx) -> bool {
        self.shown_mut().on_press_end(let_go, ctx)
    }

    fn on_hover(&mut self, x: f32, y: f32) {
        self.shown_mut().on_hover(x, y);
    }

    fn holds_open(&self) -> bool {
        self.shown().holds_open()
    }

    fn smooth_wheel(&self) -> bool {
        self.shown().smooth_wheel()
    }

    fn set_scroll(&mut self, offset: f32) {
        self.shown_mut().set_scroll(offset);
    }

    fn glide_request(&mut self) -> Option<crate::ui::glide::Request> {
        self.shown_mut().glide_request()
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
        self.shown_mut().on_wheel(delta)
    }

    fn on_visibility(&mut self, visible: bool) {
        self.tasks.on_visibility(visible);
        self.notes.on_visibility(visible);
    }

    fn take_popups(&mut self) -> Vec<PopupKind> {
        let mut out = self.tasks.take_popups();
        out.extend(self.notes.take_popups());
        out
    }

    fn countdown(&self) -> Option<String> {
        self.tasks.countdown().or_else(|| self.notes.countdown())
    }

    fn holds_notes(&self) -> bool {
        true
    }

    fn live(&self) -> Option<Live> {
        self.tasks.live().or_else(|| self.notes.live())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_sits_centred_on_top_with_tasks_first() {
        let area = RectF { x: 0.0, y: 10.0, w: 600.0, h: 300.0 };
        let (t, n) = halves(area);
        assert_eq!((t.y, t.h), (10.0, SWITCH_H));
        assert!((t.x + t.w * 2.0 / 2.0 - 300.0).abs() < 0.01 + t.w, "around the middle");
        assert_eq!(n.x, t.x + t.w);
        assert!((t.x - (600.0 - SWITCH_W) / 2.0).abs() < 0.01);
    }

    #[test]
    #[ignore = "a picture"]
    fn picture_tasks_and_notes() {
        let mut b = Both::new();
        crate::ui::painter::shot::tab_as("tab-todo-both", PanelId::Todo, |p, area, hits| b.draw(p, area, hits));
        b.on_notes = true;
        crate::ui::painter::shot::tab_as("tab-todo-both-notes", PanelId::Todo, |p, area, hits| b.draw(p, area, hits));
    }

    #[test]
    fn a_narrow_island_gets_a_narrower_switch() {
        let (t, n) = halves(RectF { x: 0.0, y: 0.0, w: 120.0, h: 100.0 });
        assert_eq!(t.w + n.w, 120.0);
    }
}
