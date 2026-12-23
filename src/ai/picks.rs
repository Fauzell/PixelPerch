//! Hermes as the Search tab's brain (owner's fork): what was typed goes to
//! Hermes with what this PC found for it, and Hermes names what to open in
//! lines of its own ("OPEN: 2", "OPEN: C:\...\file.docx"), which become rows
//! that open, or open at once ("OPEN!:") when it is sure. Typos are Hermes'
//! to see through: "power toys", "laporn bulanan".

use std::path::Path;

use crate::search::{AppItem, Found, Target, score, split_path};

/// Results of this PC given to Hermes at most.
const MOST: usize = 8;

/// Results worth naming to Hermes: apps, settings, Windows tools and files.
pub fn worth_naming(found: &[Found]) -> Vec<Found> {
    found
        .iter()
        .filter(|f| matches!(f.target, Target::App(_) | Target::Page(_) | Target::File(_)))
        .take(MOST)
        .cloned()
        .collect()
}

/// The question as Hermes gets it: the words, then what this PC found and
/// how to answer with something to open.
pub fn with_context(typed: &str, found: &[Found]) -> String {
    let mut out = format!("{typed}\n\n[Konteks dari Dynamic Island, jangan diulang di jawaban]\n");
    out.push_str("Ini diketik di Dynamic Island; bisa ada salah ketik.\n");
    if found.is_empty() {
        out.push_str("Pencarian di PC ini tidak menemukan apa pun untuk kata-kata itu.\n");
    } else {
        out.push_str("Yang ditemukan di PC ini:\n");
        for (i, f) in found.iter().enumerate() {
            let what = match &f.target {
                Target::App(_) => "aplikasi".to_string(),
                Target::Page(_) => "pengaturan Windows".to_string(),
                Target::File(path) => format!("file, {path}"),
                _ => continue,
            };
            out.push_str(&format!("{}. {} ({what})\n", i + 1, f.name));
        }
    }
    out.push_str(
        "Kalau maksudnya membuka sesuatu, tulis satu baris per pilihan: \"OPEN: <nomor>\" untuk yang ada di daftar, \
         atau \"OPEN: <path lengkap>\" untuk file atau aplikasi yang kamu temukan sendiri di PC ini. \
         Pakai \"OPEN!: ...\" kalau yakin hanya satu itu yang dimaksud, supaya langsung dibuka. \
         Jangan membukanya sendiri. Selain baris itu, jawab singkat; kalau ada salah ketik, sebut yang kamu kira dimaksud.\n",
    );
    out.push_str(super::act::HOW);
    out
}

/// Hermes' answer taken apart.
#[derive(Debug, Default, PartialEq)]
pub struct Picks {
    /// The words, without the "OPEN" lines.
    pub text: String,
    /// What it named, to open with a click.
    pub rows: Vec<Found>,
    /// The one it was sure of, to open at once.
    pub now: Option<Found>,
}

pub fn picks(answer: &str, found: &[Found], apps: &[AppItem]) -> Picks {
    let mut text = Vec::new();
    let mut rows: Vec<Found> = Vec::new();
    let mut sure = Vec::new();
    for line in answer.lines() {
        let Some((at_once, what)) = open_line(line) else {
            text.push(line);
            continue;
        };
        let Some(f) = resolve(what, found, apps) else { continue };
        if at_once {
            sure.push(f.clone());
        }
        if !rows.contains(&f) {
            rows.push(f);
        }
    }
    let now = if sure.len() == 1 && rows.len() == 1 { sure.pop() } else { None };
    Picks { text: text.join("\n").trim().to_string(), rows, now }
}

/// "OPEN: x" or "OPEN!: x" (also with a bullet in front): whether at once, and x.
fn open_line(line: &str) -> Option<(bool, &str)> {
    let t = line.trim().trim_start_matches(['\u{2022}', '-', '*', ' ']);
    if t.get(..6).is_some_and(|h| h.eq_ignore_ascii_case("OPEN!:")) {
        return Some((true, t[6..].trim()));
    }
    if t.get(..5).is_some_and(|h| h.eq_ignore_ascii_case("OPEN:")) {
        return Some((false, t[5..].trim()));
    }
    None
}

/// What a named thing is: a number of the list, a path that is there, or
/// the name of an app.
fn resolve(what: &str, found: &[Found], apps: &[AppItem]) -> Option<Found> {
    let what = what.trim().trim_matches(['"', '\'', '<', '>', '.']).trim();
    if what.is_empty() {
        return None;
    }
    if let Ok(n) = what.parse::<usize>() {
        return n.checked_sub(1).and_then(|i| found.get(i)).cloned();
    }
    if Path::new(what).is_absolute() && Path::new(what).exists() {
        let (name, dir) = split_path(what);
        return Some(Found { name: name.to_string(), detail: dir.to_string(), target: Target::File(what.to_string()) });
    }
    let by_name = |name: &str| score(name, what);
    let listed = found.iter().filter_map(|f| Some((by_name(&f.name)?, f.clone()))).min_by_key(|(s, _)| *s);
    let app = apps
        .iter()
        .filter_map(|a| Some((by_name(&a.name)?, Found { name: a.name.clone(), detail: "App".into(), target: Target::App(a.id.clone()) })))
        .min_by_key(|(s, _)| *s);
    listed.into_iter().chain(app).filter(|(s, _)| *s <= 20).min_by_key(|(s, _)| *s).map(|(_, f)| f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> Found {
        Found { name: name.into(), detail: "App".into(), target: Target::App(format!("{name}.id")) }
    }

    #[test]
    fn the_question_names_what_was_found() {
        let found = [app("PowerToys"), Found { name: "a.txt".into(), detail: "x".into(), target: Target::File("C:\\x\\a.txt".into()) }];
        let q = with_context("power toys", &found);
        assert!(q.starts_with("power toys\n"));
        assert!(q.contains("1. PowerToys (aplikasi)"));
        assert!(q.contains("2. a.txt (file, C:\\x\\a.txt)"));
        assert!(q.contains("OPEN!:"));
        assert!(with_context("zzz", &[]).contains("tidak menemukan"));
    }

    #[test]
    fn only_apps_settings_and_files_are_named() {
        let web = Found { name: "web".into(), detail: String::new(), target: Target::Web("x".into()) };
        let ask = Found { name: "ask".into(), detail: String::new(), target: Target::Ask("x".into()) };
        assert_eq!(worth_naming(&[web, app("A"), ask]), [app("A")]);
    }

    #[test]
    fn open_lines_become_rows_and_the_rest_stays_words() {
        let found = [app("PowerToys"), app("PowerShell")];
        let p = picks("Maksudnya PowerToys.\nOPEN: 1\n\u{2022} OPEN: 2\nOPEN: 9", &found, &[]);
        assert_eq!(p.text, "Maksudnya PowerToys.");
        assert_eq!(p.rows, [app("PowerToys"), app("PowerShell")]);
        assert_eq!(p.now, None);
    }

    #[test]
    fn one_sure_pick_opens_at_once() {
        let found = [app("PowerToys")];
        let p = picks("open!: 1\nMembuka PowerToys.", &found, &[]);
        assert_eq!(p.now, Some(app("PowerToys")));
        assert_eq!(p.text, "Membuka PowerToys.");
        // Sure of one among others: a click decides.
        let two = picks("OPEN!: 1\nOPEN: 2", &[app("A b"), app("C d")], &[]);
        assert_eq!(two.now, None);
    }

    #[test]
    fn a_name_or_a_path_is_found_too() {
        let apps = [AppItem { name: "PowerToys".into(), id: "pt".into() }];
        let p = picks("OPEN: \"PowerToys\"", &[], &apps);
        assert_eq!(p.rows[0].target, Target::App("pt".into()));
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let p = picks(&format!("OPEN: {windir}\\notepad.exe"), &[], &[]);
        assert_eq!(p.rows.len(), 1);
        assert!(matches!(&p.rows[0].target, Target::File(_)));
        // What isn't there is left out.
        assert!(picks("OPEN: C:\\nope\\missing.docx\nOPEN: Nothing Like It", &[], &apps).rows.is_empty());
    }
}
