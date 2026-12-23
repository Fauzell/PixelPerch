//! A one-line text field in the island: what is typed, and the keyboard,
//! which it takes when clicked and hands back when done.

use std::cell::RefCell;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::DirectWrite::{DWRITE_HIT_TEST_METRICS, IDWriteTextLayout};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_DELETE, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};
use windows::core::BOOL;

use super::edit::{Text, from_utf16, to_utf16};
use crate::clipboard::watch::{self, Payload};
use crate::config::Rgba;
use crate::layout::RectF;
use crate::log;
use crate::ui::painter::{Painter, TextStyle};

pub const MAX_TEXT: usize = 64;
/// What Windows types for Ctrl and a letter, and for Ctrl+Backspace.
const CTRL_A: char = '\u{1}';
const CTRL_C: char = '\u{3}';
const CTRL_V: char = '\u{16}';
const CTRL_X: char = '\u{18}';
const CTRL_Z: char = '\u{1a}';
const CTRL_BACKSPACE: char = '\u{7f}';
const CARET_H: f32 = 14.0;

/// The keyboard while something in the island is typed into.
#[derive(Default)]
pub struct Keyboard {
    active: bool,
    /// The window that had the keyboard before, and the island's own.
    prev: Option<isize>,
    own: isize,
}

impl Keyboard {
    pub fn active(&self) -> bool {
        self.active
    }

    /// Takes the keyboard for the island's window.
    pub fn focus(&mut self, hwnd: HWND) {
        if self.has_keyboard() {
            return;
        }
        self.active = true;
        self.own = hwnd.0 as isize;
        let prev = unsafe { GetForegroundWindow() };
        if prev != hwnd {
            self.prev = Some(prev.0 as isize);
        }
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// Whether what is typed comes here: the user may have clicked into
    /// another window since.
    pub fn has_keyboard(&self) -> bool {
        self.active && unsafe { GetForegroundWindow() }.0 as isize == self.own
    }

    /// Done, with the keyboard about to go elsewhere by itself.
    pub fn let_go(&mut self) {
        self.active = false;
        self.prev = None;
    }

    /// Gives the keyboard back to the window that had it, unless the user
    /// has already moved on to another.
    pub fn release(&mut self) {
        let ours = self.has_keyboard();
        self.active = false;
        if let Some(h) = self.prev.take().filter(|_| ours) {
            unsafe {
                let _ = SetForegroundWindow(HWND(h as *mut _));
            }
        }
    }

}

pub struct Field {
    /// What is typed. A panel may set it itself: the caret then goes to its end.
    pub text: String,
    keys: Keyboard,
    /// The caret, the selection and the steps to undo, kept in step with `text`.
    edit: Text,
    /// The most characters it takes.
    most: usize,
    /// As drawn last, for the mouse and for scrolling along with the caret.
    drawn: RefCell<Drawn>,
}

#[derive(Default)]
struct Drawn {
    area: RectF,
    scroll: f32,
    /// The text laid out on one line, and the text and size it was laid out from.
    lines: Option<(String, u32, IDWriteTextLayout)>,
}

fn held(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0.into()) < 0 }
}

impl Default for Field {
    fn default() -> Self {
        Field::with_room(MAX_TEXT)
    }
}

impl Field {
    /// A field for longer texts than usual.
    pub fn with_room(most: usize) -> Field {
        Field { text: String::new(), keys: Keyboard::default(), edit: Text::default(), most, drawn: RefCell::default() }
    }

    /// Being typed into, for a picture: without a window.
    #[cfg(test)]
    pub fn typed(text: &str) -> Field {
        Field { text: text.into(), keys: Keyboard { active: true, ..Keyboard::default() }, edit: Text::new(text), ..Field::default() }
    }

    /// The same, with `from..to` selected.
    #[cfg(test)]
    pub fn typed_and_selected(text: &str, from: usize, to: usize) -> Field {
        let mut f = Field::typed(text);
        f.edit.go_to(from, false);
        f.edit.go_to(to, true);
        f
    }

    pub fn active(&self) -> bool {
        self.keys.active()
    }

    pub fn focus(&mut self, hwnd: HWND) {
        self.keys.focus(hwnd);
    }

    pub fn has_keyboard(&self) -> bool {
        self.keys.has_keyboard()
    }

    pub fn let_go(&mut self) {
        self.keys.let_go();
    }

    pub fn release(&mut self) {
        self.keys.release();
    }

    /// The text was set from outside: the caret goes to its end.
    fn sync(&mut self) {
        if self.edit.as_str() != self.text {
            self.edit = Text::new(&self.text);
        }
    }

    fn done(&mut self) {
        if self.edit.as_str() != self.text {
            self.text = self.edit.as_str().to_string();
        }
    }

    /// The caret and the selection, as they are now.
    fn marks(&self) -> (usize, std::ops::Range<usize>) {
        if self.edit.as_str() == self.text {
            (self.edit.caret(), self.edit.selection())
        } else {
            (self.text.len(), self.text.len()..self.text.len())
        }
    }

    /// How many more characters fit, the selection being replaced.
    fn room(&self) -> usize {
        let (_, sel) = self.marks();
        let kept = self.text.chars().count() - self.text[sel].chars().count();
        self.most.saturating_sub(kept)
    }

    /// A typed character, or Ctrl and a letter: Backspace, with Ctrl a whole
    /// word; Esc clears; Ctrl+A selects all, Ctrl+Z undoes, Ctrl+C, X and V
    /// copy, cut and paste.
    pub fn type_char(&mut self, c: char) {
        self.sync();
        match c {
            CTRL_A => self.edit.select_all(),
            '\u{8}' => self.edit.backspace(false),
            CTRL_BACKSPACE => self.edit.backspace(true),
            '\u{1b}' => {
                self.edit.select_all();
                self.edit.backspace(false);
            }
            CTRL_Z => {
                self.edit.undo();
            }
            CTRL_C => {
                self.copy();
            }
            CTRL_X => {
                if self.copy() {
                    self.edit.backspace(false);
                }
            }
            CTRL_V => {
                if let Some(t) = watch::read_text(self.window()) {
                    self.paste(&t);
                }
                return;
            }
            c if c.is_control() => {}
            _ if self.room() == 0 => {}
            c => self.edit.type_char(c),
        }
        self.done();
    }

    fn window(&self) -> HWND {
        HWND(self.keys.own as *mut _)
    }

    /// Puts the selection on the clipboard; false when nothing is selected.
    fn copy(&self) -> bool {
        let chosen = self.edit.selected();
        if chosen.is_empty() {
            return false;
        }
        if let Err(e) = watch::write(self.window(), Payload::Text(chosen)) {
            log::debug(&format!("copying from a field failed: {e}"));
        }
        true
    }

    /// Puts `text` in at the caret, or in place of the selection, as one
    /// line: a line break in it never counts as Enter. False when nothing changed.
    pub fn paste(&mut self, text: &str) -> bool {
        self.sync();
        let line: String = text.trim().chars().map(|c| if c.is_control() { ' ' } else { c }).take(self.room()).collect();
        if line.is_empty() {
            return false;
        }
        self.edit.insert(&line);
        self.done();
        true
    }

    /// The caret keys: Left and Right (with Ctrl by words), Home and End,
    /// Delete (with Ctrl a word); Shift selects. False for other keys.
    pub fn on_key(&mut self, key: VIRTUAL_KEY) -> bool {
        if !self.active() {
            return false;
        }
        self.sync();
        let (word, select) = (held(VK_CONTROL), held(VK_SHIFT));
        match key {
            VK_LEFT => self.edit.left(word, select),
            VK_RIGHT => self.edit.right(word, select),
            VK_HOME => self.edit.go_to(0, select),
            VK_END => self.edit.go_to(self.text.len(), select),
            VK_DELETE => self.edit.delete(word),
            _ => return false,
        }
        self.done();
        true
    }

    /// The button went down at a point of the island. In here, the caret goes
    /// there (with Shift the selection reaches there) and the field takes the keyboard.
    pub fn press(&mut self, x: f32, y: f32, hwnd: HWND) -> bool {
        let area = self.drawn.borrow().area;
        if area.w <= 0.0 || !area.contains(x, y) {
            return false;
        }
        let select = held(VK_SHIFT) && self.has_keyboard();
        self.focus(hwnd);
        self.point(x, select);
        true
    }

    /// Still down and moved: selects up to there.
    pub fn drag(&mut self, x: f32) {
        self.point(x, true);
    }

    fn point(&mut self, x: f32, select: bool) {
        self.sync();
        if let Some(at) = self.at(x) {
            self.edit.go_to(at, select);
        }
    }

    /// The place in the text nearest to `x` on the island.
    fn at(&self, x: f32) -> Option<usize> {
        let drawn = self.drawn.borrow();
        let (text, _, lines) = drawn.lines.as_ref().filter(|(t, _, _)| *t == self.text)?;
        let (mut after, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
        unsafe { lines.HitTestPoint(x - drawn.area.x + drawn.scroll, 1.0, &mut after, &mut inside, &mut m).ok()? };
        Some(from_utf16(text, m.textPosition + if after.as_bool() { m.length } else { 0 }))
    }

    /// Whether all of the text is selected.
    pub fn all_selected(&self) -> bool {
        let (_, sel) = self.marks();
        !self.text.is_empty() && sel == (0..self.text.len())
    }

    /// The text (or `hint` while empty and unused) in `r`, with the caret and
    /// the selection; a long text scrolls to keep the caret in view.
    pub fn draw(&self, p: &mut Painter, r: RectF, hint: &str, size: f32) {
        let mut drawn = self.drawn.borrow_mut();
        drawn.area = r;
        if self.text.is_empty() {
            // The hint stays until something is typed, as in macOS' fields,
            // with the caret at its start while typing.
            drawn.scroll = 0.0;
            p.text(hint, r, &TextStyle { size, color: p.theme.subtext, ..TextStyle::default() });
            if self.active() {
                let caret = RectF { x: r.x, y: r.y + (r.h - CARET_H) / 2.0, w: 1.5, h: CARET_H };
                let c = p.theme.text;
                p.round_rect(caret, 0.75, c);
            }
            return;
        }
        let st = TextStyle { size, color: p.theme.text, ellipsis: false, ..TextStyle::default() };
        let key = size.to_bits();
        if !drawn.lines.as_ref().is_some_and(|(t, k, _)| *t == self.text && *k == key) {
            drawn.lines = p.lines(&self.text, 100_000.0, &st).map(|l| (self.text.clone(), key, l));
        }
        let x_of = |at: usize| -> f32 {
            let Some((t, _, lines)) = drawn.lines.as_ref() else { return 0.0 };
            let (mut x, mut y, mut m) = (0f32, 0f32, DWRITE_HIT_TEST_METRICS::default());
            match unsafe { lines.HitTestTextPosition(to_utf16(t, at), false, &mut x, &mut y, &mut m) } {
                Ok(()) => x,
                Err(_) => 0.0,
            }
        };
        let (caret, sel) = self.marks();
        let tw = x_of(self.text.len());
        let cx = x_of(caret);
        let (a, b) = (x_of(sel.start), x_of(sel.end));
        let scroll = if self.active() { scrolled(drawn.scroll, cx, tw, r.w) } else { 0.0 };
        drawn.scroll = scroll;
        let left = r.x - scroll;
        p.push_clip(RectF { x: r.x - 3.0, w: r.w + 6.0, ..r });
        if self.active() && !sel.is_empty() {
            // Marked behind, as Windows' fields do.
            let ac = p.theme.accent;
            let mark = RectF { x: left + a - 1.0, y: r.y + (r.h - CARET_H - 4.0) / 2.0, w: b - a + 2.0, h: CARET_H + 4.0 };
            p.round_rect(mark, 3.0, Rgba(ac.0, ac.1, ac.2, 0x70));
        }
        p.text(&self.text, RectF { x: left, w: tw + 4.0, ..r }, &st);
        if self.active() {
            // A drawn caret, centred in the box (a typed "|" sits low).
            let caret = RectF { x: left + cx, y: r.y + (r.h - CARET_H) / 2.0, w: 1.5, h: CARET_H };
            let c = p.theme.text;
            p.round_rect(caret, 0.75, c);
        }
        p.pop_clip();
    }
}

/// How far a text `text_w` wide scrolls in a field `field_w` wide so that the
/// caret at `caret_x` shows, moving as little as it can.
fn scrolled(scroll: f32, caret_x: f32, text_w: f32, field_w: f32) -> f32 {
    let most = (text_w + 3.0 - field_w).max(0.0);
    scroll.max(caret_x + 3.0 - field_w).min(caret_x).clamp(0.0, most)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_scrolls_only_as_far_as_the_caret_needs() {
        // Fits: no scrolling.
        assert_eq!(scrolled(0.0, 30.0, 30.0, 80.0), 0.0);
        // Caret at the end of a long text: its end shows.
        assert_eq!(scrolled(0.0, 200.0, 200.0, 80.0), 123.0);
        // Caret moved back out of view: scrolls back only that far.
        assert_eq!(scrolled(123.0, 100.0, 200.0, 80.0), 100.0);
        // Inside the view: stays.
        assert_eq!(scrolled(100.0, 150.0, 200.0, 80.0), 100.0);
        // Text got shorter: never past its end.
        assert_eq!(scrolled(123.0, 50.0, 50.0, 80.0), 0.0);
    }

    #[test]
    fn typing_goes_in_at_the_caret() {
        let mut f = Field::typed("helo");
        f.edit.left(false, false);
        f.type_char('l');
        assert_eq!(f.text, "hello");
        f.type_char('\u{8}');
        f.type_char('\u{8}');
        assert_eq!(f.text, "heo");
        f.type_char('\r');
        assert_eq!(f.text, "heo", "control characters are not typed");
        f.type_char('\u{1b}');
        assert_eq!(f.text, "", "Esc clears");
        f.type_char(CTRL_Z);
        assert_eq!(f.text, "heo", "and can be undone");
    }

    #[test]
    fn text_set_from_outside_puts_the_caret_at_its_end() {
        let mut f = Field::typed("abc");
        f.edit.go_to(0, false);
        f.text = "bluetooth".into();
        f.type_char('!');
        assert_eq!(f.text, "bluetooth!");
        f.text.clear();
        f.type_char('x');
        assert_eq!(f.text, "x");
    }

    #[test]
    fn what_is_pasted_is_one_line_at_the_caret_or_in_place_of_the_chosen() {
        let mut f = Field::typed("a ");
        assert!(f.paste(" b\r\nc\r\n"));
        assert_eq!(f.text, "a b  c");
        f.type_char(CTRL_A);
        assert!(f.paste("new") && !f.all_selected());
        assert_eq!(f.text, "new");
        f.edit.go_to(0, false);
        assert!(f.paste("a "));
        assert_eq!(f.text, "anew", "trimmed, at the caret");
        assert!(!f.paste("\r\n"), "nothing to add");
    }

    #[test]
    fn a_field_takes_no_more_than_it_has_room_for() {
        let mut f = Field::with_room(100);
        assert!(f.paste(&"x".repeat(500)));
        f.type_char('y');
        assert_eq!(f.text, "x".repeat(100));
        assert!(!f.paste("z"));
        f.type_char(CTRL_A);
        f.type_char('y');
        assert_eq!(f.text, "y", "typing over a selection makes room");
        let mut usual = Field::default();
        usual.paste(&"x".repeat(500));
        assert_eq!(usual.text.len(), MAX_TEXT);
    }

    #[test]
    fn ctrl_a_selects_everything_and_the_next_key_replaces_it() {
        let mut f = Field::typed("chrome");
        f.type_char(CTRL_A);
        assert!(f.all_selected() && f.text == "chrome");
        f.type_char('x');
        assert!(!f.all_selected());
        assert_eq!(f.text, "x");
        f.type_char(CTRL_A);
        f.type_char('\u{8}');
        assert_eq!(f.text, "", "Backspace clears what is selected");
        // Nothing to select in an empty field.
        f.type_char(CTRL_A);
        assert!(!f.all_selected());
    }

    #[test]
    fn ctrl_backspace_takes_the_word_before_the_caret_away() {
        let after = |s: &str| {
            let mut f = Field::typed(s);
            f.type_char(CTRL_BACKSPACE);
            f.text
        };
        assert_eq!(after("open google chrome"), "open google ");
        assert_eq!(after("open google  "), "open ", "with the spaces after it");
        assert_eq!(after("chrome"), "");
        assert_eq!(after("été à Genève"), "été à ");
        assert_eq!(after(""), "");
        let mut f = Field::typed("two words");
        f.type_char(CTRL_A);
        f.type_char(CTRL_BACKSPACE);
        assert_eq!(f.text, "", "all of it when all is selected");
        let mut f = Field::typed("open google chrome");
        f.edit.go_to("open google".len(), false);
        f.type_char(CTRL_BACKSPACE);
        assert_eq!(f.text, "open  chrome", "in the middle too");
    }
}
