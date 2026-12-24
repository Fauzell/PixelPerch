//! Asking Hermes Agent, the owner's own AI agent, from the AI tab (owner's
//! fork). A line the tab's commands don't know goes to Hermes on a thread;
//! the answer comes back as an `AppEvent`.
//!
//! Hermes is asked through its gateway's local API (127.0.0.1, the key in
//! Hermes' own `.env`), in one conversation that carries on between
//! questions and restarts, so it remembers what was said, can look back
//! through earlier sessions and runs its own learning (memories and skills
//! written after a talk). The conversation's id is kept in the data folder;
//! "/baru" starts a new one. Without that API, `hermes -z` answers each
//! question on its own.
//!
//! No `--yolo`: Hermes still refuses dangerous commands it would have asked
//! about, as nobody can answer its question here.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::events::{AppEvent, EventSender};

/// A run that takes longer is ended.
const MOST: Duration = Duration::from_secs(300);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DEFAULT_PORT: u16 = 8642;
/// The file in the data folder that holds the conversation's id.
const SESSION_FILE: &str = "hermes-session.txt";

/// One question at a time: Hermes takes one turn of a conversation at a time.
static TURN: Mutex<()> = Mutex::new(());

/// Where Hermes Go and Hermes' own installer put the command.
pub fn exe() -> Option<PathBuf> {
    let file = hermes_home()?.join("bin").join("hermes.exe");
    file.is_file().then_some(file)
}

fn hermes_home() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("hermes"))
}

/// What Hermes is at while it works, from its gateway's stream.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// What it started doing: a tool, and on what.
    Step(String),
    /// The answer so far.
    Text(String),
}

/// Asks Hermes on a thread; what it is at comes as `AppEvent::HermesProgress`,
/// the answer as `AppEvent::HermesAnswer`.
pub fn ask(prompt: String, id: u64, tx: EventSender) {
    std::thread::spawn(move || {
        let progress_tx = tx.clone();
        let report = move |progress: Progress| progress_tx.send(AppEvent::HermesProgress { id, progress });
        let answer = {
            let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            run(&prompt, &report)
        };
        tx.send(AppEvent::HermesAnswer { id, answer });
    });
}

/// The next question starts a new conversation with Hermes. The old one
/// stays in Hermes, where it can still be searched and resumed.
pub fn forget() {
    let _ = std::fs::remove_file(crate::config::data_dir().join(SESSION_FILE));
}

/// The id of the Island's conversation with Hermes, if one is going.
pub fn current_session() -> Option<String> {
    let kept = std::fs::read_to_string(crate::config::data_dir().join(SESSION_FILE)).ok()?;
    Some(kept.trim().to_string()).filter(|s| !s.is_empty())
}

fn run(prompt: &str, report: &dyn Fn(Progress)) -> Result<String, String> {
    match Api::from_env() {
        Some(api) => match api.ask(prompt, report) {
            Ok(answer) => Ok(answer),
            // Hermes answered with a refusal or a failure: that is the answer.
            Err(Failure::Said(why)) => Err(why),
            Err(Failure::Gone) => Err("Hermes lost the talk.".into()),
            Err(Failure::Unreachable) => {
                report(Progress::Step("Asking Hermes on its own".into()));
                oneshot(prompt)
            }
        },
        None => oneshot(prompt),
    }
}

pub(super) enum Failure {
    /// Nothing listens, or the gateway couldn't be started.
    Unreachable,
    /// The conversation isn't there (any more).
    Gone,
    Said(String),
}

/// The gateway's local API, as Hermes' `.env` sets it up.
pub(super) struct Api {
    port: u16,
    key: String,
}

impl Api {
    pub(super) fn from_env() -> Option<Api> {
        let text = std::fs::read_to_string(hermes_home()?.join(".env")).ok()?;
        let (key, port) = read_env(&text);
        Some(Api { port: port.unwrap_or(DEFAULT_PORT), key: key? })
    }

    fn ask(&self, prompt: &str, report: &dyn Fn(Progress)) -> Result<String, Failure> {
        let mut started = false;
        loop {
            match self.turn(prompt, report) {
                Err(Failure::Unreachable) if !started && exe().is_some() => {
                    // The gateway stops itself when idle; Hermes starts it again.
                    started = true;
                    report(Progress::Step("Starting Hermes".into()));
                    if !start_gateway() {
                        return Err(Failure::Unreachable);
                    }
                }
                other => return other,
            }
        }
    }

    fn turn(&self, prompt: &str, report: &dyn Fn(Progress)) -> Result<String, Failure> {
        let file = crate::config::data_dir().join(SESSION_FILE);
        let kept = std::fs::read_to_string(&file).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let body = serde_json::json!({ "message": prompt }).to_string();
        if let Some(id) = kept {
            // Gone: the conversation was deleted in Hermes; a new one below.
            match self.stream_chat(&id, &body, report) {
                Err(Failure::Gone) => {}
                other => return other,
            }
        }
        let id = new_session_id();
        self.create(&id)?;
        let _ = std::fs::write(&file, &id);
        self.stream_chat(&id, &body, report)
    }

    /// One turn through `/chat/stream`, telling what Hermes is at as it goes.
    fn stream_chat(&self, id: &str, body: &str, report: &dyn Fn(Progress)) -> Result<String, Failure> {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|_| Failure::Unreachable)?;
        let _ = stream.set_read_timeout(Some(MOST));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let head = format!(
            "POST /api/sessions/{id}/chat/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nAccept: text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            self.key,
            body.len()
        );
        stream
            .write_all(head.as_bytes())
            .and_then(|_| stream.write_all(body.as_bytes()))
            .map_err(|_| Failure::Unreachable)?;
        let mut r = BufReader::new(stream);
        let mut line = String::new();
        r.read_line(&mut line).map_err(|_| Failure::Unreachable)?;
        let status: u16 = line.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or(Failure::Unreachable)?;
        let mut chunked = false;
        loop {
            line.clear();
            if r.read_line(&mut line).map_err(|_| Failure::Unreachable)? == 0 || line.trim().is_empty() {
                break;
            }
            let l = line.to_ascii_lowercase();
            chunked |= l.starts_with("transfer-encoding:") && l.contains("chunked");
        }
        let mut body: Box<dyn BufRead> = if chunked { Box::new(BufReader::new(Chunked { inner: r, left: 0, done: false })) } else { Box::new(r) };
        if status == 404 {
            return Err(Failure::Gone);
        }
        if !(200..300).contains(&status) {
            let mut rest = String::new();
            let _ = body.read_to_string(&mut rest);
            return Err(Failure::Said(format!("Hermes: {}", error_of(&rest).unwrap_or_else(|| format!("HTTP {status}")))));
        }
        read_events(&mut *body, report)
    }

    fn create(&self, id: &str) -> Result<(), Failure> {
        let body = serde_json::json!({ "id": id, "title": "Dynamic Island", "source": "api_server" }).to_string();
        let (status, text) = self.request("POST", "/api/sessions", &body, Duration::from_secs(30))?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(Failure::Said(format!("Hermes: {}", error_of(&text).unwrap_or_else(|| format!("HTTP {status}")))))
        }
    }

    pub(super) fn request(&self, method: &str, path: &str, body: &str, wait: Duration) -> Result<(u16, String), Failure> {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|_| Failure::Unreachable)?;
        let _ = stream.set_read_timeout(Some(wait));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            self.key,
            body.len()
        );
        stream
            .write_all(head.as_bytes())
            .and_then(|_| stream.write_all(body.as_bytes()))
            .map_err(|_| Failure::Unreachable)?;
        let mut raw = Vec::new();
        if let Err(e) = stream.read_to_end(&mut raw) {
            if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                return Err(Failure::Said("Hermes took more than five minutes.".into()));
            }
        }
        parse_response(&raw).ok_or(Failure::Unreachable)
    }
}

/// An HTTP/1.1 chunked body, read as it comes.
struct Chunked<R: BufRead> {
    inner: R,
    left: usize,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            // The size line, after the blank line that ends the chunk before.
            let mut size = String::new();
            loop {
                size.clear();
                if self.inner.read_line(&mut size)? == 0 {
                    self.done = true;
                    return Ok(0);
                }
                if !size.trim().is_empty() {
                    break;
                }
            }
            let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "chunk size"))?;
            if n == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = n;
        }
        let want = buf.len().min(self.left);
        let got = self.inner.read(&mut buf[..want])?;
        if got == 0 {
            self.done = true;
        }
        self.left -= got;
        Ok(got)
    }
}

/// The answer text is passed on at most this often while it streams.
const TEXT_EVERY: Duration = Duration::from_millis(120);

/// Hermes' server-sent events: steps and text as they come, then the answer.
fn read_events(r: &mut dyn BufRead, report: &dyn Fn(Progress)) -> Result<String, Failure> {
    let (mut event, mut data, mut line) = (String::new(), String::new(), String::new());
    let mut text = String::new();
    let mut last: Option<Instant> = None;
    let mut done: Option<String> = None;
    let mut failed: Option<String> = None;
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                return Err(Failure::Said("Hermes took more than five minutes.".into()));
            }
            Err(_) => break,
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if let Some(v) = l.strip_prefix("event:") {
            event = v.trim().to_string();
            continue;
        }
        if let Some(v) = l.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(v.trim_start());
            continue;
        }
        if !l.is_empty() {
            continue;
        }
        let json: serde_json::Value = serde_json::from_str(&data).unwrap_or(serde_json::Value::Null);
        match event.as_str() {
            "tool.started" => report(Progress::Step(step_of(&json))),
            "approval.request" => report(Progress::Step("Waiting for an approval it can't get here".into())),
            "assistant.delta" => {
                text.push_str(json["delta"].as_str().unwrap_or(""));
                if last.is_none_or(|t| t.elapsed() >= TEXT_EVERY) {
                    report(Progress::Text(plain(&text)));
                    last = Some(Instant::now());
                }
            }
            "assistant.completed" => done = json["content"].as_str().map(str::to_string),
            "error" | "run.failed" => {
                let e = &json["error"];
                failed = json["message"].as_str().or_else(|| e["message"].as_str()).or_else(|| e.as_str()).map(str::to_string).or(Some("failed".into()));
            }
            "done" => break,
            _ => {}
        }
        event.clear();
        data.clear();
    }
    let answer = plain(&done.unwrap_or(text));
    if !answer.is_empty() {
        return Ok(answer);
    }
    Err(Failure::Said(match failed {
        Some(why) => format!("Hermes: {why}"),
        None => "Hermes gave no answer.".into(),
    }))
}

/// What a started tool means, in words, with what it was given.
fn step_of(j: &serde_json::Value) -> String {
    let name = j["tool_name"].as_str().unwrap_or("");
    let label = tool_label(name);
    let preview = j["preview"].as_str().unwrap_or("").trim();
    if preview.is_empty() || name == "tool_search" { label.to_string() } else { format!("{label} \u{00B7} {preview}") }
}

/// What a tool of Hermes' is for, in words.
pub fn tool_label(name: &str) -> &'static str {
    match name {
        "session_search" => "Looking through past talks",
        "memory" => "Remembering",
        "tool_search" => "Choosing tools",
        "todo" | "todo_list" => "Planning",
        "clarify" => "Thinking it over",
        "delegate_task" => "Asking a helper",
        n if n.starts_with("skill") => "Using a skill",
        n if n.starts_with("web") || n.contains("browser") => "Searching the web",
        n if n.contains("terminal") || n.contains("process") || n.contains("shell") || n.contains("command") => "Running a command",
        n if n.contains("file") || n.contains("read") || n.contains("patch") || n.contains("write") => "Working with files",
        n if n.contains("image") || n.contains("vision") => "Looking at a picture",
        _ => "Working",
    }
}

/// `hermes gateway ensure`: starts the gateway when none runs. True once it is up.
pub(super) fn start_gateway() -> bool {
    let Some(exe) = exe() else { return false };
    let child = Command::new(exe)
        .args(["gateway", "ensure"])
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    let Ok(mut child) = child else { return false };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(90) {
        if let Ok(Some(status)) = child.try_wait() {
            // The API listens a moment after the gateway says it's ready.
            std::thread::sleep(Duration::from_secs(2));
            return status.success();
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = child.kill();
    false
}

fn new_session_id() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("island_{secs}")
}

/// `API_SERVER_KEY` and `API_SERVER_PORT` from Hermes' `.env`.
fn read_env(text: &str) -> (Option<String>, Option<u16>) {
    let mut key = None;
    let mut port = None;
    for line in text.lines() {
        let Some((name, value)) = line.trim().split_once('=') else { continue };
        let value = value.trim().trim_matches('"').trim_matches('\'');
        match name.trim() {
            "API_SERVER_KEY" if !value.is_empty() => key = Some(value.to_string()),
            "API_SERVER_PORT" => port = value.parse().ok(),
            _ => {}
        }
    }
    (key, port)
}

/// Status and body of an HTTP/1.1 answer (plain or chunked).
fn parse_response(raw: &[u8]) -> Option<(u16, String)> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status: u16 = head.lines().next()?.split_whitespace().nth(1)?.parse().ok()?;
    let mut body = raw[split + 4..].to_vec();
    if head.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked")) {
        body = unchunk(&body);
    }
    Some((status, String::from_utf8_lossy(&body).into_owned()))
}

fn unchunk(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size_text = String::from_utf8_lossy(&rest[..end]);
        let Ok(size) = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16) else { break };
        if size == 0 || rest.len() < end + 2 + size {
            break;
        }
        out.extend_from_slice(&rest[end + 2..end + 2 + size]);
        rest = &rest[(end + 4 + size).min(rest.len())..];
    }
    out
}

fn answer_of(status: u16, body: &str) -> Result<String, Failure> {
    if !(200..300).contains(&status) {
        return Err(Failure::Said(format!("Hermes: {}", error_of(body).unwrap_or_else(|| format!("HTTP {status}")))));
    }
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|_| Failure::Said("Hermes gave an answer it couldn't read.".into()))?;
    let answer = plain(json["message"]["content"].as_str().unwrap_or(""));
    if !answer.is_empty() {
        return Ok(answer);
    }
    match json["status"].as_str() {
        Some("completed") | None => Err(Failure::Said("Hermes gave no answer.".into())),
        Some(other) => Err(Failure::Said(format!("Hermes stopped ({other})."))),
    }
}

fn error_of(body: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let e = &json["error"];
    e["message"].as_str().or_else(|| e.as_str()).map(str::to_string)
}

/// `hermes -z`: one question, answered on its own.
fn oneshot(prompt: &str) -> Result<String, String> {
    let exe = exe().ok_or("Hermes Agent isn't installed.")?;
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let mut child = Command::new(exe)
        .arg("-z")
        .arg(prompt)
        .current_dir(home)
        // Python writes pipes in the ANSI code page unless told otherwise.
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| "Hermes didn't start.".to_string())?;
    let mut out = child.stdout.take().ok_or("Hermes didn't start.")?;
    let mut err = child.stderr.take().ok_or("Hermes didn't start.")?;
    // Read both pipes beside the wait, so a full pipe can't stop Hermes.
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = out.read_to_end(&mut s);
        s
    });
    let err_reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = err.read_to_end(&mut s);
        s
    });
    let start = Instant::now();
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Some(status);
        }
        if start.elapsed() > MOST {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let out = String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned();
    let err = String::from_utf8_lossy(&err_reader.join().unwrap_or_default()).into_owned();
    let Some(status) = status else {
        return Err("Hermes took more than five minutes and was stopped.".into());
    };
    let answer = plain(&out);
    if !answer.is_empty() {
        return Ok(answer);
    }
    let why = err.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if status.success() {
        Err("Hermes gave no answer.".into())
    } else if why.is_empty() {
        Err("Hermes stopped without an answer.".into())
    } else {
        Err(format!("Hermes: {why}"))
    }
}

/// The answer without Markdown's marks, which the tab draws as plain text.
pub fn plain(text: &str) -> String {
    let lines: Vec<String> = text
        .replace("\r\n", "\n")
        .lines()
        .map(|l| {
            let l = l.trim_end().replace("**", "").replace('`', "");
            let t = l.trim_start();
            if let Some(rest) = t.strip_prefix('#') {
                rest.trim_start_matches('#').trim_start().to_string()
            } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                format!("\u{2022} {rest}")
            } else {
                l
            }
        })
        .collect();
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks the real Hermes Agent one short question (costs a little of the
    /// owner's model use). Run: cargo test live_hermes -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_hermes_answers_a_short_prompt() {
        let answer = oneshot("Balas dengan satu kata saja: siap").unwrap();
        println!("{answer}");
        assert!(!answer.is_empty());
    }

    /// The same through the gateway's API, in a conversation of its own that
    /// is deleted afterwards. Run: cargo test live_hermes_api -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_hermes_api_remembers_within_a_conversation() {
        let api = Api::from_env().expect("API_SERVER_KEY in Hermes' .env");
        let id = format!("island_test_{}", std::process::id());
        assert!(api.create(&id).is_ok(), "session made");
        let ask = |m: &str| {
            let body = serde_json::json!({ "message": m }).to_string();
            let Ok((status, text)) = api.request("POST", &format!("/api/sessions/{id}/chat"), &body, MOST) else { panic!("no answer") };
            let Ok(answer) = answer_of(status, &text) else { panic!("{text}") };
            answer
        };
        ask("Kata tes: jeruk-hijau. Jawab oke.");
        let answer = ask("Apa kata tes tadi? Jawab katanya saja.");
        println!("{answer}");
        let _ = api.request("DELETE", &format!("/api/sessions/{id}"), "", Duration::from_secs(10));
        assert!(answer.to_lowercase().contains("jeruk-hijau"));
    }

    #[test]
    fn the_stream_tells_steps_and_text_then_the_answer() {
        let sse = "event: run.started\ndata: {}\n\n\
event: tool.started\ndata: {\"tool_name\": \"session_search\", \"preview\": \"recall: \\\"HP\\\"\"}\n\n\
event: assistant.delta\ndata: {\"delta\": \"**POCO**\"}\n\n\
event: assistant.completed\ndata: {\"content\": \"**POCO** X7 Pro\"}\n\n\
event: done\ndata: {}\n\n";
        let seen = std::cell::RefCell::new(Vec::new());
        let got = read_events(&mut std::io::Cursor::new(sse.as_bytes()), &|p| seen.borrow_mut().push(p));
        assert_eq!(got.ok(), Some("POCO X7 Pro".to_string()));
        assert_eq!(
            *seen.borrow(),
            [Progress::Step("Looking through past talks \u{00B7} recall: \"HP\"".into()), Progress::Text("POCO".into())]
        );
        let failed = "event: error\ndata: {\"message\": \"quota\"}\n\nevent: done\ndata: {}\n\n";
        let Err(Failure::Said(why)) = read_events(&mut std::io::Cursor::new(failed.as_bytes()), &|_| {}) else { panic!() };
        assert_eq!(why, "Hermes: quota");
    }

    #[test]
    fn a_chunked_stream_reads_whole() {
        let raw = b"4\r\nabcd\r\n3\r\nefg\r\n0\r\n\r\n";
        let mut c = Chunked { inner: std::io::Cursor::new(&raw[..]), left: 0, done: false };
        let mut s = String::new();
        c.read_to_string(&mut s).unwrap();
        assert_eq!(s, "abcdefg");
    }

    #[test]
    fn markdown_marks_are_dropped_from_the_answer() {
        assert_eq!(plain("## Title\r\n\r\n**Bold** and `code`\n- one\n* two\n"), "Title\n\nBold and code\n\u{2022} one\n\u{2022} two");
        assert_eq!(plain("  \n siap \n"), "siap");
    }

    #[test]
    fn the_key_and_port_are_read_from_hermes_env() {
        let (key, port) = read_env("# note\nAPI_SERVER_KEY=\"abc123\"\nAPI_SERVER_HOST=127.0.0.1\nAPI_SERVER_PORT=9000\n");
        assert_eq!(key.as_deref(), Some("abc123"));
        assert_eq!(port, Some(9000));
        assert_eq!(read_env("API_SERVER_KEY=\n"), (None, None));
    }

    #[test]
    fn plain_and_chunked_answers_are_read() {
        let plain_raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"a\":1}";
        assert_eq!(parse_response(plain_raw), Some((200, "{\"a\":1}".to_string())));
        let chunked = b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked), Some((404, "{\"a\":1}".to_string())));
        assert_eq!(parse_response(b"garbage"), None);
    }

    #[test]
    fn the_answer_or_the_reason_is_taken_from_the_reply() {
        let ok = r#"{"status":"completed","message":{"role":"assistant","content":"**Siap**"}}"#;
        assert_eq!(answer_of(200, ok).ok(), Some("Siap".to_string()));
        let Err(Failure::Said(why)) = answer_of(401, r#"{"error":{"message":"Invalid API key"}}"#) else { panic!() };
        assert_eq!(why, "Hermes: Invalid API key");
        let Err(Failure::Said(why)) = answer_of(200, r#"{"status":"failed","message":{"content":""}}"#) else { panic!() };
        assert_eq!(why, "Hermes stopped (failed).");
    }
}
