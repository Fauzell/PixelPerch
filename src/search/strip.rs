//! Rows that the owner's JalurAtas strip carries out: timers and alarms
//! ("timer 5 menit", "jam 6:30", "batal timer") and its controls
//! ("bluetooth off", "dark", "volume 30"). Shown only while the strip runs;
//! picked, the typed text goes to it in one `WM_COPYDATA`, the same message
//! its own `--timer` uses. The strip parses the words itself.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COPYDATA};
use windows::core::w;

use super::{Found, Target};
use crate::i18n::tr;
use crate::log;

/// "TM", what the strip answers in `WM_COPYDATA`.
const COPY_TIMER: usize = 0x544D;
/// Words a timer or alarm starts with, as the strip reads them.
const TIMER_WORDS: [&str; 7] = ["timer", "alarm", "jam", "pukul", "ingatkan", "batal timer", "batalkan timer"];

/// Words of a control, what it is called and its glyph's name.
struct Ctl {
    words: &'static [&'static str],
    name: &'static str,
    /// It needs "on" or "off" to be shown (it has no toggle of its own).
    asks_state: bool,
}

const CONTROLS: [Ctl; 10] = [
    Ctl { words: &["bluetooth", "bt"], name: k!("Bluetooth"), asks_state: true },
    Ctl { words: &["dark", "gelap", "dark mode", "mode gelap"], name: k!("Dark mode"), asks_state: false },
    Ctl { words: &["light", "terang"], name: k!("Light"), asks_state: false },
    Ctl { words: &["mic", "mikrofon", "microphone"], name: k!("Microphone"), asks_state: false },
    Ctl { words: &["volume", "vol", "suara"], name: k!("Volume"), asks_state: false },
    Ctl { words: &["mute", "senyap"], name: k!("Muted"), asks_state: false },
    Ctl { words: &["awake", "terjaga", "keep awake"], name: k!("Keep awake"), asks_state: false },
    Ctl { words: &["night light", "night shift", "night"], name: k!("Night light"), asks_state: false },
    Ctl { words: &["lock", "kunci"], name: k!("Lock screen"), asks_state: false },
    Ctl { words: &["screenshot", "tangkap", "ss"], name: k!("Screenshot"), asks_state: false },
];

/// What a control row is: the strip's words, the name's key, and "On",
/// "Off" or a volume.
#[derive(Debug, PartialEq)]
pub enum Row {
    Timer,
    Control { name: &'static str, state: Option<&'static str>, volume: Option<u8> },
}

fn state_of(word: &str) -> Option<Option<&'static str>> {
    match word {
        "" => Some(None),
        "on" | "nyala" | "nyalakan" | "hidup" => Some(Some(k!("On"))),
        "off" | "mati" | "matikan" => Some(Some(k!("Off"))),
        _ => None,
    }
}

/// The rows `query` asks for, each with the text to send.
pub fn rows(query: &str) -> Vec<(Row, String)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let starts = |w: &str| q == w || q.starts_with(&format!("{w} "));
    if TIMER_WORDS.iter().any(|w| starts(w)) && (q.contains(|c: char| c.is_ascii_digit()) || q.contains("batal")) {
        return vec![(Row::Timer, q)];
    }
    let mut out = Vec::new();
    for c in &CONTROLS {
        // The longest word first, so "night light" wins over "night".
        let Some(word) = c.words.iter().copied().filter(|w| starts(w)).max_by_key(|w| w.len()) else {
            // Three letters typed of its first word show it too ("blu").
            if q.len() >= 3 && c.words[0].starts_with(&q) && c.words[0] != q {
                push_bare(c, &mut out);
            }
            continue;
        };
        let rest = q[word.len()..].trim();
        if c.words[0] == "volume" {
            match rest.parse::<u8>() {
                Ok(v) => out.push((Row::Control { name: c.name, state: None, volume: Some(v.min(100)) }, format!("ctl volume {}", v.min(100)))),
                Err(_) => continue,
            }
            continue;
        }
        let Some(state) = state_of(rest) else { continue };
        if state.is_none() && c.asks_state {
            push_bare(c, &mut out);
            continue;
        }
        let said = match state {
            Some(s) if s == k!("On") => " on",
            Some(_) => " off",
            None => "",
        };
        out.push((Row::Control { name: c.name, state, volume: None }, format!("ctl {}{said}", c.words[0])));
    }
    out
}

/// A control named without a state: "On" and "Off" when it needs one.
fn push_bare(c: &Ctl, out: &mut Vec<(Row, String)>) {
    if c.words[0] == "volume" {
        return;
    }
    if c.asks_state {
        for (state, said) in [(k!("On"), "on"), (k!("Off"), "off")] {
            out.push((Row::Control { name: c.name, state: Some(state), volume: None }, format!("ctl {} {said}", c.words[0])));
        }
    } else {
        out.push((Row::Control { name: c.name, state: None, volume: None }, format!("ctl {}", c.words[0])));
    }
}

fn strip() -> Option<HWND> {
    unsafe { FindWindowW(None, w!("JalurAtas")) }.ok().filter(|h| !h.0.is_null())
}

/// Whether the strip is there to carry words out.
pub fn running() -> bool {
    strip().is_some()
}

/// The rows for `query`, when the strip is there to carry them out.
pub fn found(query: &str) -> Vec<Found> {
    let rows = rows(query);
    if rows.is_empty() || strip().is_none() {
        return Vec::new();
    }
    rows.into_iter()
        .map(|(row, text)| {
            let (name, detail) = match row {
                Row::Timer => (query.trim().to_string(), k!("Timer")),
                Row::Control { name, state: Some(s), .. } => (format!("{} · {}", tr(name), tr(s)), k!("Quick Controls")),
                Row::Control { name, volume: Some(v), .. } => (format!("{} {v}%", tr(name)), k!("Quick Controls")),
                Row::Control { name, .. } => (tr(name).to_string(), k!("Quick Controls")),
            };
            Found { name, detail: detail.into(), target: Target::Strip(text) }
        })
        .collect()
}

/// Whether a row is a timer's (for its glyph).
pub fn is_timer(text: &str) -> bool {
    !text.starts_with("ctl ")
}

/// Hands `text` to the strip.
pub fn send(text: &str) {
    let Some(hwnd) = strip() else {
        log::debug("strip: not running");
        return;
    };
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let data = COPYDATASTRUCT { dwData: COPY_TIMER, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut _ };
    let mut answer = 0usize;
    unsafe {
        SendMessageTimeoutW(hwnd, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG, 2000, Some(&mut answer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(q: &str) -> Vec<String> {
        rows(q).into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn timers_go_to_the_strip_as_typed() {
        assert_eq!(texts("Timer 5 menit masak"), ["timer 5 menit masak"]);
        assert_eq!(texts("jam 6:30"), ["jam 6:30"]);
        assert_eq!(texts("batal timer"), ["batal timer"]);
        assert!(texts("timer").is_empty(), "nothing to set yet");
        assert!(texts("jamur").is_empty());
    }

    #[test]
    fn controls_are_read_with_their_state() {
        assert_eq!(texts("bluetooth off"), ["ctl bluetooth off"]);
        assert_eq!(texts("bt nyala"), ["ctl bluetooth on"]);
        assert_eq!(texts("bluetooth"), ["ctl bluetooth on", "ctl bluetooth off"]);
        assert_eq!(texts("gelap"), ["ctl dark"]);
        assert_eq!(texts("night light on"), ["ctl night light on"]);
        assert_eq!(texts("volume 30"), ["ctl volume 30"]);
        assert_eq!(texts("vol 250"), ["ctl volume 100"]);
    }

    #[test]
    fn other_words_are_left_to_search() {
        assert!(texts("volume").is_empty());
        assert!(texts("bluetooth settings").is_empty());
        assert!(texts("notepad").is_empty());
        assert!(texts("ss").len() == 1 && texts("ssh").is_empty());
        assert_eq!(texts("blu"), ["ctl bluetooth on", "ctl bluetooth off"]);
    }
}
