//! What Hermes may do on the island (owner's fork): in its answer, lines of
//! their own ("DO: timer 25 menit", "DO: music next", "DO: todo beli susu")
//! that PixelPerch carries out, so one sentence to Hermes can start a timer,
//! play music, write a task or a note, set the volume and so on.

use crate::search::strip;

/// One thing to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Words for the JalurAtas strip (timers, alarms, its controls), as it reads them.
    Strip(String),
    Music(Media),
    Todo(String),
    Note(String),
    Copy(String),
    Web(String),
    /// Words for the tab's own commands: alarm, shutdown, cancel, find.
    Command(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Media {
    PlayPause,
    Next,
    Prev,
}

/// What Hermes is told it can do, after the question.
pub const HOW: &str = "Untuk menjalankan fungsi Dynamic Island, tulis baris \"DO: <perintah>\" (boleh beberapa): \
\"DO: timer 25 menit fokus\", \"DO: jam 6:30 bangun\", \"DO: batal timer\", \"DO: volume 30\", \"DO: mute\", \
\"DO: dark on\", \"DO: bluetooth off\", \"DO: night light on\", \"DO: awake on\", \"DO: lock\", \"DO: screenshot\", \
\"DO: music play\" / \"DO: music next\" / \"DO: music prev\", \"DO: todo <tugas, boleh dengan hari/jam>\", \
\"DO: note <isi catatan>\", \"DO: copy <teks untuk clipboard>\", \"DO: web <kata pencarian>\", \
\"DO: alarm <jam> <apa>\", \"DO: shutdown <menit>\", \"DO: batal\", \"DO: cari file <nama>\". \
Pakai hanya bila diminta atau jelas dimaksud.";

/// "DO: x" (also with a bullet in front): x.
pub fn do_line(line: &str) -> Option<&str> {
    let t = line.trim().trim_start_matches(['\u{2022}', '-', '*', ' ']);
    t.get(..3).is_some_and(|h| h.eq_ignore_ascii_case("DO:")).then(|| t[3..].trim()).filter(|w| !w.is_empty())
}

/// What the words of a "DO:" line ask for.
pub fn read(words: &str) -> Act {
    let w = words.trim();
    let lower = w.to_lowercase();
    let rest_after = |heads: &[&str]| {
        heads.iter().find_map(|h| {
            let rest = lower.strip_prefix(h)?;
            (rest.is_empty() || rest.starts_with(' ')).then(|| w[h.len()..].trim().to_string())
        })
    };
    if let Some(rest) = rest_after(&["music", "musik", "lagu"]) {
        let r = rest.to_lowercase();
        let media = if ["next", "lanjut", "berikut", "skip"].iter().any(|k| r.starts_with(k)) {
            Media::Next
        } else if ["prev", "previous", "sebelum", "back", "kembali"].iter().any(|k| r.starts_with(k)) {
            Media::Prev
        } else {
            Media::PlayPause
        };
        return Act::Music(media);
    }
    if let Some(rest) = rest_after(&["todo", "tugas", "task"]) {
        return Act::Todo(rest);
    }
    if let Some(rest) = rest_after(&["note", "catat", "catatan"]) {
        return Act::Note(rest);
    }
    if let Some(rest) = rest_after(&["copy", "salin"]) {
        return Act::Copy(rest);
    }
    if let Some(rest) = rest_after(&["web", "google"]) {
        return Act::Web(rest);
    }
    match strip::rows(w).into_iter().next() {
        Some((_, text)) if strip::running() => Act::Strip(text),
        _ => Act::Command(w.to_string()),
    }
}

/// Hermes' answer without its "DO:" lines, and what they ask for.
pub fn take_acts(answer: &str) -> (String, Vec<Act>) {
    let mut text = Vec::new();
    let mut acts = Vec::new();
    for line in answer.lines() {
        match do_line(line) {
            Some(words) => acts.push(read(words)),
            None => text.push(line),
        }
    }
    (text.join("\n").trim().to_string(), acts)
}

/// The media key for `m`.
pub fn press(m: Media) {
    const PLAY_PAUSE: u16 = 0xB3;
    const NEXT: u16 = 0xB0;
    const PREV: u16 = 0xB1;
    let key = match m {
        Media::PlayPause => PLAY_PAUSE,
        Media::Next => NEXT,
        Media::Prev => PREV,
    };
    crate::controls::system::send_keys(&[key]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn do_lines_are_taken_out_of_the_answer() {
        let (text, acts) = take_acts("Siap, saya catat.\nDO: todo Beli susu besok\n\u{2022} DO: music next\nSelesai.");
        assert_eq!(text, "Siap, saya catat.\nSelesai.");
        assert_eq!(acts, [Act::Todo("Beli susu besok".into()), Act::Music(Media::Next)]);
    }

    #[test]
    fn the_words_say_what_to_do() {
        assert_eq!(read("musik putar"), Act::Music(Media::PlayPause));
        assert_eq!(read("music prev"), Act::Music(Media::Prev));
        assert_eq!(read("note Ide: video kaigo 15 detik"), Act::Note("Ide: video kaigo 15 detik".into()));
        assert_eq!(read("salin Halo Dunia"), Act::Copy("Halo Dunia".into()));
        assert_eq!(read("web harga pocophone"), Act::Web("harga pocophone".into()));
        // Not a head word: "notepad" is no note.
        assert!(!matches!(read("notepad"), Act::Note(_)));
        assert!(matches!(read("shutdown 10 menit"), Act::Command(_)));
    }

    #[test]
    fn a_do_line_needs_words() {
        assert_eq!(do_line("DO:"), None);
        assert_eq!(do_line("do: lock"), Some("lock"));
        assert_eq!(do_line("Doing fine"), None);
    }
}
