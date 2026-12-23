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

use std::io::{Read, Write};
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

/// Asks Hermes on a thread; the answer arrives as `AppEvent::HermesAnswer`.
pub fn ask(prompt: String, id: u64, tx: EventSender) {
    std::thread::spawn(move || {
        let answer = {
            let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
            run(&prompt)
        };
        tx.send(AppEvent::HermesAnswer { id, answer });
    });
}

/// The next question starts a new conversation with Hermes. The old one
/// stays in Hermes, where it can still be searched and resumed.
pub fn forget() {
    let _ = std::fs::remove_file(crate::config::data_dir().join(SESSION_FILE));
}

fn run(prompt: &str) -> Result<String, String> {
    match Api::from_env() {
        Some(api) => match api.ask(prompt) {
            Ok(answer) => Ok(answer),
            // Hermes answered with a refusal or a failure: that is the answer.
            Err(Failure::Said(why)) => Err(why),
            Err(Failure::Unreachable) => oneshot(prompt),
        },
        None => oneshot(prompt),
    }
}

enum Failure {
    /// Nothing listens, or the gateway couldn't be started.
    Unreachable,
    Said(String),
}

/// The gateway's local API, as Hermes' `.env` sets it up.
struct Api {
    port: u16,
    key: String,
}

impl Api {
    fn from_env() -> Option<Api> {
        let text = std::fs::read_to_string(hermes_home()?.join(".env")).ok()?;
        let (key, port) = read_env(&text);
        Some(Api { port: port.unwrap_or(DEFAULT_PORT), key: key? })
    }

    fn ask(&self, prompt: &str) -> Result<String, Failure> {
        let mut started = false;
        loop {
            match self.turn(prompt) {
                Err(Failure::Unreachable) if !started && exe().is_some() => {
                    // The gateway stops itself when idle; Hermes starts it again.
                    started = true;
                    if !start_gateway() {
                        return Err(Failure::Unreachable);
                    }
                }
                other => return other,
            }
        }
    }

    fn turn(&self, prompt: &str) -> Result<String, Failure> {
        let file = crate::config::data_dir().join(SESSION_FILE);
        let kept = std::fs::read_to_string(&file).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let body = serde_json::json!({ "message": prompt }).to_string();
        if let Some(id) = kept {
            let (status, text) = self.request("POST", &format!("/api/sessions/{id}/chat"), &body, MOST)?;
            // 404: the conversation was deleted in Hermes; a new one below.
            if status != 404 {
                return answer_of(status, &text);
            }
        }
        let id = new_session_id();
        self.create(&id)?;
        let _ = std::fs::write(&file, &id);
        let (status, text) = self.request("POST", &format!("/api/sessions/{id}/chat"), &body, MOST)?;
        answer_of(status, &text)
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

    fn request(&self, method: &str, path: &str, body: &str, wait: Duration) -> Result<(u16, String), Failure> {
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

/// `hermes gateway ensure`: starts the gateway when none runs. True once it is up.
fn start_gateway() -> bool {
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
