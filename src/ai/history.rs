//! What Hermes has done, from its gateway's API (owner's fork), as topics.
//! The Island talks to Hermes in one long session, so a session is no
//! topic: each question with the work after it is a turn, short ones
//! (opening a file, a timer, a quick question) are left out, and turns that
//! go on with the same thing, in any session, make one topic. A topic opens
//! on its steps: what was asked, each tool Hermes ran, and what it said.
//! Read on demand, off the UI thread; nothing is kept on disk here.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::Value;

use super::hermes::{Api, Failure};
use crate::events::{AppEvent, EventSender};

/// Sessions read, newest first.
const MOST_SESSIONS: usize = 40;
/// Messages the gateway gives at most in one page.
const PAGE: usize = 500;
/// How much of a tool's arguments or of an answer shows.
const DETAIL_CHARS: usize = 140;
const WAIT: Duration = Duration::from_secs(20);
/// What the Island adds after the typed words (`picks.rs`): not shown.
const CONTEXT_MARK: &str = "[Konteks dari Dynamic Island";
/// Sessions Hermes imported from elsewhere are not its work.
const IMPORTED: &str = "Imported from";
/// The line in the Island's context that names the topic a question goes
/// on with (`picks.rs` writes the context; the panel adds this line).
pub const TOPIC_LINE: &str = "Topik History: ";
/// A topic of the same session this recent takes a question that shares
/// one word with it.
const RECENT_SECS: f64 = 3.0 * 3600.0;
/// A question this soon after the last one, in the same session, goes on
/// with the same work whatever its words.
const GOING_ON_SECS: f64 = 5.0 * 60.0;
/// Longer than this, a question asked that soon may start something new.
const GOING_ON_WORDS: usize = 12;
/// A question this short, that soon after, goes on with the last one
/// ("sampai mana?", "lanjutkan").
const FOLLOW_WORDS: usize = 6;
/// Longer than this, a question is a paste: it names no topic.
const LONGEST_QUESTION: usize = 40;
/// Words that make a short question a command, not a topic.
const COMMANDS: &[&str] = &[
    "buka", "bukakan", "bukain", "open", "jalankan", "run", "launch", "timer", "alarm", "ingatkan", "remind", "putar",
    "play", "pause", "stop", "cari", "carikan", "search", "find", "shutdown", "matikan", "restart", "volume", "set",
    "setel", "tutup", "close", "salin",
];
/// Words too common to tell topics apart.
const STOPWORDS: &[&str] = &[
    "yang", "dengan", "untuk", "saya", "anda", "kamu", "sudah", "belum", "bisa", "tidak", "dari", "akan", "juga",
    "atau", "kalau", "jadi", "lagi", "coba", "tolong", "buat", "buatkan", "sebaiknya", "harus", "semua", "semuanya",
    "saja", "agar", "supaya", "pada", "dalam", "oleh", "karena", "tapi", "tetapi", "masih", "sini", "situ", "sana",
    "bagaimana", "gimana", "kenapa", "mengapa", "apakah", "berapa", "mana", "sampai", "sampe", "lanjut", "lanjutkan",
    "dulu", "ingin", "mau", "perlu", "seperti", "sesuai", "berdasarkan", "terus", "langsung", "sekarang", "nanti",
    "please", "what", "with", "that", "this", "from", "have", "your", "they", "them", "then", "there", "into",
    "lalu", "saat", "sebagai", "adalah", "jika", "setelah", "tanpa", "selesai", "bukan", "jangan", "lain", "setiap",
    "tiap", "satu", "suatu", "tempat", "contoh", "memberi", "baru", "dikerjakan", "mengerjakan", "kerjakan", "pilih",
    "jumlah", "total", "emang", "memang", "hanya", "cuma", "maksud", "sedang", "when", "once", "about", "just",
    "gunakan", "menggunakan", "digunakan", "pakai", "memakai", "dipakai", "ingat", "tahu", "lihat", "kasih",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Asked,
    Tool,
    Said,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// Seconds since 1970.
    pub at: f64,
    pub kind: Kind,
    /// The question, the tool's name, or the answer's first line.
    pub title: String,
    /// The tool's main argument, or more of the answer.
    pub detail: String,
    /// The whole question or answer, to go on with the talk.
    pub full: String,
}

/// A topic to go on with: where it was talked over, and how it ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    /// The topic's own key (`<session>#<first message>`), never `now:`.
    pub key: String,
    pub title: String,
    /// The session of its last turn.
    pub session: String,
    pub last_asked: String,
    pub last_said: String,
}

/// One topic in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Topic {
    /// What opens it: `<session>#<first message>`, or `now:<session>` for
    /// the one the Island is on.
    pub key: String,
    pub title: String,
    /// Where it was started: "api_server" (the Island), "cli", "oneshot"…
    pub source: String,
    /// Seconds since 1970, of its last step.
    pub last: f64,
    pub questions: u32,
    pub tools: u32,
    /// It holds the Island's latest turn.
    pub here: bool,
}

#[derive(Clone, Debug)]
pub enum History {
    Topics(Vec<Topic>),
    Steps { id: String, moments: Vec<Moment>, thread: Option<Thread> },
    Failed(String),
}

/// One question and the work after it, until the next question.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub session: String,
    pub source: String,
    /// The id of the question's message.
    pub start: String,
    pub asked: String,
    pub first: f64,
    pub last: f64,
    pub tools: u32,
    /// How long the answers were, in characters.
    pub said: usize,
    pub moments: Vec<Moment>,
    /// The topic it was asked to go on with, from the Island's context.
    pub topic: Option<String>,
}

/// Reads the topics; the answer comes as `AppEvent::HermesHistory`.
/// `busy`: Hermes is answering the Island now, so its last turn counts
/// however short it is yet.
pub fn load_topics(busy: bool, tx: EventSender) {
    std::thread::spawn(move || {
        let h = match turns() {
            Ok(t) => History::Topics(topics(&t, busy, super::hermes::current_session().as_deref())),
            Err(e) => History::Failed(e),
        };
        tx.send(AppEvent::HermesHistory(h));
    });
}

/// Reads the steps of topic `key`; the answer comes as `AppEvent::HermesHistory`.
pub fn load_steps(key: String, busy: bool, tx: EventSender) {
    std::thread::spawn(move || {
        let h = match turns() {
            Ok(t) => {
                let (moments, thread) = steps_of(&t, &key, busy);
                History::Steps { moments, thread, id: key }
            }
            Err(e) => History::Failed(e),
        };
        tx.send(AppEvent::HermesHistory(h));
    });
}

fn get(path: &str) -> Result<Value, String> {
    let api = Api::from_env().ok_or_else(|| "Hermes' API isn't set up on this PC.".to_string())?;
    let (status, body) = match api.request("GET", path, "", WAIT) {
        Err(Failure::Unreachable) if super::hermes::start_gateway() => api.request("GET", path, "", WAIT),
        other => other,
    }
    .map_err(|e| match e {
        Failure::Unreachable => "Hermes isn't running.".to_string(),
        Failure::Gone => "That session is gone.".to_string(),
        Failure::Said(s) => s,
    })?;
    if status != 200 {
        return Err(format!("Hermes said {status}."));
    }
    serde_json::from_str(&body).map_err(|_| "Hermes' answer couldn't be read.".to_string())
}

/// Every turn of Hermes' own sessions, oldest first.
fn turns() -> Result<Vec<Turn>, String> {
    let list = get(&format!("/api/sessions?limit={MOST_SESSIONS}"))?;
    let mut out = Vec::new();
    for s in list.get("data").and_then(Value::as_array).into_iter().flatten() {
        let (Some(id), count) = (s.get("id").and_then(Value::as_str), s.get("message_count").and_then(Value::as_u64).unwrap_or(0)) else { continue };
        if count == 0 || text(s, "title").starts_with(IMPORTED) {
            continue;
        }
        let mut messages = Vec::new();
        let mut offset = 0;
        while offset < count as usize {
            let page = get(&format!("/api/sessions/{id}/messages?limit={PAGE}&offset={offset}&order=oldest"))?;
            let rows = page.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
            if rows.is_empty() {
                break;
            }
            offset += rows.len();
            messages.extend(rows);
        }
        out.extend(parse_turns(id, &text(s, "source"), &messages));
    }
    out.sort_by(|a, b| a.first.total_cmp(&b.first));
    Ok(out)
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// The words typed, without the context the Island adds after them.
fn typed(content: &str) -> String {
    let words = content.split(CONTEXT_MARK).next().unwrap_or(content);
    one_line(words.trim())
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(s: &str, most: usize) -> String {
    if s.chars().count() <= most {
        return s.to_string();
    }
    let mut out: String = s.chars().take(most).collect();
    out.push('\u{2026}');
    out
}

/// A tool call's main argument: the command, path, query or address, else
/// its first text.
fn tool_detail(arguments: &str) -> String {
    let Ok(args) = serde_json::from_str::<Value>(arguments) else { return cut(&one_line(arguments), DETAIL_CHARS) };
    for key in ["command", "path", "file_path", "query", "url", "pattern", "name", "text"] {
        if let Some(s) = args.get(key).and_then(Value::as_str) {
            return cut(&one_line(s), DETAIL_CHARS);
        }
    }
    let first = args.as_object().and_then(|o| o.values().find_map(Value::as_str)).unwrap_or("");
    cut(&one_line(first), DETAIL_CHARS)
}

/// What a user message is: a question, words sent while Hermes was at
/// work (they go on with the turn), or a note of Hermes' own.
#[derive(Debug, PartialEq)]
enum Said {
    Question(String),
    Meanwhile(String),
    Note,
}

fn read_user(content: &str) -> Said {
    const MEANWHILE: &str = "[OUT-OF-BAND USER MESSAGE";
    let words = typed(content);
    if let Some(rest) = content.strip_prefix(MEANWHILE) {
        let body = rest.split_once(']').map_or("", |(_, b)| b);
        let body = body.split("[/OUT-OF-BAND").next().unwrap_or("");
        return Said::Meanwhile(typed(body));
    }
    if content.starts_with("[IMPORTANT:") || content.starts_with("[SYSTEM") {
        return Said::Note;
    }
    // "[Request interrupted by user]" before the words typed next.
    match content.strip_prefix("[Request interrupted by user]") {
        Some(rest) if rest.trim().is_empty() => Said::Note,
        Some(rest) => Said::Question(typed(rest)),
        None => Said::Question(words),
    }
}

/// A session's messages, oldest first, as turns.
pub fn parse_turns(session: &str, source: &str, messages: &[Value]) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for m in messages {
        let at = m.get("timestamp").and_then(Value::as_f64).unwrap_or(0.0);
        let content = text(m, "content");
        match text(m, "role").as_str() {
            "user" => {
                let asked = match read_user(&content) {
                    Said::Question(q) => q,
                    Said::Meanwhile(q) => {
                        if let Some(turn) = out.last_mut().filter(|_| !q.is_empty()) {
                            turn.last = turn.last.max(at);
                            turn.moments.push(Moment { at, kind: Kind::Asked, title: cut(&q, DETAIL_CHARS), detail: String::new(), full: q.clone() });
                        }
                        continue;
                    }
                    Said::Note => continue,
                };
                if asked.is_empty() {
                    continue;
                }
                let start = m.get("id").map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default();
                let moment = Moment { at, kind: Kind::Asked, title: cut(&asked, DETAIL_CHARS), detail: String::new(), full: asked.clone() };
                let topic = content
                    .split(CONTEXT_MARK)
                    .nth(1)
                    .and_then(|ctx| ctx.lines().find_map(|l| l.trim().strip_prefix(TOPIC_LINE)).map(|k| k.trim().to_string()));
                out.push(Turn { session: session.into(), source: source.into(), start, asked, first: at, last: at, tools: 0, said: 0, moments: vec![moment], topic });
            }
            "assistant" => {
                let Some(turn) = out.last_mut() else { continue };
                turn.last = turn.last.max(at);
                for call in m.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                    let f = call.get("function").unwrap_or(&Value::Null);
                    let name = text(f, "name");
                    if name.is_empty() {
                        continue;
                    }
                    let label = super::hermes::tool_label(&name);
                    let title = if label == "Working" { name } else { format!("{label} ({name})") };
                    turn.tools += 1;
                    turn.moments.push(Moment { at, kind: Kind::Tool, title, detail: tool_detail(&text(f, "arguments")), full: String::new() });
                }
                let said = super::hermes::plain(content.trim());
                turn.said += said.chars().count();
                let mut lines = said.lines().map(str::trim).filter(|l| !l.is_empty());
                if let Some(first) = lines.next() {
                    let rest = one_line(&lines.collect::<Vec<_>>().join(" "));
                    turn.moments.push(Moment { at, kind: Kind::Said, title: cut(first, DETAIL_CHARS), detail: cut(&rest, DETAIL_CHARS), full: said.trim().to_string() });
                }
            }
            "tool" => {
                if let Some(turn) = out.last_mut() {
                    turn.last = turn.last.max(at);
                }
            }
            _ => {}
        }
    }
    out
}

/// The words of `s` that tell one topic from another.
fn words(s: &str) -> HashSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4 && !w.chars().all(|c| c.is_ascii_digit()))
        .map(|w| if w.chars().count() > 6 { w.strip_suffix("nya").unwrap_or(w).to_string() } else { w.to_string() })
        .filter(|w| !STOPWORDS.contains(&w.as_str()) && !COMMANDS.contains(&w.as_str()))
        .collect()
}

/// A command or a quick exchange, gone from the history: opening a file,
/// a timer, a question answered without work.
pub fn is_brief(t: &Turn) -> bool {
    let lower = t.asked.to_lowercase();
    let typed: Vec<&str> = lower.split_whitespace().collect();
    let command = typed.iter().take(3).any(|w| COMMANDS.contains(&w.trim_matches(|c: char| !c.is_alphanumeric())));
    (command && t.tools <= 3 && typed.len() <= 12) || (t.tools <= 1 && t.said < 400 && typed.len() <= 15) || (t.tools == 0 && typed.len() <= 20)
}

/// The turns kept, put into topics: each a list of indexes into `turns`,
/// newest topic first. `open` is a turn that counts however brief it is.
pub fn group(turns: &[Turn], open: Option<usize>) -> Vec<Vec<usize>> {
    struct Building {
        members: Vec<usize>,
        /// The words of the first question.
        first: HashSet<String>,
        /// The words of the last question.
        last: HashSet<String>,
    }
    impl Building {
        fn shares(&self, w: &HashSet<String>) -> usize {
            w.iter().filter(|x| self.first.contains(*x) || self.last.contains(*x)).count()
        }
    }
    let mut topics: Vec<Building> = Vec::new();
    // The topic each session's last kept turn went to.
    let mut last_in: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (i, t) in turns.iter().enumerate() {
        // A question that goes on with a topic stays, however short.
        if Some(i) != open && t.topic.is_none() && is_brief(t) {
            continue;
        }
        let w = words(&t.asked);
        let before = last_in.get(t.session.as_str()).copied();
        // "sampai mana?", "lanjutkan": goes on with the session's last topic,
        // however long after; alone it is no topic.
        let follow_up = t.asked.split_whitespace().count() <= FOLLOW_WORDS && w.len() <= 1;
        // Asked to go on with a topic from the History: it goes there.
        let named = t.topic.as_deref().and_then(|key| topics.iter().position(|b| key_of(&turns[b.members[0]]) == key));
        let same = if let Some(k) = named {
            Some(k)
        } else if follow_up {
            match before {
                Some(k) => Some(k),
                None if Some(i) == open => None,
                None => continue,
            }
        } else {
            // A topic of the last hours that shares a word, this session's
            // first…
            let recent = |same_session: bool| {
                topics
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| b.members.iter().any(|&m| (!same_session || turns[m].session == t.session) && t.first - turns[m].last <= RECENT_SECS))
                    .map(|(k, b)| (k, b.shares(&w)))
                    .filter(|&(_, n)| n >= 1)
                    .max_by_key(|&(k, n)| (n, k))
                    .map(|(k, _)| k)
            };
            // …else the work just before, when it is only minutes ago and
            // this is no long new request…
            let going_on = || {
                before.filter(|&k| {
                    let prev = &turns[*topics[k].members.last().unwrap()];
                    t.first - prev.last <= GOING_ON_SECS && t.asked.split_whitespace().count() <= GOING_ON_WORDS
                })
            };
            // …else any topic it shares two words or more with.
            let alike = || topics.iter().enumerate().map(|(k, b)| (k, b.shares(&w))).filter(|&(_, n)| n >= 2).max_by_key(|&(k, n)| (n, k)).map(|(k, _)| k);
            recent(true).or_else(|| recent(false)).or_else(going_on).or_else(alike)
        };
        let k = match same {
            Some(k) => {
                let b = &mut topics[k];
                b.members.push(i);
                // A pasted list says nothing of what follows.
                if t.asked.split_whitespace().count() <= LONGEST_QUESTION {
                    b.last = w;
                }
                k
            }
            None => {
                topics.push(Building { members: vec![i], first: w.clone(), last: w });
                topics.len() - 1
            }
        };
        last_in.insert(t.session.as_str(), k);
    }
    let mut out: Vec<Vec<usize>> = topics.into_iter().map(|b| b.members).collect();
    out.sort_by(|a, b| turns[*b.last().unwrap()].last.total_cmp(&turns[*a.last().unwrap()].last));
    out
}

/// The question that names a topic: the one that started it, unless that
/// was a word or two or a paste; then the one with most words that tell
/// topics apart.
fn lead_of(turns: &[Turn], members: &[usize]) -> usize {
    let n = turns[members[0]].asked.split_whitespace().count();
    if (4..=LONGEST_QUESTION).contains(&n) {
        return members[0];
    }
    let mut best = members[0];
    let mut most = 0;
    for &i in members {
        if turns[i].asked.split_whitespace().count() > LONGEST_QUESTION {
            continue;
        }
        let n = words(&turns[i].asked).len();
        if n > most {
            (best, most) = (i, n);
        }
    }
    best
}

/// The last turn of `session`.
fn last_of(turns: &[Turn], session: Option<&str>) -> Option<usize> {
    let session = session?;
    turns.iter().rposition(|t| t.session == session)
}

fn key_of(t: &Turn) -> String {
    format!("{}#{}", t.session, t.start)
}

pub fn topics(turns: &[Turn], busy: bool, current: Option<&str>) -> Vec<Topic> {
    let latest = last_of(turns, current);
    let open = latest.filter(|_| busy);
    group(turns, open)
        .into_iter()
        .map(|members| {
            let first = &turns[members[0]];
            let lead = &turns[lead_of(turns, &members)];
            let here = latest.is_some_and(|l| members.contains(&l));
            let key = match current {
                Some(s) if here => format!("now:{s}"),
                _ => key_of(first),
            };
            Topic {
                key,
                title: cut(&lead.asked, 120),
                source: first.source.clone(),
                last: members.iter().map(|&i| turns[i].last).fold(0.0, f64::max),
                questions: members.len() as u32,
                tools: members.iter().map(|&i| turns[i].tools).sum(),
                here,
            }
        })
        .collect()
}

/// The steps of the topic `key` names, oldest first, and how to go on
/// with it.
pub fn steps_of(turns: &[Turn], key: &str, busy: bool) -> (Vec<Moment>, Option<Thread>) {
    let now = key.strip_prefix("now:");
    let latest = last_of(turns, now);
    let open = latest.filter(|_| busy);
    let groups = group(turns, open);
    let members: Vec<usize> = match (now, latest) {
        // The Island's latest turn, with its topic if it has one.
        (Some(_), Some(l)) => groups.into_iter().find(|g| g.contains(&l)).unwrap_or_else(|| vec![l]),
        (Some(_), None) => Vec::new(),
        _ => groups.into_iter().find(|g| key_of(&turns[g[0]]) == key).unwrap_or_default(),
    };
    let moments: Vec<Moment> = members.iter().flat_map(|&i| turns[i].moments.iter().cloned()).collect();
    let thread = members.last().map(|&l| {
        let last_said = moments.iter().rev().find(|m| m.kind == Kind::Said).map(|m| m.full.clone()).unwrap_or_default();
        Thread {
            key: key_of(&turns[members[0]]),
            title: cut(&turns[lead_of(turns, &members)].asked, 120),
            session: turns[l].session.clone(),
            last_asked: turns[l].asked.clone(),
            last_said,
        }
    });
    (moments, thread)
}

/// "now", "12 min ago", "3 h ago", "yesterday", "5 days ago".
pub fn ago(at: f64, now: f64) -> String {
    let s = (now - at).max(0.0);
    match s {
        s if s < 60.0 => "now".into(),
        s if s < 3600.0 => format!("{} min ago", (s / 60.0) as u32),
        s if s < 86_400.0 => format!("{} h ago", (s / 3600.0) as u32),
        s if s < 2.0 * 86_400.0 => "yesterday".into(),
        s => format!("{} days ago", (s / 86_400.0) as u32),
    }
}

/// Where a topic was started, in words.
pub fn source_name(source: &str) -> &str {
    match source {
        "api_server" => "Island",
        "oneshot" => "Quick question",
        "cli" => "Terminal",
        "local" => "Hermes app",
        "" => "Hermes",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn(session: &str, at: f64, asked: &str, tools: u32, said: usize) -> Turn {
        Turn { session: session.into(), source: "api_server".into(), start: format!("{at}"), asked: asked.into(), first: at, last: at + 30.0, tools, said, moments: Vec::new(), topic: None }
    }

    #[test]
    fn a_session_reads_as_turns_with_tools_and_without_the_islands_context() {
        let m = vec![
            json!({"id": 1, "role": "session_meta", "content": "x", "timestamp": 0.5}),
            json!({"id": 2, "role": "user", "content": "per ssw bukan per kelompok\n\n[Konteks dari Dynamic Island, jangan diulang]\nIni diketik", "timestamp": 1.0}),
            json!({"id": 3, "role": "assistant", "content": "", "timestamp": 2.0, "tool_calls": [
                {"function": {"name": "terminal", "arguments": "{\"command\": \"ls  docs/ssw\", \"timeout\": 60}"}}
            ]}),
            json!({"id": 4, "role": "tool", "content": "{\"output\": \"ok\"}", "timestamp": 2.5}),
            json!({"id": 5, "role": "assistant", "content": "**Sudah** per SSW.\nAda 38 folder.", "timestamp": 3.0}),
            json!({"id": 6, "role": "user", "content": "cek", "timestamp": 9.0}),
        ];
        let t = parse_turns("island_1", "api_server", &m);
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].asked.as_str(), t[0].start.as_str(), t[0].tools, t[0].last), ("per ssw bukan per kelompok", "2", 1, 3.0));
        let kinds: Vec<Kind> = t[0].moments.iter().map(|x| x.kind).collect();
        assert_eq!(kinds, [Kind::Asked, Kind::Tool, Kind::Said]);
        assert_eq!((t[0].moments[1].title.as_str(), t[0].moments[1].detail.as_str()), ("Running a command (terminal)", "ls docs/ssw"));
        assert_eq!((t[0].moments[2].title.as_str(), t[0].moments[2].detail.as_str()), ("Sudah per SSW.", "Ada 38 folder."));
    }

    #[test]
    fn commands_and_quick_exchanges_leave_the_history() {
        assert!(is_brief(&turn("s", 0.0, "coba buka file markdownnya", 2, 900)));
        assert!(is_brief(&turn("s", 0.0, "coba set timer 3244 detik", 1, 60)));
        assert!(is_brief(&turn("s", 0.0, "reply with exactly: OK", 0, 2)));
        assert!(is_brief(&turn("s", 0.0, "warna pelangi ada apa saja?", 0, 120)));
        assert!(!is_brief(&turn("s", 0.0, "scrapping soal di web zutto nihon tolong dilanjutkan", 14, 600)));
        assert!(!is_brief(&turn("s", 0.0, "kalau di indonesia orang orang menyebutnya apa?", 4, 1500)));
    }

    #[test]
    fn follow_ups_and_the_same_words_make_one_topic() {
        let t = vec![
            turn("island", 0.0, "scrapping soal ssw di web zutto nihon", 20, 900),
            turn("island", 300.0, "sampai mana progresnya?", 3, 500),
            turn("island", 600.0, "buka folder di file explorer", 1, 50),
            turn("island", 900.0, "debloat windows startup services", 9, 700),
            turn("quick", 5000.0, "cross check soal ssw zutto apakah sudah benar", 8, 800),
        ];
        let g = group(&t, None);
        // Newest first: the soal topic (also from another session), then debloat.
        assert_eq!(g, vec![vec![0, 1, 4], vec![3]]);
    }

    #[test]
    fn the_islands_latest_turn_shows_while_hermes_is_at_it() {
        let t = vec![
            turn("island", 0.0, "debloat windows startup services", 9, 700),
            turn("island", 50_000.0, "install blender lewat terminal", 6, 500),
            turn("island", 99_999.0, "cek", 0, 0),
        ];
        // "cek" goes on with the last topic, which is now the Island's.
        let list = topics(&t, true, Some("island"));
        assert_eq!(list.len(), 2);
        assert!(list[0].here && list[0].key == "now:island" && !list[1].here);
        assert_eq!(list[1].key, "island#0");
        let (moments, thread) = steps_of(&t, "now:island", true);
        assert!(moments.is_empty(), "the test turns have no moments");
        assert_eq!(thread.map(|t| t.key).as_deref(), Some("island#50000"));
    }

    #[test]
    fn a_question_that_goes_on_with_a_topic_joins_it_however_short() {
        let m = vec![json!({"id": 9, "role": "user", "content": "ok lanjut\n\n[Konteks dari Dynamic Island, jangan diulang]\nTopik History: island#0\n", "timestamp": 99_999.0})];
        let mut t = vec![turn("island", 0.0, "debloat windows startup services", 9, 700), turn("island", 50_000.0, "install blender lewat terminal", 6, 500)];
        let asked = parse_turns("island", "api_server", &m);
        assert_eq!((asked[0].asked.as_str(), asked[0].topic.as_deref()), ("ok lanjut", Some("island#0")));
        t.extend(asked);
        assert_eq!(group(&t, None), vec![vec![0, 2], vec![1]]);
    }

    #[test]
    fn ago_and_sources_read_as_words() {
        assert_eq!(ago(0.0, 30.0), "now");
        assert_eq!(ago(0.0, 7200.0), "2 h ago");
        assert_eq!(source_name("api_server"), "Island");
    }

    #[test]
    fn a_long_tool_argument_is_cut() {
        let long = format!("{{\"command\": \"{}\"}}", "x".repeat(400));
        assert!(tool_detail(&long).chars().count() <= DETAIL_CHARS + 1);
        assert_eq!(tool_detail("not json"), "not json");
    }
}
