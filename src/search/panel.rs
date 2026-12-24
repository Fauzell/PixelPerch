//! The Search tab: a field, and what it finds below.

use std::collections::{HashMap, HashSet};

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

use super::index::Files;
use super::recent::Recent;
use super::shell::{Shell, show_in_folder};
use super::running::{Open, Opening, app_keys, launch_in_background, opening, windows_of};
use super::uses::Uses;
use super::{AppItem, Extra, Found, News, Target, pages, rank_using, score, split_path, with_windows};
use crate::clipboard::watch::{Payload, read_text, write};
use crate::config::{Rgba, data_dir};
use crate::controls::system;
use crate::ai::CmdAction;
use crate::ai::command_panel::CommandPanel;
use crate::events::{AppEvent, EventSender};
use crate::i18n::tr;
use crate::layout::RectF;
use crate::log;
use crate::net::url_encode;
use crate::panels::{Ctx, Panel, PanelId};
use crate::render::image::upload_pbgra;
use crate::taskbar::{pins, winwatch};
use crate::ui::field::Field;
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};

const FIELD_H: f32 = 34.0;
const FIELD_GAP: f32 = 8.0;
const ROW_H: f32 = 30.0;
/// What was opened before, in two columns.
const RECENT_HEAD: f32 = 22.0;
/// The shortest a recent row gets; rows grow from it to fill the list.
const RECENT_ROW: f32 = 26.0;
const COLUMNS: usize = 2;
const COLUMN_GAP: f32 = 12.0;
const FORGET_W: f32 = 24.0;
const ICON: f32 = 18.0;
/// Icons are kept at this size (px) and drawn smaller.
const ICON_PX: i32 = 32;
const MOST_ICONS: usize = 300;
const DETAIL_W: f32 = 190.0;
const SHOW_W: f32 = 26.0;
/// Room in the field for a long path.
const MOST_TYPED: usize = 1024;
/// What Windows types for Ctrl+V.
const CTRL_V: char = '\u{16}';
const WEB: &str = "https://www.google.com/search?q=";

const GLYPH_SEARCH: char = '\u{E721}';
const GLYPH_APP: char = '\u{ECAA}';
const GLYPH_SETTINGS: char = '\u{E713}';
const GLYPH_FILE: char = '\u{E8A5}';
const GLYPH_WEB: char = '\u{E774}';
const GLYPH_FORGET: char = '\u{E711}';
const GLYPH_FOLDER: char = '\u{E838}';
const GLYPH_SUM: char = '\u{E8EF}';
const GLYPH_WINDOW: char = '\u{E737}';
const GLYPH_NEW: char = '\u{E710}';
const GLYPH_TIMER: char = '\u{E916}';
const GLYPH_CONTROL: char = '\u{E945}';
const GLYPH_ASK: char = '\u{E99A}';
const GLYPH_CLIP: char = '\u{E77F}';
/// An app's windows stand in from it.
const WINDOW_IN: f32 = 28.0;

#[derive(Clone, Debug, PartialEq)]
pub enum SearchAction {
    /// Type here.
    Focus,
    Open(usize),
    /// Open the folder a file is in, or a new window of an app.
    Show(usize),
    /// Take one, or all, off what was opened before.
    Forget(usize),
    ForgetAll,
    /// What Hermes has done, also long after the talk was left.
    History,
}

#[derive(Default)]
pub struct SearchPanel {
    field: Field,
    apps: Vec<AppItem>,
    /// The files for what is typed (or was, until new ones come).
    files: Vec<String>,
    /// Windows' search can't be asked.
    no_files: bool,
    asked: u64,
    found: Vec<Found>,
    /// What was opened before; it stands in `found` while nothing is typed.
    recent: Recent,
    selected: usize,
    /// The web row was gone to on purpose: Enter may send the words there.
    web_meant: bool,
    /// The selected result couldn't be opened.
    failed: bool,
    /// How far the list is scrolled (DIP), the room it has, and the row that
    /// was selected when it was last drawn.
    scroll: f32,
    room: f32,
    seen: usize,
    rows: usize,
    icons: HashMap<String, ID2D1Bitmap1>,
    icons_asked: HashSet<String>,
    /// The open windows of the apps found, by app id, while Search is open.
    windows: HashMap<String, Open>,
    windows_asked: HashSet<String>,
    /// Programs the settings file adds to those with many windows.
    many: Vec<String>,
    shell: Option<Shell>,
    index: Option<Files>,
    /// The talk with Hermes, and the commands of the old AI tab, shown in
    /// place of the results while `talking` (owner's fork).
    talk: Option<CommandPanel>,
    talking: bool,
    /// Esc went back from the talk: its character isn't for the field.
    esc_taken: bool,
    /// Files with what is typed inside, for question `asked` (owner's fork).
    inside: Vec<String>,
    /// Texts copied lately, newest first, and when that history was read.
    clips: Vec<String>,
    clips_read: Option<std::time::SystemTime>,
    /// What was opened, how often, and after which words.
    uses: Uses,
    /// When the island closed on the talk: opened again soon, the talk shows.
    left_talk: Option<std::time::Instant>,
    /// The island is open on this tab.
    open: bool,
    /// "Hermes answered", for a closed island.
    popups: Vec<crate::popups::PopupKind>,
    /// Hermes answered while the island was closed and it isn't read yet:
    /// the closed island says so, and opens on the talk.
    unread: bool,
}

/// How long the talk with Hermes stays up while the island is closed, as
/// Raycast keeps its state for a while (owner's fork).
const KEEP_TALK: std::time::Duration = std::time::Duration::from_secs(90);

/// Texts copied lately, from the clipboard tab's history: never those kept
/// private (owner's fork).
fn copied_texts(json: &[u8]) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Item {
        text: Option<String>,
        #[serde(default)]
        private: bool,
    }
    let items: Vec<Item> = serde_json::from_slice(json).unwrap_or_default();
    items.into_iter().filter(|i| !i.private).filter_map(|i| i.text).filter(|t| !t.trim().is_empty()).take(MOST_CLIPS_READ).collect()
}

/// Texts of the clipboard history looked through at most.
const MOST_CLIPS_READ: usize = 300;

fn faint(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

/// How many recent rows fit in `room`, and how tall each is so that
/// they fill it with no gap under the last one.
fn recent_fit(room: f32) -> (usize, f32) {
    let rows = ((room / RECENT_ROW).floor() as usize).max(1);
    (rows, room.max(RECENT_ROW) / rows as f32)
}

/// A notch of the wheel: two rows.
const WHEEL_STEP: f32 = ROW_H * 2.0;

/// The scroll (DIP) that shows row `selected` whole among `room`, moving the
/// list no further than it must.
fn scroll_to_show(scroll: f32, selected: usize, room: f32) -> f32 {
    let (top, bottom) = (selected as f32 * ROW_H, (selected + 1) as f32 * ROW_H);
    if top < scroll {
        top
    } else if bottom > scroll + room {
        bottom - room
    } else {
        scroll
    }
}

/// The rows that show whole at `scroll`, as first and last.
fn whole_rows(scroll: f32, room: f32) -> (usize, usize) {
    let first = (scroll / ROW_H - 0.001).ceil().max(0.0) as usize;
    let end = ((scroll + room) / ROW_H + 0.001).floor() as usize;
    (first, end.saturating_sub(1).max(first))
}

/// Where an arrow or page key moves the selection.
fn moved(selected: usize, key: VIRTUAL_KEY, rows: usize, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match key {
        VK_DOWN => (selected + 1).min(last),
        VK_UP => selected.saturating_sub(1),
        VK_NEXT => (selected + rows.max(1)).min(last),
        VK_PRIOR => selected.saturating_sub(rows.max(1)),
        _ => return None,
    })
}

/// The same among columns of `rows`, with the keys for left and right.
fn moved_across(selected: usize, key: VIRTUAL_KEY, rows: usize, count: usize) -> Option<usize> {
    match key {
        VK_RIGHT => Some(if selected + rows < count { selected + rows } else { selected }),
        VK_LEFT => Some(if selected >= rows { selected - rows } else { selected }),
        _ => moved(selected, key, rows, count),
    }
}

/// Whose icon a result shows; settings and the web have a glyph.
fn icon_of(t: &Target) -> Option<String> {
    match t {
        Target::App(id) => Some(format!("shell:AppsFolder\\{id}")),
        Target::File(path) => Some(path.clone()),
        Target::Page(_) | Target::Web(_) | Target::Answer(_) | Target::Window(_) | Target::Strip(_) | Target::Ask(_) | Target::Clip(_) => None,
    }
}

pub(crate) fn glyph_of(t: &Target) -> char {
    match t {
        Target::App(_) => GLYPH_APP,
        Target::Page(_) => GLYPH_SETTINGS,
        Target::File(_) => GLYPH_FILE,
        Target::Web(_) => GLYPH_WEB,
        Target::Answer(_) => GLYPH_SUM,
        Target::Window(_) => GLYPH_WINDOW,
        Target::Strip(text) if super::strip::is_timer(text) => GLYPH_TIMER,
        Target::Strip(_) => GLYPH_CONTROL,
        Target::Ask(_) => GLYPH_ASK,
        Target::Clip(_) => GLYPH_CLIP,
    }
}

/// Brings an already-running window of `id` to the front, or launches it
/// when it isn't running, is an app of many windows, or a `new` one is asked
/// for; all on a worker thread so pressing Enter never blocks the UI thread.
fn open_app(id: &str, name: &str, new: bool, many: &[String]) -> bool {
    if !pins::valid_app_id(id) {
        return false;
    }
    let (id, name, many) = (id.to_string(), name.to_string(), many.to_vec());
    launch_in_background(move || {
        let running = if new { Vec::new() } else { winwatch::enum_tasks() };
        match opening(&windows_of(&running, &app_keys(&id), &name), new, &many) {
            Opening::Activate(hwnd) => winwatch::activate(hwnd),
            Opening::Launch if !pins::launch_app(&id) => log::debug(&format!("search app launch failed: {id}")),
            Opening::Launch => {}
        }
    })
}

/// False when it couldn't be opened.
fn open(t: &Target, name: &str, new: bool, many: &[String]) -> bool {
    unsafe {
        // What opens may come to the front.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    match t {
        Target::App(id) => return open_app(id, name, new, many),
        Target::Window(h) => {
            // It may have closed since it was listed.
            if !winwatch::is_open(*h) {
                return false;
            }
            winwatch::activate(*h);
        }
        Target::File(path) => return pins::launch(path),
        Target::Page(address) => system::open(&pages::tool_path(address).unwrap_or_else(|| address.to_string())),
        Target::Web(words) => system::open(&format!("{WEB}{}", url_encode(words))),
        Target::Strip(text) => super::strip::send(text),
        // Copied by `run`, which has the window the clipboard needs; asked by `run`.
        Target::Answer(_) | Target::Ask(_) | Target::Clip(_) => return false,
    }
    true
}

/// Opens what Hermes named in the talk.
pub(crate) fn open_found(f: &Found) -> bool {
    open(&f.target, &f.name, false, &[])
}

/// False when the clipboard couldn't be had.
fn copy_answer(answer: &str, hwnd: windows::Win32::Foundation::HWND) -> bool {
    match write(hwnd, Payload::Text(answer)) {
        Ok(()) => true,
        Err(e) => {
            log::debug(&format!("copying the answer failed: {e}"));
            false
        }
    }
}

impl SearchPanel {
    pub fn new() -> Self {
        Self { field: Field::with_room(MOST_TYPED), ..Self::default() }
    }

    /// With Hermes and the AI tab's commands in it, for when Hermes Agent is
    /// installed (owner's fork).
    pub fn with_talk(tx: &EventSender) -> Self {
        Self { talk: Some(CommandPanel::new(tx.clone()).in_search()), ..Self::new() }
    }

    fn asks_hermes(&self) -> bool {
        self.talk.is_some() && crate::ai::hermes::exe().is_some()
    }

    /// The row that sends what is typed to Hermes: before the web's, or alone
    /// after a "?".
    fn with_ask(&self, mut found: Vec<Found>) -> Vec<Found> {
        let text = self.field.text.trim();
        if !self.asks_hermes() || text.is_empty() {
            return found;
        }
        let ask = |q: &str| Found { name: format!("Ask Hermes: \u{201C}{q}\u{201D}"), detail: "Hermes".into(), target: Target::Ask(q.into()) };
        if let Some(q) = text.strip_prefix('?') {
            return vec![ask(q.trim())];
        }
        let at = found.iter().position(|f| matches!(f.target, Target::Web(_))).unwrap_or(found.len());
        found.insert(at, ask(text));
        found
    }

    /// The talk shows: what was typed goes to Hermes with what was found.
    /// Nothing typed: back to the talk as it was.
    fn ask(&mut self, words: &str, ctx: &Ctx) {
        let named = crate::ai::picks::worth_naming(&self.found);
        let Some(talk) = self.talk.as_mut() else { return };
        self.field.release();
        self.field.text.clear();
        self.talking = true;
        if words.trim().is_empty() {
            talk.resume(ctx);
        } else {
            talk.submit_from_search(words.to_string(), named, ctx);
        }
    }

    /// While nothing is typed: the way back to the talk with Hermes, first.
    fn with_talk_row(&self, mut found: Vec<Found>) -> Vec<Found> {
        if let Some(q) = self.talk.as_ref().and_then(|t| t.last_asked()) {
            let q: String = q.split_whitespace().collect::<Vec<_>>().join(" ");
            found.insert(0, Found { name: format!("Hermes: \u{201C}{q}\u{201D}"), detail: "Continue the talk".into(), target: Target::Ask(String::new()) });
        }
        found
    }

    fn back_to_results(&mut self, ctx: &mut Ctx) {
        self.talking = false;
        self.left_talk = None;
        if let Some(t) = self.talk.as_mut() {
            t.on_close(ctx);
        }
        self.field.focus(ctx.hwnd);
        self.refresh();
    }

    fn look(&mut self) {
        self.asked += 1;
        if let Some(i) = &self.index {
            i.ask(self.asked, &self.field.text);
        }
        self.inside.clear();
        // Until the new files are there, the old ones that still fit stay.
        let text = self.field.text.clone();
        self.files.retain(|p| super::score(super::split_path(p).0, &text).is_some());
        self.selected = 0;
        self.web_meant = false;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.failed = false;
        // The same result stays selected when better ones come in above it.
        let was = self.found.get(self.selected).filter(|_| self.selected > 0).cloned();
        self.found = if self.shows_recent() { self.with_talk_row(self.recent.list().to_vec()) } else { self.with_ask(with_windows(self.ranked(), &self.windows)) };
        self.selected = was.and_then(|w| self.found.iter().position(|f| *f == w)).unwrap_or(0);
        // Draw brings the selected one into view.
        self.seen = usize::MAX;
        self.want_windows();
        self.want_icons();
    }

    /// The results for what is typed, with files opened before that fit it
    /// (also by a typo) and what else is known.
    fn ranked(&self) -> Vec<Found> {
        let text = &self.field.text;
        let mut files = self.files.clone();
        let used = self.uses.files().into_iter().filter(|f| !files.iter().any(|g| g.eq_ignore_ascii_case(f)) && score(split_path(f).0, text).is_some());
        files.extend(used.filter(|f| std::path::Path::new(f).exists()).collect::<Vec<_>>());
        rank_using(&self.apps, &files, text, &Extra { inside: &self.inside, clips: &self.clips, uses: Some(&self.uses) })
    }

    /// Reads the clipboard history again when it changed since.
    fn read_clips(&mut self) {
        let file = data_dir().join("clipboard").join("history.json");
        let changed = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
        if changed.is_none() || changed == self.clips_read {
            return;
        }
        self.clips_read = changed;
        self.clips = crate::kept::read(&file).map(|b| copied_texts(&b)).unwrap_or_default();
    }

    /// The same, for results that come in late (files, windows): the
    /// selected row stays selected even when it was the first, so Enter
    /// never opens something that moved in under it a moment ago.
    fn refresh_late(&mut self) {
        let was = self.found.get(self.selected).cloned();
        self.refresh();
        if let Some(i) = was.and_then(|w| self.found.iter().position(|f| *f == w)) {
            self.selected = i;
        }
    }

    /// Asks which windows the apps found have open, once for each app while
    /// Search is open.
    fn want_windows(&mut self) {
        let Some(shell) = self.shell.as_ref().filter(|_| !self.shows_recent()) else { return };
        let mut ask = Vec::new();
        for f in &self.found {
            if let Target::App(id) = &f.target
                && self.windows_asked.insert(id.clone())
            {
                ask.push(AppItem { name: f.name.clone(), id: id.clone() });
            }
        }
        if !ask.is_empty() {
            shell.windows(ask, &self.many);
        }
    }

    fn forget_windows(&mut self) {
        self.windows.clear();
        self.windows_asked.clear();
    }

    fn is_running(&self, t: &Target) -> bool {
        matches!(t, Target::App(id) if self.windows.get(id).is_some_and(|o| o.running))
    }

    /// Nothing is typed.
    fn shows_recent(&self) -> bool {
        self.field.text.trim().is_empty()
    }

    fn want_icons(&mut self) {
        let Some(shell) = &self.shell else { return };
        if self.icons.len() > MOST_ICONS {
            self.icons.clear();
            self.icons_asked.clear();
        }
        for of in self.found.iter().filter_map(|f| icon_of(&f.target)) {
            if self.icons_asked.insert(of.clone()) {
                shell.icon(&of, ICON_PX);
            }
        }
    }

    fn run(&mut self, i: usize, show: bool, ctx: &Ctx) {
        let Some(f) = self.found.get(i).cloned() else { return };
        let opened = match &f.target {
            Target::File(path) if show => {
                show_in_folder(path);
                true
            }
            Target::Answer(answer) | Target::Clip(answer) => copy_answer(answer, ctx.hwnd),
            Target::Ask(words) => {
                self.ask(words, ctx);
                return;
            }
            t => open(t, &f.name, show, &self.many),
        };
        self.selected = i;
        self.failed = !opened;
        if opened {
            // A window is gone by the next time: its app is kept.
            if let Some(kept) = self.found[..=i].iter().rev().find(|f| !matches!(f.target, Target::Window(_))) {
                self.recent.add(kept);
                self.uses.used(&kept.target, &self.field.text);
            }
            // The keyboard goes to what opens, not back to the window before.
            self.field.let_go();
            ctx.tx.send(AppEvent::CloseIsland);
        }
    }

    /// Enter: the selected result. The web row only when it was gone to: it
    /// may be there alone because the files haven't come yet, and a file's
    /// name is nobody else's business.
    fn enter(&mut self, show: bool, ctx: &Ctx) {
        if self.waits_for_word() {
            self.web_meant = true;
        } else {
            self.run(self.selected, show, ctx);
        }
    }

    /// The web row is selected only for want of others.
    fn waits_for_word(&self) -> bool {
        !self.web_meant && self.found.get(self.selected).is_some_and(|f| matches!(f.target, Target::Web(_)))
    }

    fn draw_row(&self, p: &mut Painter, r: RectF, i: usize, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let f = &self.found[i];
        let here = i == self.selected && !self.waits_for_word();
        if here {
            p.round_rect(r, 9.0, faint(theme.text, 0x1C));
        }
        let inner = if matches!(f.target, Target::Window(_)) { RectF { x: r.x + WINDOW_IN, w: r.w - WINDOW_IN, ..r } } else { r };
        let x = self.draw_icon(p, inner, f);
        hits.push(HitRegion { rect: r, action: Action::Search(SearchAction::Open(i)), drag: false });
        let mut right = r.x + r.w - 10.0;
        let button = match f.target {
            Target::File(_) if here => Some((GLYPH_FOLDER, 13.0)),
            _ => self.is_running(&f.target).then_some((GLYPH_NEW, 11.0)),
        };
        if let Some((glyph, size)) = button {
            let b = RectF { x: right - SHOW_W + 4.0, y: r.y, w: SHOW_W, h: r.h };
            p.icon(glyph, b, size, theme.text);
            hits.push(HitRegion { rect: b, action: Action::Search(SearchAction::Show(i)), drag: false });
            right = b.x - 4.0;
        }
        let name_st = TextStyle { size: 13.0, weight: if here { 600 } else { 400 }, color: theme.text, ..TextStyle::default() };
        let name_w = if f.detail.is_empty() { right - x } else { (right - x - DETAIL_W).max(120.0).max((p.text_width(f.shown_name(), &name_st) + 2.0).min(right - x - 60.0)) };
        p.text(f.shown_name(), RectF { x, y: r.y, w: name_w, h: r.h }, &name_st);
        let dx = x + name_w + 10.0;
        let detail = if here && self.failed { tr("Couldn't be opened") } else { f.shown_detail() };
        if !detail.is_empty() && right > dx {
            let st = TextStyle { size: 11.5, color: theme.subtext, align: Align::Right, ..TextStyle::default() };
            p.text(detail, RectF { x: dx, y: r.y, w: right - dx, h: r.h }, &st);
        }
    }

    fn draw_recent(&self, p: &mut Painter, list: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let head = RectF { x: list.x + 9.0, w: list.w - 18.0, h: RECENT_HEAD, ..list };
        let st = TextStyle { size: 11.5, weight: 600, color: theme.subtext, ..TextStyle::default() };
        p.text(tr("Recent"), head, &st);
        p.text(tr("Clear"), head, &TextStyle { align: Align::Right, ..st });
        let clear_w = p.text_width(tr("Clear"), &st).ceil() + 18.0;
        let clear = RectF { x: head.x + head.w - clear_w + 9.0, w: clear_w, ..head };
        hits.push(HitRegion { rect: clear, action: Action::Search(SearchAction::ForgetAll), drag: false });
        self.draw_history_chip(p, head, clear.x - 8.0, hits);
        let w = (list.w - COLUMN_GAP * (COLUMNS - 1) as f32) / COLUMNS as f32;
        let (_, row_h) = recent_fit(list.h - RECENT_HEAD);
        for i in 0..self.found.len().min(self.rows * COLUMNS) {
            let (column, row) = (i / self.rows, i % self.rows);
            let r = RectF { x: list.x + column as f32 * (w + COLUMN_GAP), y: list.y + RECENT_HEAD + row as f32 * row_h, w, h: row_h };
            self.draw_recent_row(p, r, i, hits);
        }
    }

    /// Hermes' work, one click away however long ago the talk was left:
    /// a chip in `head` that ends at `right`.
    fn draw_history_chip(&self, p: &mut Painter, head: RectF, right: f32, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        if self.talk.is_some() && crate::ai::hermes::exe().is_some() {
            let busy = self.talk.as_ref().is_some_and(|t| t.busy());
            let label = if busy { "Hermes is working" } else { "Hermes history" };
            let cst = TextStyle { size: 11.0, weight: 600, color: if busy { theme.accent } else { theme.text }, ..TextStyle::default() };
            let w = p.text_width(label, &cst).ceil() + 34.0;
            let chip = RectF { x: right - w, y: head.y + (head.h - 20.0) / 2.0, w, h: 20.0 };
            p.round_rect(chip, 10.0, faint(if busy { theme.accent } else { theme.text }, if busy { 0x30 } else { 0x1A }));
            p.icon('\u{E81C}', RectF { x: chip.x + 7.0, w: 14.0, ..chip }, 10.0, cst.color);
            p.text(label, RectF { x: chip.x + 24.0, w: chip.w - 28.0, ..chip }, &cst);
            hits.push(HitRegion { rect: chip, action: Action::Search(SearchAction::History), drag: false });
        }
    }

    fn draw_recent_row(&self, p: &mut Painter, r: RectF, i: usize, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let f = &self.found[i];
        let here = i == self.selected && !self.waits_for_word();
        if here {
            p.round_rect(r, 9.0, faint(theme.text, 0x1C));
        }
        let x = self.draw_icon(p, r, f);
        let forget = RectF { x: r.x + r.w - FORGET_W - 4.0, w: FORGET_W, ..r };
        p.icon(GLYPH_FORGET, forget, 9.0, theme.subtext);
        let st = TextStyle { size: 13.0, color: theme.text, ..TextStyle::default() };
        let name = if here && self.failed { tr("Couldn't be opened") } else { f.shown_name() };
        p.text(name, RectF { x, w: forget.x - x - 4.0, ..r }, &st);
        hits.push(HitRegion { rect: r, action: Action::Search(SearchAction::Open(i)), drag: false });
        hits.push(HitRegion { rect: forget, action: Action::Search(SearchAction::Forget(i)), drag: false });
    }

    /// Draws a row's icon; where its name starts.
    fn draw_icon(&self, p: &mut Painter, r: RectF, f: &Found) -> f32 {
        let icon = RectF { x: r.x + 9.0, y: r.y + (r.h - ICON) / 2.0, w: ICON, h: ICON };
        let color = p.theme.subtext;
        match icon_of(&f.target).and_then(|of| self.icons.get(&of)) {
            Some(bmp) => p.scaled_image(bmp, icon),
            None => p.icon(glyph_of(&f.target), icon, 14.0, color),
        }
        icon.x + ICON + 10.0
    }

    fn draw_hint(&self, p: &mut Painter, r: RectF) {
        let theme = p.theme.clone();
        let st = TextStyle { size: 12.5, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
        let y = r.y + r.h / 2.0 - 22.0;
        p.text(tr("Apps, Windows settings and your files, by name"), RectF { y, h: 20.0, ..r }, &st);
        let keys = if self.no_files { tr("Windows' search isn't running, so files are left out") } else { tr("Enter opens  ·  Ctrl+Enter shows the folder  ·  Esc closes") };
        p.text(keys, RectF { y: y + 22.0, h: 20.0, ..r }, &TextStyle { size: 11.5, ..st });
    }
}

impl Panel for SearchPanel {
    fn id(&self) -> PanelId {
        PanelId::Search
    }

    fn take_popups(&mut self) -> Vec<crate::popups::PopupKind> {
        std::mem::take(&mut self.popups)
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        self.open = true;
        let shell = self.shell.get_or_insert_with(|| Shell::start(ctx.tx.clone()));
        // Apps may have been installed since; the old list serves meanwhile.
        shell.apps();
        self.many = ctx.cfg.search.new_window.clone();
        self.forget_windows();
        self.index.get_or_insert_with(|| Files::start(ctx.tx.clone()));
        super::rates::warm();
        if !self.recent.is_loaded() {
            self.recent = Recent::load(data_dir().join("search.json"));
        }
        if !self.uses.is_loaded() {
            self.uses = Uses::load(data_dir().join("search-uses.json"));
        }
        self.read_clips();
        let soon = self.left_talk.take().is_some_and(|at| at.elapsed() < KEEP_TALK);
        // Hermes still at it: the talk shows, however long ago it was left.
        let busy = self.talk.as_ref().is_some_and(|t| t.busy());
        if !self.talking && (soon || busy || std::mem::take(&mut self.unread)) && self.talk.as_ref().is_some_and(|t| t.last_asked().is_some()) {
            self.talking = true;
        }
        self.unread = false;
        self.refresh();
        if self.talking
            && let Some(t) = self.talk.as_mut()
        {
            t.on_open(ctx);
        }
    }

    fn on_close(&mut self, ctx: &mut Ctx) {
        self.open = false;
        if let Some(t) = self.talk.as_mut() {
            t.on_close(ctx);
            // Back on the results next time, unless Hermes is still answering
            // or the island opens again soon.
            if self.talking {
                self.left_talk = Some(std::time::Instant::now());
            }
            self.talking &= t.busy();
        }
        self.field.release();
        self.field.text.clear();
        self.files.clear();
        self.found.clear();
        self.forget_windows();
        self.selected = 0;
        self.scroll = 0.0;
        self.seen = 0;
        // Answers still on their way are for a search that is over.
        self.asked += 1;
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        if self.talking
            && let Some(t) = self.talk.as_mut()
        {
            return t.draw(p, area, hits);
        }
        let theme = p.theme.clone();
        let bar = RectF { h: FIELD_H, ..area };
        p.round_rect(bar, FIELD_H / 2.0, faint(theme.text, if self.field.active() { 0x20 } else { 0x14 }));
        p.icon(GLYPH_SEARCH, RectF { x: bar.x + 8.0, w: 28.0, ..bar }, 14.0, theme.subtext);
        self.field.draw(p, RectF { x: bar.x + 40.0, w: bar.w - 56.0, ..bar }, tr("Search"), 14.0);
        hits.push(HitRegion { rect: bar, action: Action::Search(SearchAction::Focus), drag: false });
        let list = RectF { y: area.y + FIELD_H + FIELD_GAP, h: area.h - FIELD_H - FIELD_GAP, ..area };
        if self.shows_recent() && !self.found.is_empty() {
            self.rows = recent_fit(list.h - RECENT_HEAD).0;
            self.draw_recent(p, list, hits);
            return;
        }
        self.rows = ((list.h / ROW_H).floor() as usize).max(1);
        if self.found.is_empty() {
            self.draw_hint(p, list);
            if self.shows_recent() {
                let head = RectF { x: list.x + 9.0, w: list.w - 18.0, h: RECENT_HEAD, ..list };
                self.draw_history_chip(p, head, head.x + head.w, hits);
            }
            return;
        }
        let content = self.found.len() as f32 * ROW_H;
        self.room = list.h;
        if self.seen != self.selected {
            self.scroll = scroll_to_show(self.scroll, self.selected, list.h);
            self.seen = self.selected;
        }
        self.scroll = self.scroll.clamp(0.0, (content - list.h).max(0.0));
        crate::ui::scroll::report(list, self.scroll, content, false, WHEEL_STEP);
        let first = (self.scroll / ROW_H) as usize;
        let into = self.scroll - first as f32 * ROW_H;
        // A row half scrolled out is drawn and clicked only where it shows.
        p.push_clip(list);
        for (k, i) in (first..self.found.len()).take(self.rows + 2).enumerate() {
            let at = RectF { y: list.y + k as f32 * ROW_H - into, h: ROW_H, ..list };
            let before = hits.len();
            self.draw_row(p, at, i, hits);
            for h in &mut hits[before..] {
                let (top, bottom) = (h.rect.y.max(list.y), (h.rect.y + h.rect.h).min(list.y + list.h));
                h.rect = RectF { y: top, h: (bottom - top).max(0.0), ..h.rect };
            }
        }
        p.pop_clip();
    }

    fn on_action(&mut self, a: &Action, ctx: &mut Ctx) -> bool {
        if *a == Action::Cmd(CmdAction::Back) {
            self.back_to_results(ctx);
            return true;
        }
        if matches!(a, Action::Cmd(_) | Action::Ai(_)) {
            return self.talk.as_mut().is_some_and(|t| t.on_action(a, ctx));
        }
        let Action::Search(a) = a else { return false };
        match a {
            SearchAction::Focus if self.talking => {
                if let Some(t) = self.talk.as_mut() {
                    t.on_open(ctx);
                }
            }
            SearchAction::Focus => self.field.focus(ctx.hwnd),
            SearchAction::Open(i) => self.run(*i, false, ctx),
            SearchAction::Show(i) => self.run(*i, true, ctx),
            SearchAction::Forget(i) => {
                if let Some(f) = self.found.get(*i) {
                    self.recent.forget(&f.target);
                    self.refresh();
                }
            }
            SearchAction::ForgetAll => {
                self.recent.clear();
                self.refresh();
            }
            SearchAction::History => {
                let Some(talk) = self.talk.as_mut() else { return false };
                self.field.release();
                self.talking = true;
                talk.show_history(ctx.hwnd);
            }
        }
        true
    }

    fn on_char(&mut self, c: char, ctx: &mut Ctx) -> bool {
        if std::mem::take(&mut self.esc_taken) && c == '\u{1b}' {
            return true;
        }
        if self.talking {
            return self.talk.as_mut().is_some_and(|t| t.on_char(c, ctx));
        }
        match c {
            '\r' => self.enter(false, ctx),
            // Ctrl+Enter.
            '\n' => self.enter(true, ctx),
            CTRL_V => {
                if !read_text(ctx.hwnd).is_some_and(|t| self.field.paste(&t)) {
                    return false;
                }
                self.look();
            }
            '\u{1b}' if self.field.text.is_empty() => ctx.tx.send(AppEvent::CloseIsland),
            _ => {
                let (before, chosen) = (self.field.text.clone(), self.field.all_selected());
                self.field.type_char(c);
                if self.field.text == before {
                    // Ctrl+A only marks the text: a redraw, no new search.
                    return self.field.all_selected() != chosen;
                }
                self.look();
            }
        }
        true
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, ctx: &mut Ctx) -> bool {
        if self.talking {
            // Esc in the History goes back to the talk, not to the results.
            if key == VK_ESCAPE && self.talk.as_ref().is_some_and(|t| t.in_history()) {
                self.esc_taken = true;
                return self.talk.as_mut().is_some_and(|t| t.on_key(key, ctx));
            }
            if key == VK_ESCAPE {
                self.back_to_results(ctx);
                self.esc_taken = true;
                return true;
            }
            return self.talk.as_mut().is_some_and(|t| t.on_key(key, ctx));
        }
        // With something typed, the caret keys move in it (an empty field
        // leaves Left and Right to the recent apps).
        if !self.field.text.is_empty() {
            let before = self.field.text.clone();
            if self.field.on_key(key) {
                if self.field.text != before {
                    self.look();
                }
                return true;
            }
        }
        let to = if self.shows_recent() { moved_across(self.selected, key, self.rows, self.found.len()) } else { moved(self.selected, key, self.rows, self.found.len()) };
        let Some(to) = to else { return false };
        self.selected = to;
        (self.web_meant, self.failed) = (true, false);
        true
    }

    fn smooth_wheel(&self) -> bool {
        !self.talking
    }

    fn on_press(&mut self, x: f32, y: f32, ctx: &mut Ctx) -> bool {
        if !self.talking {
            return self.field.active() && self.field.press(x, y, ctx.hwnd);
        }
        self.talk.as_mut().is_some_and(|t| t.on_press(x, y, ctx))
    }

    fn on_press_move(&mut self, x: f32, y: f32) {
        if !self.talking {
            if self.field.active() {
                self.field.drag(x);
            }
        } else if let Some(t) = self.talk.as_mut() {
            t.on_press_move(x, y);
        }
    }

    fn on_hover(&mut self, x: f32, y: f32) {
        if self.talking
            && let Some(t) = self.talk.as_mut()
        {
            t.on_hover(x, y);
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        self.talk.as_ref().filter(|_| self.talking).and_then(|t| t.tick_ms())
    }

    /// What Hermes is at, on the closed island while it works.
    fn countdown(&self) -> Option<String> {
        let working = self.talk.as_ref().and_then(|t| t.status());
        working.or_else(|| self.unread.then(|| "Hermes answered \u{00B7} open to read".to_string()))
    }

    fn wants_front(&self) -> bool {
        self.unread || self.talk.as_ref().is_some_and(|t| t.busy())
    }

    /// The list glides, and the selection stays among the rows on view.
    fn set_scroll(&mut self, offset: f32) {
        self.scroll = offset;
        if self.found.is_empty() {
            return;
        }
        let (first, last) = whole_rows(offset, self.room);
        let to = self.selected.clamp(first, last.min(self.found.len() - 1));
        if to != self.selected {
            self.selected = to;
            (self.web_meant, self.failed) = (true, false);
        }
        self.seen = self.selected;
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
        if self.talking {
            return self.talk.as_mut().is_some_and(|t| t.on_wheel(delta));
        }
        // Without animations the wheel moves the selection, a row a notch.
        let key = if delta > 0 { VK_UP } else { VK_DOWN };
        let to = moved(self.selected, key, self.rows, self.found.len());
        let changed = to.is_some_and(|t| t != self.selected);
        self.selected = to.unwrap_or(self.selected);
        if changed {
            (self.web_meant, self.failed) = (true, false);
        }
        changed
    }

    fn holds_open(&self) -> bool {
        if self.talking {
            return self.talk.as_ref().is_some_and(|t| t.holds_open());
        }
        self.field.has_keyboard()
    }

    fn on_event(&mut self, e: &AppEvent, ctx: &mut Ctx) -> bool {
        // Alarms, files found and Hermes' answers, also while the results show.
        let heard = self.talk.as_mut().is_some_and(|t| t.on_event(e, ctx));
        let talked = heard && self.talking;
        if heard
            && !self.open
            && matches!(e, AppEvent::HermesAnswer { .. })
            && let Some(answer) = self.talk.as_ref().and_then(|t| t.last_answer())
        {
            // Answered while the island was closed: say so, and show the
            // talk when it opens next.
            let line: String = answer.lines().find(|l| !l.trim().is_empty()).unwrap_or("").chars().take(90).collect();
            self.popups.push(crate::popups::PopupKind::Note { glyph: GLYPH_ASK, title: "Hermes answered".into(), detail: line });
            self.left_talk = Some(std::time::Instant::now());
            self.talking = false;
            self.unread = true;
        }
        let AppEvent::Search(news) = e else { return talked };
        match news {
            News::Apps(list) => {
                if let Some(t) = self.talk.as_mut() {
                    t.set_apps(list.clone());
                }
                self.apps = list.clone();
                self.refresh();
            }
            News::Files { asked, paths } => {
                if *asked != self.asked {
                    return false;
                }
                self.no_files = paths.is_none();
                self.files = paths.clone().unwrap_or_default();
                self.refresh_late();
            }
            News::Inside { asked, paths } => {
                if *asked != self.asked {
                    return false;
                }
                self.inside = paths.clone();
                self.refresh_late();
            }
            News::Windows(list) => {
                // Ones asked for before Search closed are out of date.
                self.windows.extend(list.iter().filter(|(id, _)| self.windows_asked.contains(id)).cloned());
                self.refresh_late();
            }
            News::Icon { of, size, pixels } => match upload_pbgra(ctx.dev, size.0, size.1, pixels) {
                Ok(bmp) => {
                    self.icons.insert(of.clone(), bmp);
                }
                Err(e) => log::debug(&format!("search icon failed: {e}")),
            },
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unread_answer_shows_closed_and_brings_the_talk_to_front() {
        let (tx, _rx) = EventSender::new(windows::Win32::Foundation::HWND::default());
        let mut s = SearchPanel::with_talk(&tx);
        assert!(!s.wants_front() && s.countdown().is_none());
        s.unread = true;
        assert!(s.wants_front());
        assert_eq!(s.countdown().as_deref(), Some("Hermes answered \u{00B7} open to read"));
    }

    #[test]
    fn a_long_path_fits_in_the_field_whole() {
        let path = format!("C:/{}report.pdf", "a long folder name/".repeat(12));
        let mut s = SearchPanel::new();
        assert!(s.field.paste(&path));
        assert_eq!(s.field.text, path);
    }

    #[test]
    fn recent_fits_five_rows_at_the_default_height_and_fills_the_list() {
        // The island's default open height (260) less the tabs, margins,
        // search field and the "Recent" line.
        let room = 260.0 - 40.0 - 6.0 - 16.0 - FIELD_H - FIELD_GAP - RECENT_HEAD;
        let (rows, h) = recent_fit(room);
        assert_eq!(rows, 5);
        assert!((rows as f32 * h - room).abs() < 0.01, "no gap under the last row");
        assert_eq!(recent_fit(10.0).0, 1, "always one row");
    }

    #[test]
    fn the_selected_row_is_always_on_view() {
        // Rows are 30 high and the list shows 90 (three rows).
        assert_eq!(scroll_to_show(0.0, 0, 90.0), 0.0);
        assert_eq!(scroll_to_show(0.0, 2, 90.0), 0.0);
        assert_eq!(scroll_to_show(0.0, 5, 90.0), 90.0);
        assert_eq!(scroll_to_show(120.0, 1, 90.0), 30.0);
        assert_eq!(scroll_to_show(30.0, 2, 90.0), 30.0);
        assert_eq!(whole_rows(0.0, 90.0), (0, 2));
        assert_eq!(whole_rows(45.0, 90.0), (2, 3));
    }

    #[test]
    fn keys_move_the_selection_and_stop_at_the_ends() {
        assert_eq!(moved(0, VK_DOWN, 5, 3), Some(1));
        assert_eq!(moved(2, VK_DOWN, 5, 3), Some(2));
        assert_eq!(moved(0, VK_UP, 5, 3), Some(0));
        assert_eq!(moved(1, VK_NEXT, 5, 12), Some(6));
        assert_eq!(moved(0, VK_DOWN, 5, 0), None);
        assert_eq!(moved(0, VIRTUAL_KEY(0x41), 5, 3), None);
    }

    #[test]
    fn left_and_right_go_to_the_other_column_if_there_is_a_row() {
        assert_eq!(moved_across(1, VK_RIGHT, 5, 10), Some(6));
        assert_eq!(moved_across(6, VK_LEFT, 5, 10), Some(1));
        assert_eq!(moved_across(3, VK_RIGHT, 5, 7), Some(3));
        assert_eq!(moved_across(1, VK_LEFT, 5, 7), Some(1));
        assert_eq!(moved_across(4, VK_DOWN, 5, 7), Some(5));
    }

    fn opened(names: &[&str]) -> SearchPanel {
        let mut s = SearchPanel::new();
        for n in names.iter().rev() {
            s.recent.add(&Found { name: n.to_string(), detail: String::new(), target: Target::File(format!("D:\\{n}")) });
        }
        s.refresh();
        s
    }

    #[test]
    fn copied_texts_kept_private_are_never_searched() {
        let json = br#"[{"id":1,"kind":"Text","text":"hunter2","files":[],"image_file":null,"pinned":false,"at_ms":0,"private":true},
            {"id":2,"kind":"Text","text":"resi 123","files":[],"image_file":null,"pinned":false,"at_ms":0},
            {"id":3,"kind":"Image","text":null,"files":[],"image_file":"a.png","pinned":false,"at_ms":0}]"#;
        assert_eq!(copied_texts(json), ["resi 123"]);
        assert!(copied_texts(b"{broken").is_empty());
    }

    #[test]
    fn what_was_opened_shows_until_something_is_typed() {
        let mut s = opened(&["b.txt", "a.txt"]);
        assert_eq!(s.found.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["b.txt", "a.txt"]);
        s.field.text = "bluetooth".into();
        s.look();
        assert!(s.found.iter().all(|f| f.name != "b.txt"));
        s.field.text.clear();
        s.look();
        assert_eq!(s.found.len(), 2);
    }

    /// Run with NP_SHOTS set to look at it.
    #[test]
    fn ten_fit_and_each_can_be_opened_or_taken_off() {
        let names = ["Holiday plan.docx", "A file with quite a long name that has to be cut somewhere.pdf", "Budget.xlsx", "Photos", "Song.mp3", "Notes.txt", "Invoice.pdf", "Report.docx", "Slides.pptx", "Plan.png"];
        let mut s = opened(&names);
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("search-recent", 528, 198, |p| s.draw(p, RectF { x: 0.0, y: 0.0, w: 528.0, h: 198.0 }, &mut hits));
        let has = |a: SearchAction| hits.iter().any(|h| matches!(&h.action, Action::Search(b) if *b == a));
        assert!(has(SearchAction::Open(9)) && has(SearchAction::Forget(9)) && has(SearchAction::ForgetAll));
        assert!(hits.iter().all(|h| h.rect.y + h.rect.h <= 198.0));
    }

    #[test]
    fn the_web_row_is_only_meant_when_gone_to() {
        let mut s = SearchPanel::new();
        s.field.text = "my salary".into();
        s.look();
        assert!(s.found.len() == 1 && s.waits_for_word());
        s.web_meant = true;
        assert!(!s.waits_for_word());
        // Typing on takes it back; a file needs no second word.
        s.look();
        assert!(s.waits_for_word());
        s.files = vec!["D:\\my salary.xlsx".into()];
        s.refresh();
        assert!(!s.waits_for_word());
    }

    #[test]
    fn typing_finds_at_once_and_late_answers_are_dropped() {
        let mut s = SearchPanel::new();
        s.apps = vec![AppItem { name: "Notepad".into(), id: "n".into() }];
        s.field.text = "note".into();
        s.look();
        assert_eq!(s.found[0].name, "Notepad");
        s.files = vec!["D:\\notes.txt".into(), "D:\\other.txt".into()];
        s.look();
        assert_eq!(s.files, ["D:\\notes.txt"]);
        assert_eq!(s.asked, 2);
    }

    /// Run with NP_SHOTS set to look at it.
    #[test]
    fn a_running_app_lists_its_windows_and_offers_a_new_one() {
        let mut s = SearchPanel::new();
        s.apps = vec![AppItem { name: "Visual Studio Code".into(), id: "code".into() }, AppItem { name: "Visual Studio".into(), id: "vs".into() }];
        s.windows.insert("code".into(), Open { running: true, listed: vec![(7, "main.rs - PixelPerch".into()), (8, String::new())] });
        s.field.text = "visual".into();
        s.look();
        let at = s.found.iter().position(|f| f.target == Target::App("code".into())).unwrap();
        assert_eq!(s.found[at + 1].target, Target::Window(7));
        assert_eq!((s.selected, s.found.len()), (0, 5), "two apps, two windows and the web");
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("search-windows", 528, 198, |p| s.draw(p, RectF { x: 0.0, y: 0.0, w: 528.0, h: 198.0 }, &mut hits));
        let plus = |i| hits.iter().any(|h| matches!(h.action, Action::Search(SearchAction::Show(n)) if n == i));
        assert!(plus(at) && !plus(at + 1) && !plus(if at == 0 { 3 } else { 0 }), "only the app that runs");
    }

    #[test]
    #[ignore = "a picture for the README"]
    fn picture_search() {
        let mut s = opened(&["Holiday plan.docx", "Budget.xlsx", "Photos", "Evening.mp3", "Notes.txt", "Invoice.pdf", "Report.docx", "Slides.pptx"]);
        crate::ui::painter::shot::tab(PanelId::Search, |p, area, hits| s.draw(p, area, hits));
    }

    #[test]
    #[ignore = "a picture of files with the words inside and copied texts"]
    fn picture_search_smart() {
        let mut s = SearchPanel::new();
        s.field = Field::typed("resi jne");
        s.files = vec![r"D:\Toko\Resi JNE Desember.xlsx".into()];
        s.inside = vec![r"D:\Toko\Catatan kirim.txt".into()];
        s.clips = vec!["Nomor resi JNE 0123 4567 8890\nkirim besok pagi".into()];
        s.refresh();
        crate::ui::painter::shot::tab(PanelId::Search, |p, area, hits| s.draw(p, area, hits));
    }

    #[test]
    #[ignore = "a picture of a word selected in the middle of what is typed"]
    fn picture_search_selection() {
        let mut s = opened(&["Holiday plan.docx", "Budget.xlsx"]);
        s.field = Field::typed_and_selected("open google chrome", 5, 11);
        crate::ui::painter::shot::tab(PanelId::Search, |p, area, hits| s.draw(p, area, hits));
    }
}
