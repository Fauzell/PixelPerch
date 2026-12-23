//! How often and how lately each result was opened from Search, and what was
//! typed before it was picked: results used often or lately come first, and
//! what was typed before finds the same result again (owner's fork).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Target;
use crate::kept;
use crate::log;

/// Results remembered at most; the least used go first.
const MOST: usize = 400;
/// What was typed before a result, kept for each.
const TYPED: usize = 6;
const DAY: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Use {
    count: u32,
    /// When last opened, in seconds since 1970.
    last: u64,
    /// What was typed before it was opened, in small letters, the last first.
    typed: Vec<String>,
}

impl Use {
    /// Uses weighed by how long ago: Firefox's "frecency", roughly.
    fn frecency(&self, now: u64) -> u32 {
        let age = now.saturating_sub(self.last) / DAY;
        let weight = match age {
            0..=4 => 100,
            5..=14 => 70,
            15..=31 => 50,
            32..=90 => 30,
            _ => 10,
        };
        self.count.min(1000) * weight
    }
}

#[derive(Default)]
pub struct Uses {
    map: HashMap<String, Use>,
    file: Option<PathBuf>,
}

/// What a result is remembered by; `None` for those that aren't (answers,
/// windows, the web, Hermes).
fn key(t: &Target) -> Option<String> {
    Some(match t {
        Target::App(id) => format!("app:{id}"),
        Target::Page(address) => format!("page:{address}"),
        Target::File(path) => format!("file:{path}"),
        Target::Strip(words) => format!("strip:{}", words.to_lowercase()),
        _ => return None,
    })
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Uses {
    /// A missing or unreadable file is no uses yet.
    pub fn load(file: PathBuf) -> Uses {
        let map = kept::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Uses { map, file: Some(file) }
    }

    pub fn is_loaded(&self) -> bool {
        self.file.is_some()
    }

    /// `t` was opened after `typed` was typed.
    pub fn used(&mut self, t: &Target, typed: &str) {
        self.used_at(t, typed, now());
        if let Some(file) = &self.file
            && let Err(e) = save(&self.map, file)
        {
            log::debug(&format!("keeping what Search opened failed: {e}"));
        }
    }

    fn used_at(&mut self, t: &Target, typed: &str, now: u64) {
        let Some(key) = key(t) else { return };
        let u = self.map.entry(key).or_default();
        u.count = u.count.saturating_add(1);
        u.last = now;
        let typed = typed.trim().to_lowercase();
        if !typed.is_empty() {
            u.typed.retain(|w| *w != typed);
            u.typed.insert(0, typed);
            u.typed.truncate(TYPED);
        }
        if self.map.len() > MOST {
            let least = self.map.iter().min_by_key(|(_, u)| (u.frecency(now), u.last)).map(|(k, _)| k.clone());
            if let Some(k) = least {
                self.map.remove(&k);
            }
        }
    }

    /// How much better `t` stands for `typed`: a little for being used
    /// often and lately, more when it was picked after the same words.
    pub fn bonus(&self, t: &Target, typed: &str) -> u32 {
        self.bonus_at(t, typed, now())
    }

    fn bonus_at(&self, t: &Target, typed: &str, now: u64) -> u32 {
        let Some(u) = key(t).and_then(|k| self.map.get(&k)) else { return 0 };
        let often = match u.frecency(now) {
            1000.. => 12,
            500.. => 10,
            200.. => 8,
            100.. => 6,
            50.. => 4,
            1.. => 2,
            0 => 0,
        };
        let typed = typed.trim().to_lowercase();
        // "ch" after "chrome" was typed and Chrome picked; "chro" after "ch".
        let learned = u
            .typed
            .iter()
            .map(|w| {
                if *w == typed {
                    18
                } else if w.starts_with(&typed) {
                    12
                } else if typed.starts_with(w.as_str()) {
                    8
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0);
        often + learned
    }

    /// Files opened before, the most used first: found by name even when the
    /// index has them not (or isn't there).
    pub fn files(&self) -> Vec<String> {
        let now = now();
        let mut files: Vec<(&String, u32)> = self.map.iter().filter(|(k, _)| k.starts_with("file:")).map(|(k, u)| (k, u.frecency(now))).collect();
        files.sort_by(|a, b| b.1.cmp(&a.1));
        files.into_iter().map(|(k, _)| k["file:".len()..].to_string()).collect()
    }
}

fn save(map: &HashMap<String, Use>, file: &Path) -> std::io::Result<()> {
    let json = serde_json::to_vec(map).map_err(std::io::Error::other)?;
    kept::write(file, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn app(id: &str) -> Target {
        Target::App(id.into())
    }

    #[test]
    fn what_was_picked_after_the_same_words_stands_best() {
        let mut u = Uses::default();
        u.used_at(&app("chrome"), "ch", NOW);
        // Once today: 100 "frecency", worth 6.
        assert_eq!(u.bonus_at(&app("chrome"), "ch", NOW), 6 + 18);
        assert_eq!(u.bonus_at(&app("chrome"), "c", NOW), 6 + 12, "typed less than before");
        assert_eq!(u.bonus_at(&app("chrome"), "chr", NOW), 6 + 8, "typed more than before");
        assert_eq!(u.bonus_at(&app("chrome"), "word", NOW), 6, "only for being used");
        assert_eq!(u.bonus_at(&app("edge"), "ch", NOW), 0);
    }

    #[test]
    fn use_long_ago_counts_less_than_use_lately() {
        let mut u = Uses::default();
        for _ in 0..20 {
            u.used_at(&app("old"), "", NOW - 200 * DAY);
            u.used_at(&app("new"), "", NOW);
        }
        assert!(u.bonus_at(&app("new"), "x", NOW) > u.bonus_at(&app("old"), "x", NOW));
    }

    #[test]
    fn answers_and_windows_are_not_remembered_and_the_list_has_an_end() {
        let mut u = Uses::default();
        u.used_at(&Target::Answer("42".into()), "6*7", NOW);
        u.used_at(&Target::Window(7), "", NOW);
        assert!(u.map.is_empty());
        for i in 0..MOST + 5 {
            u.used_at(&app(&i.to_string()), "", NOW + i as u64);
        }
        assert_eq!(u.map.len(), MOST);
        assert!(!u.map.contains_key("app:0"), "the least used went first");
    }

    #[test]
    fn files_opened_before_are_listed_most_used_first() {
        let mut u = Uses::default();
        u.used_at(&Target::File(r"C:\a\Budget.xlsx".into()), "budget", NOW);
        for _ in 0..3 {
            u.used_at(&Target::File(r"C:\a\Plan.docx".into()), "plan", NOW);
        }
        u.used_at(&app("x"), "", NOW);
        assert_eq!(u.files(), [r"C:\a\Plan.docx", r"C:\a\Budget.xlsx"]);
    }
}
