//! Turning a short, often messy line into one safe command.
//!
//! Only three things can happen: an alarm, a shutdown after a delay, or a
//! file search. There is no "run any program" path, so a typo or a strange
//! line can't do more than that. The parser is pure; the panel does the work.

use crate::calendar::dates::Day;
use crate::calendar::words::{self, Why};

/// One thing the panel may do.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Alarm {
        what: String,
        at: i64,
    },
    /// Seconds from now; the panel passes it to `shutdown.exe`.
    Shutdown {
        seconds: u64,
    },
    Find {
        query: String,
    },
    Cancel, // whatever is running (an alarm or a shutdown)
    CancelShutdown,
    CancelAlarm,
    Help,
}

const ALARM: &[&str] = &[
    "alarm",
    "remind",
    "reminder",
    "pengingat",
    "bangunkan",
    "dibangunkan",
    "bangun",
];
const SHUTDOWN: &[&str] = &["shutdown", "matikan", "matiin", "hentikan"];
const FIND: &[&str] = &["cari", "search", "find", "lookup"];
const CANCEL: &[&str] = &["batal", "cancel", "stop"];

/// A line the user typed, as lowercase words with punctuation kept only in a
/// clock (`7:30`).
fn normalize(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() || c == ':' {
            for lower in c.to_lowercase() {
                out.push(lower);
            }
        } else if c == '_' || c == '-' {
            out.push(' ');
        } else if c.is_whitespace() {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_any(text: &str, words: &[&str]) -> bool {
    text.split(' ').any(|w| words.contains(&w))
}

fn has_phrase(text: &str, phrase: &str) -> bool {
    let phrase: Vec<&str> = phrase.split(' ').collect();
    let text: Vec<&str> = text.split(' ').collect();
    text.windows(phrase.len()).any(|window| window == phrase)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push(min3(
                prev[j + 1] + 1,
                cur[j] + 1,
                prev[j] + usize::from(ca != *cb),
            ));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn min3(a: usize, b: usize, c: usize) -> usize {
    a.min(b).min(c)
}

/// Close enough to be the same word, for the common typos. Short words are
/// not guessed at: "cari" is not "car".
fn close(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.len() < 3 || b.len() < 3 {
        return false;
    }
    let max = if a.len() >= 5 || b.len() >= 5 { 2 } else { 1 };
    if a.len() == 3 || b.len() == 3 {
        return levenshtein(a, b) <= 2;
    }
    levenshtein(a, b) <= max
}

fn detect(text: &str) -> Option<Kind> {
    let cancel = has_any(text, CANCEL);
    let shutdown = has_phrase(text, "shut down") || has_any(text, SHUTDOWN);
    let alarm = has_any(text, ALARM);
    let find = has_any(text, FIND);

    if cancel && shutdown {
        return Some(Kind::CancelShutdown);
    }
    if cancel && alarm {
        return Some(Kind::CancelAlarm);
    }
    if cancel {
        return Some(Kind::Cancel);
    }
    if shutdown {
        return Some(Kind::Shutdown);
    }
    if alarm {
        return Some(Kind::Alarm);
    }
    if find {
        return Some(Kind::Find);
    }

    // A typo: "shudown 10 menit", "alram 7 pagi", "cri laporan".
    let words: Vec<&str> = text.split(' ').collect();
    if words.len() <= 6 {
        for w in &words {
            if close(w, "shutdown") {
                return Some(Kind::Shutdown);
            }
            if ["alarm", "remind", "pengingat"].iter().any(|k| close(w, k)) {
                return Some(Kind::Alarm);
            }
            if ["cari", "search", "find"].iter().any(|k| close(w, k)) {
                return Some(Kind::Find);
            }
            if close(w, "batal") || close(w, "cancel") {
                return Some(Kind::Cancel);
            }
        }
    }
    None
}

enum Kind {
    Alarm,
    Shutdown,
    Find,
    Cancel,
    CancelShutdown,
    CancelAlarm,
}

/// Indonesian words that say the same thing, and the ones to drop in front of
/// the actual request ("ingin dibangunkan" / "remind me to").
fn prep_indo(text: &str) -> String {
    let mut out = String::new();
    let mut iter = text.split(' ').peekable();
    while let Some(w) = iter.next() {
        match w {
            "jam" | "pukul" => {
                // "jam 7" is 7 in the morning; "jam 19:00" keeps its own hour.
                if let Some(next) = iter.peek() {
                    if next.contains(':') {
                        let hour = next
                            .split(':')
                            .next()
                            .and_then(|h| h.parse::<u32>().ok())
                            .unwrap_or(0);
                        out.push_str(next);
                        out.push_str(if hour < 12 { " am" } else { " pm" });
                    } else {
                        out.push_str(next);
                        out.push_str(" am");
                    }
                    iter.next();
                }
            }
            "pagi" => out.push_str("am"),
            "malam" | "sore" => out.push_str("pm"),
            "besok" => out.push_str("tomorrow"),
            _ => out.push_str(w),
        }
        out.push(' ');
    }
    out
}

fn strip_lead(text: &str) -> String {
    let mut words: Vec<&str> = text.split(' ').collect();
    while let Some(first) = words.first() {
        let lead = matches!(*first, "ingin" | "mau" | "saya" | "me" | "to")
            || ALARM.contains(first)
            || ["alarm", "remind", "pengingat"]
                .iter()
                .any(|k| close(first, k));
        if lead {
            words.remove(0);
        } else {
            break;
        }
    }
    words.join(" ")
}

fn parse_alarm(text: &str, now: i64) -> Result<Intent, String> {
    let prepared = prep_indo(text);
    let stripped = strip_lead(&prepared);
    let today = Day::from_number(now / 1440);
    match words::read(&stripped, today, now) {
        Ok((what, at)) => {
            let what = if what.eq_ignore_ascii_case("Reminder") || what.is_empty() {
                "Alarm".to_string()
            } else {
                what
            };
            Ok(Intent::Alarm { what, at })
        }
        Err(Why::NoTime) => Err("An alarm needs a time, like \"alarm 7 pagi\".".to_string()),
        Err(Why::Past) => Err("That time has already passed.".to_string()),
    }
}

fn unit_seconds(unit: &str) -> Option<u64> {
    let u = unit.to_lowercase();
    let u = if u == "s" {
        "second".to_string()
    } else if let Some(v) = u.strip_suffix('s') {
        v.to_string()
    } else {
        u
    };
    match u.as_str() {
        "second" | "sec" => Some(1),
        "m" | "min" | "minute" => Some(60),
        "h" | "hr" | "hour" => Some(3600),
        "d" | "day" => Some(86400),
        // Indonesian.
        "detik" => Some(1),
        "menit" => Some(60),
        "jam" => Some(3600),
        "hari" => Some(86400),
        _ => None,
    }
}

/// Split "10min" into ("10", "min"); a bare number has no unit.
fn split_number(tok: &str) -> Option<(u64, &str)> {
    let digits = tok.find(|c: char| !c.is_ascii_digit()).unwrap_or(tok.len());
    if digits == 0 {
        return None;
    }
    Some((tok[..digits].parse().ok()?, &tok[digits..]))
}

fn duration_seconds(text: &str) -> Option<u64> {
    let tokens: Vec<&str> = text.split(' ').collect();
    for i in 0..tokens.len() {
        let Some((n, unit)) = split_number(tokens[i]) else {
            continue;
        };
        if let Some(sec) = unit_seconds(unit).and_then(|s| n.checked_mul(s)) {
            return Some(sec);
        }
        // "10 minutes": the unit is the next word.
        if let Some(sec) = tokens
            .get(i + 1)
            .and_then(|u| unit_seconds(u))
            .and_then(|s| n.checked_mul(s))
        {
            return Some(sec);
        }
    }
    // "shutdown 10" means 10 minutes, not 10 seconds.
    let numbers: Vec<u64> = tokens
        .iter()
        .filter(|t| t.parse::<u64>().is_ok() && !t.contains(':'))
        .filter_map(|t| t.parse().ok())
        .collect();
    if numbers.len() == 1 {
        numbers[0].checked_mul(60)
    } else {
        None
    }
}

fn parse_shutdown(text: &str) -> Result<Intent, String> {
    if has_any(text, &["lampu", "lamp", "light"]) {
        return Err("That sounds like a lamp, not the PC.".to_string());
    }
    let now = has_any(text, &["now", "sekarang", "langsung", "immediately"]);
    let seconds = if now {
        10
    } else {
        duration_seconds(text).unwrap_or(60)
    };
    Ok(Intent::Shutdown {
        seconds: seconds.clamp(10, 24 * 60 * 60),
    })
}

fn fuzzy_find(w: &str) -> bool {
    ["cari", "search", "find"].iter().any(|k| close(w, k))
}

fn parse_find(text: &str) -> Result<Intent, String> {
    let keep: Vec<&str> = text
        .split(' ')
        .filter(|w| !FIND.contains(w) && !matches!(*w, "file" | "files") && !fuzzy_find(w))
        .collect();
    let query = keep.join(" ");
    if query.is_empty() {
        return Err("What should I look for? Like \"cari file laporan\".".to_string());
    }
    Ok(Intent::Find { query })
}

/// Whether the line is one of the tab's own commands; anything else may go
/// to Hermes Agent (`hermes.rs`). Only its first two words count: a
/// command starts with what to do ("alarm 7 pagi", "tolong matikan pc"),
/// while a question may hold such a word anywhere ("jelaskan cara kerja
/// alarm"), and must never end as a shutdown. Exact words only: the typo
/// guesses read "cara" as "cari", so a typo goes to Hermes instead.
pub fn understood(text: &str) -> bool {
    let t = normalize(text);
    if matches!(t.as_str(), "help" | "bantuan" | "perintah" | "commands" | "command") {
        return true;
    }
    let head = t.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let find = has_any(&head, FIND) && names_a_file(&t);
    find || has_phrase(&head, "shut down") || [CANCEL, SHUTDOWN, ALARM].iter().any(|words| has_any(&head, words))
}

/// Words that make a "cari ..." line a request or a question, not a name to
/// look for: "cari caranya agar ..." is for Hermes.
const ASKING: &[&str] = &[
    "cara", "caranya", "bagaimana", "gimana", "agar", "supaya", "biar", "kenapa", "mengapa", "apa", "apakah", "tolong", "anda",
    "kamu", "bisa", "untuk", "yang", "yg", "dan", "how", "why", "what", "which", "way", "to", "the", "can", "you", "for",
];
/// A file's name is a few words at most.
const MOST_NAME_WORDS: usize = 4;

/// Whether what follows "cari" reads as a file's name ("cari file laporan
/// keuangan"), not a sentence.
fn names_a_file(t: &str) -> bool {
    let rest: Vec<&str> = t.split(' ').filter(|w| !FIND.contains(w) && !matches!(*w, "file" | "files" | "berkas")).collect();
    rest.len() <= MOST_NAME_WORDS && !rest.iter().any(|w| ASKING.contains(w))
}

/// "/baru" and the like: the next question starts a new talk with Hermes.
pub fn new_talk(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    matches!(t.as_str(), "/baru" | "/new" | "/reset" | "baru" | "obrolan baru" | "chat baru" | "percakapan baru" | "new chat")
}

/// A line meant for Hermes whatever it says: "? ...", "tanya ...", "hermes ...".
pub fn for_hermes(text: &str) -> Option<&str> {
    let t = text.trim_start();
    if let Some(rest) = t.strip_prefix('?') {
        return Some(rest.trim());
    }
    for word in ["tanya ", "hermes ", "ask "] {
        if t.len() > word.len() && t[..word.len()].eq_ignore_ascii_case(word) {
            return Some(t[word.len()..].trim());
        }
    }
    None
}

/// Parse a line. `now` is local minutes since 1970, as the calendar uses it.
pub fn parse(text: &str, now: i64) -> Result<Intent, String> {
    let t = normalize(text);
    if t.is_empty() {
        return Err("Type a command first.".to_string());
    }
    if matches!(
        t.as_str(),
        "help" | "bantuan" | "perintah" | "commands" | "command"
    ) {
        return Ok(Intent::Help);
    }
    let intent = detect(&t)
        .ok_or_else(|| "Didn't catch that. Try: alarm 7 pagi, cari file laporan, shutdown 10 minutes, or batal.".to_string())?;
    let intent = match intent {
        Kind::Alarm => parse_alarm(&t, now)?,
        Kind::Shutdown => parse_shutdown(&t)?,
        Kind::Find => parse_find(&t)?,
        Kind::Cancel => Intent::Cancel,
        Kind::CancelShutdown => Intent::CancelShutdown,
        Kind::CancelAlarm => Intent::CancelAlarm,
    };
    Ok(intent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> i64 {
        let day = Day {
            year: 2026,
            month: 12,
            day: 23,
        }
        .number();
        day * 1440 + i64::from(hour) * 60 + i64::from(minute)
    }
    pub(crate) fn now() -> i64 {
        at(13, 0)
    }

    #[test]
    fn a_new_talk_is_asked_for_in_so_many_words() {
        assert!(new_talk("/baru"));
        assert!(new_talk(" Obrolan baru "));
        assert!(new_talk("/new"));
        assert!(!new_talk("baru saja selesai"));
        assert!(!new_talk("berita baru hari ini"));
    }

    #[test]
    fn other_lines_are_left_for_hermes() {
        assert!(understood("alarm 7 pagi"));
        assert!(understood("bantuan"));
        assert!(understood("cari file laporan"));
        assert!(understood("cari laporan keuangan 2026"));
        assert!(!understood("cari caranya agar anda bisa membuka apapun yg dibutuhkan oleh saya"));
        assert!(!understood("search how to open anything"));
        assert!(!understood("cara membuat rendang"));
        assert!(!understood("jelaskan cara kerja alarm dalam 3 kalimat"));
        assert!(!understood("buat ringkasan shutdown windows"));
        assert_eq!(for_hermes("? cari tahu soal Jepang"), Some("cari tahu soal Jepang"));
        assert_eq!(for_hermes("Tanya apa kabar"), Some("apa kabar"));
        assert_eq!(for_hermes("cari file laporan"), None);
    }

    #[test]
    fn an_alarm_in_the_morning_becomes_tomorrow() {
        match parse("alarm 7 pagi", now()).unwrap() {
            Intent::Alarm { what, at } => {
                assert_eq!(what, "Alarm");
                let tomorrow = Day {
                    year: 2026,
                    month: 12,
                    day: 24,
                }
                .number();
                assert_eq!(at, tomorrow * 1440 + 7 * 60);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_alarm_in_the_hours_is_today() {
        match parse("alarm at 15:30", now()).unwrap() {
            Intent::Alarm { what, at } => {
                assert_eq!(what, "Alarm");
                assert_eq!(at, at_time(15, 30));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn indonesian_lead_in_words_are_dropped() {
        match parse("ingin dibangunkan jam 7", now()).unwrap() {
            Intent::Alarm { what, at } => {
                assert_eq!(what, "Alarm");
                assert_eq!(at, at_time(7, 0) + 24 * 60);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_named_alarm_keeps_the_whats_it() {
        match parse("alarm buka pintu 6 pagi", now()).unwrap() {
            Intent::Alarm { what, .. } => assert_eq!(what, "Buka pintu"),
            other => panic!("{other:?}"),
        }
    }

    fn at_time(hour: u32, minute: u32) -> i64 {
        let day = Day {
            year: 2026,
            month: 12,
            day: 23,
        }
        .number();
        day * 1440 + i64::from(hour) * 60 + i64::from(minute)
    }

    #[test]
    fn shutdown_reads_minutes_hours_and_a_bare_number() {
        assert!(matches!(
            parse("shutdown 10 menit", now()),
            Ok(Intent::Shutdown { seconds: 600 })
        ));
        assert!(matches!(
            parse("shut down in 1 hour", now()),
            Ok(Intent::Shutdown { seconds: 3600 })
        ));
        assert!(matches!(
            parse("shutdown 5 min", now()),
            Ok(Intent::Shutdown { seconds: 300 })
        ));
        assert!(matches!(
            parse("shutdown 10", now()),
            Ok(Intent::Shutdown { seconds: 600 })
        ));
    }

    #[test]
    fn shutdown_now_is_short_and_cancelable() {
        match parse("shutdown sekarang", now()).unwrap() {
            Intent::Shutdown { seconds } => assert_eq!(seconds, 10),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_typo_still_runs() {
        assert!(matches!(
            parse("shudown 5 min", now()),
            Ok(Intent::Shutdown { seconds: 300 })
        ));
        assert!(matches!(
            parse("alram 7 pagi", now()),
            Ok(Intent::Alarm { .. })
        ));
        assert!(matches!(
            parse("cri laporan", now()),
            Ok(Intent::Find { query }) if query == "laporan"
        ));
    }

    #[test]
    fn a_file_search_keeps_the_query() {
        match parse("cari file laporan keuangan", now()).unwrap() {
            Intent::Find { query } => assert_eq!(query, "laporan keuangan"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn cancel_knows_what_it_is_cancelling() {
        assert_eq!(
            parse("batal shutdown", now()).unwrap(),
            Intent::CancelShutdown
        );
        assert_eq!(parse("batal alarm", now()).unwrap(), Intent::CancelAlarm);
        assert_eq!(parse("batal", now()).unwrap(), Intent::Cancel);
    }

    #[test]
    fn a_lamp_is_not_the_pc() {
        assert!(parse("matikan lampu", now()).is_err());
    }

    #[test]
    fn nonsense_is_refused_with_a_hint() {
        assert!(parse("lalkah", now()).is_err());
        assert_eq!(parse("   ", now()).unwrap_err(), "Type a command first.");
    }

    #[test]
    fn help_is_recognised() {
        assert_eq!(parse("bantuan", now()).unwrap(), Intent::Help);
    }
}
