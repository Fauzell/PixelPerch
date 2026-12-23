//! Asking Hermes Agent, the owner's own AI agent, from the AI tab (owner's
//! fork). A line the tab's commands don't know goes to `hermes -z`, its
//! one-shot mode, on a thread; the answer comes back as an `AppEvent`.
//!
//! No `--yolo`: Hermes still refuses dangerous commands it would have asked
//! about, as nobody can answer its question here.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::events::{AppEvent, EventSender};

/// A run that takes longer is ended.
const MOST: Duration = Duration::from_secs(300);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where Hermes Go and Hermes' own installer put the command.
pub fn exe() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    let file = local.join("hermes").join("bin").join("hermes.exe");
    file.is_file().then_some(file)
}

/// Asks Hermes on a thread; the answer arrives as `AppEvent::HermesAnswer`.
pub fn ask(prompt: String, id: u64, tx: EventSender) {
    std::thread::spawn(move || {
        let answer = run(&prompt);
        tx.send(AppEvent::HermesAnswer { id, answer });
    });
}

fn run(prompt: &str) -> Result<String, String> {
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
        let answer = run("Balas dengan satu kata saja: siap").unwrap();
        println!("{answer}");
        assert!(!answer.is_empty());
    }

    #[test]
    fn markdown_marks_are_dropped_from_the_answer() {
        assert_eq!(plain("## Title\r\n\r\n**Bold** and `code`\n- one\n* two\n"), "Title\n\nBold and code\n\u{2022} one\n\u{2022} two");
        assert_eq!(plain("  \n siap \n"), "siap");
    }
}
