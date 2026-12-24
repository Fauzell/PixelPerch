//! What Hermes has done, from its gateway's API (owner's fork): its
//! sessions, and in one of them the steps it took, in order: what it was
//! asked, each tool it ran, and what it said. Read on demand, off the UI
//! thread; nothing is kept on disk here.

use std::time::Duration;

use serde_json::Value;

use super::hermes::{Api, Failure};
use crate::events::{AppEvent, EventSender};

/// Sessions listed, newest first.
const MOST_SESSIONS: usize = 30;
/// Of those, how many without a title get one from their first question
/// (one request each).
const MOST_NAMED: usize = 12;
/// The latest messages read from one session.
const MOST_MESSAGES: usize = 160;
/// How much of a tool's arguments or of an answer shows.
const DETAIL_CHARS: usize = 140;
const WAIT: Duration = Duration::from_secs(20);
/// What the Island adds after the typed words (`picks.rs`): not shown.
const CONTEXT_MARK: &str = "[Konteks dari Dynamic Island";

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: String,
    /// Where it was started: "api_server" (the Island), "cli", "oneshot"…
    pub source: String,
    /// Seconds since 1970.
    pub started: f64,
    pub ended: Option<f64>,
    pub messages: u32,
    pub tools: u32,
}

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
}

#[derive(Clone, Debug)]
pub enum History {
    Sessions(Vec<Session>),
    Steps { id: String, moments: Vec<Moment> },
    Failed(String),
}

/// Reads the sessions; the answer comes as `AppEvent::HermesHistory`.
pub fn load_sessions(tx: EventSender) {
    std::thread::spawn(move || {
        let h = sessions().map_or_else(History::Failed, History::Sessions);
        tx.send(AppEvent::HermesHistory(h));
    });
}

/// Reads the steps of session `id`; the answer comes as `AppEvent::HermesHistory`.
pub fn load_steps(id: String, tx: EventSender) {
    std::thread::spawn(move || {
        let h = match steps(&id) {
            Ok(moments) => History::Steps { id, moments },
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

fn sessions() -> Result<Vec<Session>, String> {
    let j = get(&format!("/api/sessions?limit={MOST_SESSIONS}"))?;
    let mut list = parse_sessions(&j);
    for s in list.iter_mut().filter(|s| s.title.is_empty()).take(MOST_NAMED) {
        if let Ok(first) = get(&format!("/api/sessions/{}/messages?limit=4&order=oldest", s.id)) {
            s.title = first_question(&first).unwrap_or_default();
        }
    }
    Ok(list)
}

fn steps(id: &str) -> Result<Vec<Moment>, String> {
    let j = get(&format!("/api/sessions/{id}/messages?limit={MOST_MESSAGES}&order=latest"))?;
    Ok(parse_moments(&j))
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn parse_sessions(j: &Value) -> Vec<Session> {
    let Some(rows) = j.get("data").and_then(Value::as_array) else { return Vec::new() };
    rows.iter()
        .filter_map(|r| {
            Some(Session {
                id: r.get("id")?.as_str()?.to_string(),
                title: text(r, "title").trim().to_string(),
                source: text(r, "source"),
                started: r.get("started_at").and_then(Value::as_f64).unwrap_or(0.0),
                ended: r.get("ended_at").and_then(Value::as_f64),
                messages: r.get("message_count").and_then(Value::as_u64).unwrap_or(0) as u32,
                tools: r.get("tool_call_count").and_then(Value::as_u64).unwrap_or(0) as u32,
            })
        })
        .collect()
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

fn first_question(j: &Value) -> Option<String> {
    let rows = j.get("data")?.as_array()?;
    rows.iter().find(|m| text(m, "role") == "user").map(|m| cut(&typed(&text(m, "content")), DETAIL_CHARS))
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

/// The steps, oldest first, from messages read newest first.
pub fn parse_moments(j: &Value) -> Vec<Moment> {
    let Some(rows) = j.get("data").and_then(Value::as_array) else { return Vec::new() };
    let mut out = Vec::new();
    for m in rows.iter().rev() {
        let at = m.get("timestamp").and_then(Value::as_f64).unwrap_or(0.0);
        let content = text(m, "content");
        match text(m, "role").as_str() {
            "user" => {
                let asked = typed(&content);
                if !asked.is_empty() {
                    out.push(Moment { at, kind: Kind::Asked, title: cut(&asked, DETAIL_CHARS), detail: String::new() });
                }
            }
            "assistant" => {
                for call in m.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
                    let f = call.get("function").unwrap_or(&Value::Null);
                    let name = text(f, "name");
                    if !name.is_empty() {
                        let label = super::hermes::tool_label(&name);
                        let title = if label == "Working" { name } else { format!("{label} ({name})") };
                        out.push(Moment { at, kind: Kind::Tool, title, detail: tool_detail(&text(f, "arguments")) });
                    }
                }
                let said = super::hermes::plain(content.trim());
                let mut lines = said.lines().map(str::trim).filter(|l| !l.is_empty());
                if let Some(first) = lines.next() {
                    let rest = one_line(&lines.collect::<Vec<_>>().join(" "));
                    out.push(Moment { at, kind: Kind::Said, title: cut(first, DETAIL_CHARS), detail: cut(&rest, DETAIL_CHARS) });
                }
            }
            _ => {}
        }
    }
    out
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

/// Where a session was started, in words.
pub fn source_name(source: &str) -> &str {
    match source {
        "api_server" => "Island",
        "oneshot" => "Quick question",
        "cli" => "Terminal",
        "" => "Hermes",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steps_read_in_order_with_tools_and_without_the_islands_context() {
        let j = json!({"data": [
            {"role": "assistant", "content": "**Sudah** per SSW.\nAda 38 folder.", "timestamp": 3.0},
            {"role": "tool", "content": "{\"output\": \"ok\"}", "timestamp": 2.5},
            {"role": "assistant", "content": "", "timestamp": 2.0, "tool_calls": [
                {"function": {"name": "terminal", "arguments": "{\"command\": \"ls  docs/ssw\", \"timeout\": 60}"}}
            ]},
            {"role": "user", "content": "per ssw bukan per kelompok\n\n[Konteks dari Dynamic Island, jangan diulang]\nIni diketik", "timestamp": 1.0},
            {"role": "session_meta", "content": "x", "timestamp": 0.5}
        ]});
        let m = parse_moments(&j);
        let kinds: Vec<Kind> = m.iter().map(|x| x.kind).collect();
        assert_eq!(kinds, [Kind::Asked, Kind::Tool, Kind::Said]);
        assert_eq!(m[0].title, "per ssw bukan per kelompok");
        assert_eq!((m[1].title.as_str(), m[1].detail.as_str()), ("Running a command (terminal)", "ls docs/ssw"));
        assert_eq!((m[2].title.as_str(), m[2].detail.as_str()), ("Sudah per SSW.", "Ada 38 folder."));
    }

    #[test]
    fn sessions_are_read_and_named_by_where_they_began() {
        let j = json!({"data": [{"id": "island_1", "source": "api_server", "title": "Dynamic Island", "started_at": 10.0,
            "ended_at": null, "message_count": 378, "tool_call_count": 140}]});
        let s = parse_sessions(&j);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].messages, s[0].tools, s[0].ended), (378, 140, None));
        assert_eq!(source_name(&s[0].source), "Island");
        assert_eq!(ago(0.0, 30.0), "now");
        assert_eq!(ago(0.0, 7200.0), "2 h ago");
    }

    #[test]
    fn a_long_tool_argument_is_cut() {
        let long = format!("{{\"command\": \"{}\"}}", "x".repeat(400));
        assert!(tool_detail(&long).chars().count() <= DETAIL_CHARS + 1);
        assert_eq!(tool_detail("not json"), "not json");
    }
}
