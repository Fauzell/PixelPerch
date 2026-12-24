//! The History of Hermes' work drawn as a terminal app such as lazygit
//! (owner's fork): two framed panes side by side, topics on the left and
//! the steps of the chosen topic on the right, monospace rows, a bar on the
//! row in hand, the whole text of the chosen step below, and the keys at
//! the foot. The keyboard drives it (arrows or j/k, Tab, Enter, c, r, Esc);
//! the mouse picks rows and scrolls panes. Data comes from `history.rs`.

use std::time::{Duration, Instant};

use chrono::TimeZone;

use super::CmdAction;
use super::history::{self, History, Kind, Moment, Thread, Topic};
use crate::events::EventSender;
use crate::layout::RectF;
use crate::ui::hit::{Action, HitRegion};
use crate::config::Rgba;
use crate::ui::painter::{Align, Painter, TextStyle};

const PAD: f32 = 14.0;
const ROW: f32 = 19.0;
const TITLE: f32 = 22.0;
const FOOT: f32 = 18.0;
const TEXT: f32 = 10.5;
/// Times, counts and keys.
const SMALL: f32 = 9.5;
/// The chosen step's whole text, under the steps.
const DETAIL_LINES: f32 = 3.0;
const DETAIL_LINE: f32 = 15.0;
const WHEEL_ROWS: f32 = 3.0;
/// A topic picked by moving through the list is read once moving stops.
const SETTLE: Duration = Duration::from_millis(220);
/// While Hermes works on the topic in view, it is read again this often.
const LIVE: Duration = Duration::from_millis(2500);
/// And the list of topics this often.
const LIVE_TOPICS: Duration = Duration::from_secs(10);
/// Colours of a terminal: what was asked, a tool run, what Hermes said.
const RUN: Rgba = Rgba(0xE5, 0xC0, 0x7B, 0xFF);
const SAY: Rgba = Rgba(0x98, 0xC3, 0x79, 0xFF);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Topics,
    Steps,
}

/// A key, as the History reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Tab, Left/Right, h/l.
    Pane(Option<Pane>),
    Enter,
    Continue,
    Refresh,
    Back,
}

/// What a key or click asks of the talk around the History.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    Redraw,
    /// Go on talking about the topic in view.
    Continue,
    /// Back to the talk.
    Back,
}

struct Steps {
    key: String,
    moments: Vec<Moment>,
    thread: Option<Thread>,
}

#[derive(Default)]
pub struct HistoryView {
    topics: Option<Result<Vec<Topic>, String>>,
    steps: Option<Result<Steps, String>>,
    /// The topic whose steps are asked for or shown.
    wanted: Option<String>,
    sel: usize,
    step: usize,
    pane: Pane,
    scroll: [f32; 2],
    /// The steps follow the newest one until moved through by hand.
    follow: bool,
    lists: [RectF; 2],
    over: Option<usize>,
    loading_topics: bool,
    loading_steps: bool,
    topics_at: Option<Instant>,
    steps_at: Option<Instant>,
    /// When the topic in hand changed, to read its steps once moving stops.
    moved_at: Option<Instant>,
    /// The Island's topic is first wanted when Hermes is at work.
    prefer_here: bool,
}

fn faint(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn mono(size: f32, color: Rgba) -> TextStyle {
    TextStyle { size, color, mono: true, ..TextStyle::default() }
}

fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// The first row to show so that row `i` is in a view of `rows` rows.
fn scrolled_to(scroll: f32, i: usize, rows: f32) -> f32 {
    let top = i as f32 * ROW;
    scroll.min(top).max(top + ROW - rows * ROW).max(0.0)
}

/// `at` moved by `by` rows in a list of `n`, kept inside it.
fn moved(at: usize, by: isize, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    (at as isize + by).clamp(0, n as isize - 1) as usize
}

impl HistoryView {
    /// Opens on the topics; while Hermes works, on the Island's topic.
    pub fn open(&mut self, busy: bool, tx: &EventSender) {
        self.prefer_here = busy;
        self.pane = if busy { Pane::Steps } else { Pane::Topics };
        self.load_topics(busy, tx);
        if let Some(key) = self.wanted.clone() {
            self.load_steps(key, busy, tx);
        }
    }

    fn load_topics(&mut self, busy: bool, tx: &EventSender) {
        self.loading_topics = true;
        self.topics_at = Some(Instant::now());
        history::load_topics(busy, tx.clone());
    }

    fn load_steps(&mut self, key: String, busy: bool, tx: &EventSender) {
        self.loading_steps = true;
        self.steps_at = Some(Instant::now());
        self.wanted = Some(key.clone());
        history::load_steps(key, busy, tx.clone());
    }

    fn topic_list(&self) -> &[Topic] {
        match &self.topics {
            Some(Ok(t)) => t,
            _ => &[],
        }
    }

    fn moments(&self) -> &[Moment] {
        match &self.steps {
            Some(Ok(s)) if Some(&s.key) == self.wanted.as_ref() => &s.moments,
            _ => &[],
        }
    }

    /// The topic in view, to go on talking about, with its steps.
    pub fn thread(&self) -> Option<(&Thread, &[Moment])> {
        match &self.steps {
            Some(Ok(Steps { thread: Some(t), moments, key })) if Some(key) == self.wanted.as_ref() => Some((t, moments)),
            _ => None,
        }
    }

    /// Shows these topics and the first one's steps, asking nothing (pictures).
    #[cfg(test)]
    pub fn show(&mut self, topics: Vec<Topic>, moments: Vec<Moment>, thread: Option<Thread>, pane: Pane) {
        let key = topics.first().map(|t| t.key.clone()).unwrap_or_default();
        self.step = moments.len().saturating_sub(1);
        self.wanted = Some(key.clone());
        self.topics = Some(Ok(topics));
        self.steps = Some(Ok(Steps { key, moments, thread }));
        self.pane = pane;
    }

    /// Hermes works on the topic in view.
    pub fn live(&self, busy: bool) -> bool {
        busy && self.wanted.as_deref().is_some_and(|k| k.starts_with("now:"))
    }

    /// What Hermes' gateway answered; whether it changes what shows.
    pub fn on_history(&mut self, h: &History, busy: bool, tx: &EventSender) -> bool {
        match h {
            History::Topics(list) => {
                self.loading_topics = false;
                // The same topic stays in hand when the list changes.
                let held = self.topic_list().get(self.sel).map(|t| t.key.clone());
                let here = list.iter().position(|t| t.here);
                self.sel = match (held, here) {
                    (_, Some(i)) if std::mem::take(&mut self.prefer_here) => i,
                    (Some(k), _) => list.iter().position(|t| t.key == k).unwrap_or(0),
                    _ => 0,
                };
                self.topics = Some(Ok(list.clone()));
                if let Some(t) = list.get(self.sel)
                    && self.wanted.as_deref() != Some(t.key.as_str())
                {
                    self.follow = true;
                    self.load_steps(t.key.clone(), busy, tx);
                }
                true
            }
            History::Steps { id, moments, thread } => {
                if self.wanted.as_deref() != Some(id.as_str()) {
                    return false;
                }
                self.loading_steps = false;
                let fresh = !matches!(&self.steps, Some(Ok(s)) if s.key == *id);
                self.steps = Some(Ok(Steps { key: id.clone(), moments: moments.clone(), thread: thread.clone() }));
                if fresh || self.follow {
                    self.step = moments.len().saturating_sub(1);
                }
                true
            }
            History::Failed(why) => {
                if self.loading_topics || self.topics.is_none() {
                    self.topics = Some(Err(why.clone()));
                } else if !self.live(busy) {
                    self.steps = Some(Err(why.clone()));
                }
                self.loading_topics = false;
                self.loading_steps = false;
                true
            }
        }
    }

    fn pick_topic(&mut self, i: usize) {
        if i != self.sel {
            self.sel = i;
            self.moved_at = Some(Instant::now());
        }
    }

    /// A key; what the talk around should do.
    pub fn key(&mut self, k: Key, busy: bool, tx: &EventSender) -> Outcome {
        let page = |r: RectF| ((r.h / ROW).floor() as isize - 1).max(1);
        match (k, self.pane) {
            (Key::Back, _) => return Outcome::Back,
            (Key::Continue, _) => return if self.thread().is_some() { Outcome::Continue } else { Outcome::Nothing },
            (Key::Refresh, _) => {
                self.load_topics(busy, tx);
                if let Some(w) = self.wanted.clone() {
                    self.load_steps(w, busy, tx);
                }
            }
            (Key::Pane(to), now) => {
                self.pane = to.unwrap_or(if now == Pane::Topics { Pane::Steps } else { Pane::Topics });
            }
            (Key::Enter, Pane::Topics) => self.pane = Pane::Steps,
            (Key::Enter, Pane::Steps) => return if self.thread().is_some() { Outcome::Continue } else { Outcome::Nothing },
            (k, Pane::Topics) => {
                let n = self.topic_list().len();
                let by = match k {
                    Key::Up => -1,
                    Key::Down => 1,
                    Key::PageUp => -page(self.lists[0]),
                    Key::PageDown => page(self.lists[0]),
                    Key::Home => -(n as isize),
                    _ => n as isize,
                };
                self.pick_topic(moved(self.sel, by, n));
            }
            (k, Pane::Steps) => {
                let n = self.moments().len();
                let by = match k {
                    Key::Up => -1,
                    Key::Down => 1,
                    Key::PageUp => -page(self.lists[1]),
                    Key::PageDown => page(self.lists[1]),
                    Key::Home => -(n as isize),
                    _ => n as isize,
                };
                self.step = moved(self.step, by, n);
                self.follow = self.step + 1 >= n;
            }
        }
        Outcome::Redraw
    }

    /// A click on a topic (by its key) or a step.
    pub fn click_topic(&mut self, key: &str) {
        if let Some(i) = self.topic_list().iter().position(|t| t.key == key) {
            self.pane = Pane::Topics;
            self.pick_topic(i);
            // A click reads at once.
            self.moved_at = Some(Instant::now() - SETTLE);
        }
    }

    pub fn click_step(&mut self, i: usize) {
        self.pane = Pane::Steps;
        self.step = i;
        self.follow = i + 1 >= self.moments().len();
    }

    pub fn hover(&mut self, x: f32, y: f32) {
        self.over = self.lists.iter().position(|r| r.contains(x, y));
    }

    pub fn wheel(&mut self, delta: i32) -> bool {
        let Some(i) = self.over else { return false };
        self.scroll[i] -= delta as f32 / 120.0 * WHEEL_ROWS * ROW;
        if i == 1 {
            self.follow = false;
        }
        true
    }

    pub fn tick_ms(&self, busy: bool) -> Option<u32> {
        if self.moved_at.is_some() || self.live(busy) || self.loading_topics || self.loading_steps {
            Some(100)
        } else {
            None
        }
    }

    /// Reads what is due: a topic picked a moment ago, or the live one again.
    fn due(&mut self, busy: bool, tx: &EventSender) {
        if self.moved_at.is_some_and(|t| t.elapsed() >= SETTLE) {
            self.moved_at = None;
            if let Some(key) = self.topic_list().get(self.sel).map(|t| t.key.clone())
                && self.wanted.as_deref() != Some(key.as_str())
            {
                self.follow = true;
                self.load_steps(key, busy, tx);
            }
        }
        if self.live(busy) {
            if !self.loading_steps && self.steps_at.is_none_or(|t| t.elapsed() >= LIVE) {
                let key = self.wanted.clone().unwrap_or_default();
                self.load_steps(key, busy, tx);
            }
            if !self.loading_topics && self.topics_at.is_none_or(|t| t.elapsed() >= LIVE_TOPICS) {
                self.load_topics(busy, tx);
            }
        }
    }

    pub fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>, busy: bool, tx: &EventSender) {
        self.due(busy, tx);
        let theme = p.theme.clone();
        let left = area.x + PAD;
        let width = area.w - 2.0 * PAD;
        let top = area.y + 4.0;
        let foot = RectF { x: left, y: area.y + area.h - FOOT - 4.0, w: width, h: FOOT };
        let tall = (foot.y - 6.0 - top).max(TITLE + ROW);
        let lw = (width * 0.4).clamp(170.0, 380.0);
        let panes = [RectF { x: left, y: top, w: lw, h: tall }, RectF { x: left + lw + 8.0, y: top, w: width - lw - 8.0, h: tall }];

        // Topics.
        let n = self.topic_list().len();
        let count = if n == 0 { String::new() } else { format!("{}/{}", self.sel + 1, n) };
        let list = self.frame(p, panes[0], "[1] Topics", &count, self.pane == Pane::Topics);
        self.lists[0] = list;
        match &self.topics {
            None => self.note(p, list, "reading\u{2026}", theme.subtext),
            Some(Err(why)) => self.note(p, list, &why.clone(), Rgba(0xFF, 0x6B, 0x62, 0xFF)),
            Some(Ok(t)) if t.is_empty() => self.note(p, list, "nothing worked on yet", theme.subtext),
            Some(Ok(_)) => self.draw_topics(p, list, hits),
        }

        // Steps, and the chosen one whole below them.
        let title = self.topic_list().get(self.sel).map_or(String::new(), |t| t.title.clone());
        let live = self.live(busy);
        let right = if live { "\u{25CF} live".to_string() } else if self.moments().is_empty() { String::new() } else { format!("{}/{}", self.step + 1, self.moments().len()) };
        let inner = self.frame(p, panes[1], &format!("[2] {title}"), &right, self.pane == Pane::Steps);
        let detail_h = DETAIL_LINES * DETAIL_LINE + 8.0;
        let steps_list = RectF { h: (inner.h - detail_h).max(ROW), ..inner };
        self.lists[1] = steps_list;
        let loading = self.loading_steps && self.moments().is_empty();
        match &self.steps {
            _ if loading => self.note(p, steps_list, "reading\u{2026}", theme.subtext),
            Some(Err(why)) => self.note(p, steps_list, &why.clone(), Rgba(0xFF, 0x6B, 0x62, 0xFF)),
            _ if self.moments().is_empty() => self.note(p, steps_list, if n == 0 { "" } else { "no steps" }, theme.subtext),
            _ => self.draw_steps(p, steps_list, hits),
        }
        if let Some(m) = self.moments().get(self.step) {
            let d = RectF { x: inner.x, y: steps_list.y + steps_list.h + 4.0, w: inner.w, h: detail_h - 4.0 };
            p.round_rect(RectF { h: 1.0, ..d }, 0.0, faint(theme.text, 0x26));
            let whole = if m.full.is_empty() { format!("{}  {}", m.title, m.detail) } else { m.full.clone() };
            let whole: String = whole.split_whitespace().collect::<Vec<_>>().join(" ");
            // Laid out from the top: the painter would centre one line in the room.
            let st = TextStyle { ellipsis: false, ..mono(SMALL, theme.text) };
            p.push_clip(RectF { y: d.y + 4.0, h: d.h - 4.0, ..d });
            if let Some(lines) = p.lines(&whole, d.w - 12.0, &st) {
                p.draw_lines(&lines, d.x + 6.0, d.y + 6.0, faint(theme.text, 0xC0));
            }
            p.pop_clip();
        }

        // The keys, as a terminal app shows them.
        self.draw_foot(p, foot, hits);
    }

    /// A pane's frame with its title in the top line; the room inside.
    fn frame(&self, p: &mut Painter, r: RectF, title: &str, right: &str, focused: bool) -> RectF {
        let theme = p.theme.clone();
        let edge = if focused { theme.accent } else { faint(theme.text, 0x40) };
        p.round_rect_stroke(r, 6.0, 1.0, edge);
        let rst = TextStyle { align: Align::Right, ..mono(SMALL, theme.subtext) };
        let rw = if right.is_empty() { 0.0 } else { p.text_width(right, &rst).ceil() + 4.0 };
        let head = RectF { x: r.x + 10.0, y: r.y + 2.0, w: r.w - 20.0 - rw, h: TITLE - 4.0 };
        let tst = TextStyle { weight: 600, ..mono(TEXT, if focused { theme.accent } else { theme.text }) };
        let title = truncate(p, title, &tst, head.w);
        p.text(&title, head, &tst);
        if rw > 0.0 {
            p.text(right, RectF { x: r.x + r.w - 10.0 - rw, w: rw, ..head }, &rst);
        }
        RectF { x: r.x + 4.0, y: r.y + TITLE, w: r.w - 8.0, h: r.h - TITLE - 4.0 }
    }

    fn note(&self, p: &mut Painter, r: RectF, text: &str, color: Rgba) {
        p.text(text, RectF { x: r.x + 6.0, h: ROW, w: r.w - 12.0, ..r }, &mono(TEXT, color));
    }

    fn draw_topics(&mut self, p: &mut Painter, list: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let rows = (list.h / ROW).floor().max(1.0);
        let n = self.topic_list().len();
        self.scroll[0] = scrolled_to(self.scroll[0], self.sel, rows).min(((n as f32 - rows) * ROW).max(0.0));
        let now = now_secs();
        p.push_clip(list);
        let topics = self.topic_list().to_vec();
        for (i, t) in topics.iter().enumerate() {
            let y = list.y + i as f32 * ROW - self.scroll[0];
            if y + ROW < list.y || y > list.y + list.h {
                continue;
            }
            let r = RectF { x: list.x, y, w: list.w, h: ROW };
            if i == self.sel {
                p.round_rect(r, 3.0, if self.pane == Pane::Topics { faint(theme.accent, 0x40) } else { faint(theme.text, 0x18) });
            }
            let meta = format!("{} {}q", short_ago(t.last, now), t.questions);
            let mst = TextStyle { align: Align::Right, ..mono(SMALL, theme.subtext) };
            let mw = p.text_width(&meta, &mst).ceil() + 2.0;
            p.text(&meta, RectF { x: r.x + r.w - mw - 6.0, w: mw, ..r }, &mst);
            let mark = if t.here { "\u{25CF} " } else { "  " };
            let st = mono(TEXT, if t.here { theme.accent } else { theme.text });
            let room = r.w - mw - 18.0;
            let text = truncate(p, &format!("{mark}{}", t.title), &st, room);
            p.text(&text, RectF { x: r.x + 4.0, w: room, ..r }, &st);
            hits.push(HitRegion { rect: r, action: Action::Cmd(CmdAction::HistoryOpen(t.key.clone())), drag: false });
        }
        p.pop_clip();
    }

    fn draw_steps(&mut self, p: &mut Painter, list: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let rows = (list.h / ROW).floor().max(1.0);
        let n = self.moments().len();
        if self.follow {
            self.step = n.saturating_sub(1);
        }
        self.scroll[1] = scrolled_to(self.scroll[1], self.step, rows).min(((n as f32 - rows) * ROW).max(0.0));
        p.push_clip(list);
        let moments = self.moments().to_vec();
        let tw = p.text_width("00:00 ask ", &mono(TEXT, theme.text)).ceil();
        for (i, m) in moments.iter().enumerate() {
            let y = list.y + i as f32 * ROW - self.scroll[1];
            if y + ROW < list.y || y > list.y + list.h {
                continue;
            }
            let r = RectF { x: list.x, y, w: list.w, h: ROW };
            if i == self.step {
                p.round_rect(r, 3.0, if self.pane == Pane::Steps { faint(theme.accent, 0x40) } else { faint(theme.text, 0x18) });
            }
            let at = chrono::Local.timestamp_opt(m.at as i64, 0).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default();
            let (tag, color) = match m.kind {
                Kind::Asked => ("ask", theme.accent),
                Kind::Tool => ("run", RUN),
                Kind::Said => ("say", SAY),
            };
            p.text(&at, RectF { x: r.x + 4.0, w: 44.0, ..r }, &mono(SMALL, theme.subtext));
            let tag_x = r.x + 4.0 + p.text_width("00:00 ", &mono(SMALL, theme.subtext)).ceil();
            p.text(tag, RectF { x: tag_x, w: 30.0, ..r }, &TextStyle { weight: 600, ..mono(TEXT, color) });
            let line = if m.detail.is_empty() || m.kind == Kind::Said { m.title.clone() } else { format!("{}  {}", m.title, m.detail) };
            let st = mono(TEXT, if m.kind == Kind::Asked { theme.text } else { faint(theme.text, 0xD0) });
            let x = r.x + 4.0 + tw;
            let room = r.x + r.w - 6.0 - x;
            let line = truncate(p, &line, &st, room);
            p.text(&line, RectF { x, w: room, ..r }, &st);
            hits.push(HitRegion { rect: r, action: Action::Cmd(CmdAction::HistoryStep(i)), drag: false });
        }
        p.pop_clip();
    }

    fn draw_foot(&self, p: &mut Painter, foot: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let keys: [(&str, &str, Option<CmdAction>); 6] = [
            ("esc", "talk", Some(CmdAction::ModeCommands)),
            ("\u{2191}\u{2193}/jk", "move", None),
            ("tab", "pane", None),
            ("enter", "open", None),
            ("c", "continue", self.thread().map(|_| CmdAction::HistoryContinue)),
            ("r", "refresh", Some(CmdAction::HistoryRefresh)),
        ];
        let key_st = TextStyle { weight: 600, ..mono(SMALL, theme.accent) };
        let word_st = mono(SMALL, theme.subtext);
        let mut x = foot.x + 2.0;
        for (key, word, action) in keys {
            let kw = p.text_width(key, &key_st).ceil() + 4.0;
            let ww = p.text_width(word, &word_st).ceil();
            if x + kw + ww > foot.x + foot.w {
                break;
            }
            p.text(key, RectF { x, w: kw, ..foot }, &key_st);
            p.text(word, RectF { x: x + kw, w: ww + 2.0, ..foot }, &word_st);
            if let Some(a) = action {
                hits.push(HitRegion { rect: RectF { x: x - 2.0, w: kw + ww + 4.0, ..foot }, action: Action::Cmd(a), drag: false });
            }
            x += kw + ww + 16.0;
        }
    }
}

fn truncate(p: &Painter, text: &str, st: &TextStyle, max: f32) -> String {
    if p.text_width(text, st) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    for c in text.chars() {
        out.push(c);
        if p.text_width(&out, st) > max - 8.0 {
            out.pop();
            break;
        }
    }
    out.push('\u{2026}');
    out
}

/// "now", "12m", "3h", "2d": as short as a terminal shows it.
fn short_ago(at: f64, now: f64) -> String {
    let s = (now - at).max(0.0);
    match s {
        s if s < 60.0 => "now".into(),
        s if s < 3600.0 => format!("{}m", (s / 60.0) as u32),
        s if s < 86_400.0 => format!("{}h", (s / 3600.0) as u32),
        s => format!("{}d", (s / 86_400.0) as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_move_inside_the_list_and_stay_in_view() {
        assert_eq!(moved(0, -1, 5), 0);
        assert_eq!(moved(3, 10, 5), 4);
        assert_eq!(moved(2, 1, 0), 0);
        // A view of 3 rows: row 5 brings the scroll to show rows 3 to 5.
        assert_eq!(scrolled_to(0.0, 5, 3.0), 3.0 * ROW);
        assert_eq!(scrolled_to(3.0 * ROW, 1, 3.0), ROW);
        assert_eq!(scrolled_to(ROW, 2, 3.0), ROW);
    }

    #[test]
    fn times_are_as_short_as_in_a_terminal() {
        assert_eq!(short_ago(0.0, 30.0), "now");
        assert_eq!(short_ago(0.0, 7200.0), "2h");
        assert_eq!(short_ago(0.0, 3.0 * 86_400.0), "3d");
    }
}
