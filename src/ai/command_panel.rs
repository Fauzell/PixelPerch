//! The AI tab's first screen: type a short command, get an alarm, a file
//! search or a timed shutdown. The old assistant tiles are behind "Links".

use chrono::TimeZone;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_ESCAPE, VK_RETURN, VK_SHIFT};

use super::CmdAction;
use super::commands::{self, Intent};
use super::find;
use crate::config::{Rgba, data_dir};
use crate::controls::system;
use crate::events::{AppEvent, EventSender};
use crate::kept;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::search::{AppItem, Found};
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::ui::textbox::TextBox;

const PAD: f32 = 12.0;
const HEADER_H: f32 = 22.0;
const LINE_H: f32 = 16.0;
const FONT: f32 = 12.0;
/// The talk's bubbles: corner, inner padding, and the space between two.
const BUBBLE_R: f32 = 12.0;
const BUBBLE_PAD: f32 = 10.0;
const BUBBLE_PAD_Y: f32 = 5.0;
const BUBBLE_GAP: f32 = 6.0;
/// Room for a file's icon in front of its name.
const FILE_ICON_W: f32 = 18.0;

/// One entry of the talk as drawn.
struct Bubble {
    lines: Vec<String>,
    w: f32,
    h: f32,
    right: bool,
    fill: Option<Rgba>,
    style: TextStyle,
    file: Option<PathBuf>,
    pick: Option<Found>,
    /// The moving dots and what Hermes is at.
    thinking: bool,
}

/// Room the three moving dots take before the words.
const DOTS_W: f32 = 34.0;
/// One turn of the moving dots.
const PULSE_MS: f32 = 1100.0;

/// 0 to 1 and back, once a `PULSE_MS`, `lag` of a turn behind.
pub fn pulse(lag: f32) -> f32 {
    // The remainder in whole milliseconds first: today's time in an f32 is
    // two minutes coarse, which held the dots still.
    let t = (now_ms() % PULSE_MS as u128) as f32 / PULSE_MS - lag;
    0.5 - 0.5 * (t * std::f32::consts::TAU).cos()
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}
const INPUT_H: f32 = 32.0;
/// The field grows with what is typed, up to this many lines; more scroll.
const INPUT_LINES: usize = 3;
/// How far bubbles fade at an edge they are scrolled under.
const EDGE_FADE: f32 = 18.0;
const WHEEL_STEP: f32 = 34.0;
/// How often a session Hermes is working on is read again while it shows.
const HISTORY_LIVE: Duration = Duration::from_millis(2500);
/// How many questions and answers of a topic the talk shows when it goes on with it.
const TOPIC_ENTRIES: usize = 40;
/// How much of a topic's last question and answer goes to Hermes with the next one.
const TOPIC_CHARS: usize = 600;

/// What Hermes is told of the History topic a question goes on with, in the
/// Island's context (the History reads its first line back).
fn topic_block(t: &super::history::Thread) -> String {
    let cut = |s: &str| -> String {
        let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
        if one.chars().count() <= TOPIC_CHARS { one } else { format!("{}\u{2026}", one.chars().take(TOPIC_CHARS).collect::<String>()) }
    };
    let mut out = format!(
        "{}{}\nIni melanjutkan topik \u{201C}{}\u{201D} dari History.\nPertanyaan terakhir di topik itu: \u{201C}{}\u{201D}\nJawaban terakhir Hermes di topik itu: \u{201C}{}\u{201D}\n",
        super::history::TOPIC_LINE,
        t.key,
        t.title,
        cut(&t.last_asked),
        cut(&t.last_said)
    );
    if super::hermes::current_session().as_deref() != Some(t.session.as_str()) {
        out.push_str(&format!("Topik itu dibahas di sesi Hermes {}; cari di riwayat sesi bila perlu detailnya.\n", t.session));
    }
    out
}
const DANGER: Rgba = Rgba(0xFF, 0x6B, 0x62, 0xFF);

const HELP: &str = "Try: alarm 7 pagi \u{00B7} cari file laporan \u{00B7} shutdown 10 minutes \u{00B7} batal to cancel \u{00B7} anything else goes to Hermes (or start with ?) \u{00B7} /baru for a new talk";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Commands,
    /// What Hermes has done: its sessions, or one session's steps.
    History,
}

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    User(String),
    Info(String),
    Error(String),
    File(PathBuf),
    /// Hermes Agent's answer, on as many lines as it takes.
    Answer(String),
    /// Something Hermes named, to open with a click.
    Pick(Found),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    User,
    Info,
    Error,
    File,
}

struct Line {
    text: String,
    style: Style,
    file: Option<PathBuf>,
}

struct Armed {
    what: String,
    when: String,
    at: Instant,
    cancel: Arc<AtomicBool>,
}

struct Shutdown {
    deadline: Instant,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedAlarm {
    what: String,
    at: i64,
}

fn alarm_file() -> PathBuf {
    data_dir().join("alarm.json")
}

fn faint(c: Rgba, a: u8) -> Rgba {
    Rgba(c.0, c.1, c.2, a)
}

fn fmt_countdown(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{:02}:{:02}", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

fn fmt_duration(seconds: u64) -> String {
    if seconds >= 3600 && seconds % 3600 == 0 {
        format!("{}h", seconds / 3600)
    } else if seconds >= 60 && seconds % 60 == 0 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

pub struct CommandPanel {
    mode: Mode,
    input: TextBox,
    entries: Vec<Entry>,
    scroll: f32,
    follow: bool,
    alarm: Option<Armed>,
    alarm_loaded: bool,
    shutdown: Option<Shutdown>,
    find_query: String,
    find_id: u64,
    /// The newest prompt asked of Hermes, and how many are still out.
    hermes_id: u64,
    asking: usize,
    list_rect: RectF,
    over_list: bool,
    tx: EventSender,
    /// In the Search tab, with a way back to its results.
    back: bool,
    /// The apps there are, to find what Hermes names.
    apps: Vec<AppItem>,
    /// What this PC found for the last question to Hermes.
    named: Vec<Found>,
    /// While Hermes works: what it is at, its answer so far, and since when.
    step: String,
    live: String,
    since: Option<Instant>,
    /// The History view: what was read, what is wanted (a session's steps,
    /// or the list), and how it scrolls.
    history: Option<super::history::History>,
    history_want: Option<String>,
    history_title: String,
    history_loading: bool,
    history_at: Option<Instant>,
    history_scroll: f32,
    history_follow: bool,
    history_rect: RectF,
    history_end: f32,
    over_history: bool,
    /// The History topic the talk goes on with, if one was picked.
    thread: Option<super::history::Thread>,
}

impl CommandPanel {
    pub fn new(tx: EventSender) -> Self {
        let mut panel = Self {
            mode: Mode::Commands,
            input: TextBox::default(),
            entries: Vec::new(),
            scroll: 0.0,
            follow: true,
            alarm: None,
            alarm_loaded: false,
            shutdown: None,
            find_query: String::new(),
            find_id: 0,
            hermes_id: 0,
            asking: 0,
            list_rect: RectF {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            over_list: false,
            tx,
            back: false,
            apps: Vec::new(),
            named: Vec::new(),
            step: String::new(),
            live: String::new(),
            since: None,
            history: None,
            history_want: None,
            history_title: String::new(),
            history_loading: false,
            history_at: None,
            history_scroll: 0.0,
            history_follow: false,
            history_rect: RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
            history_end: 0.0,
            over_history: false,
            thread: None,
        };
        panel.load_alarm();
        panel
    }

    fn load_alarm(&mut self) {
        if self.alarm_loaded {
            return;
        }
        self.alarm_loaded = true;
        let saved: Option<SavedAlarm> = kept::load(&alarm_file());
        match saved {
            Some(a) if a.at > crate::calendar::remind::now() => {
                let when = Self::local_at(a.at)
                    .map(|t| Self::when_text(&t))
                    .unwrap_or_default();
                self.arm(a.what, a.at, when);
            }
            Some(a) => {
                let _ = kept::save(&alarm_file(), &Option::<SavedAlarm>::None);
                self.push(Entry::Info(format!("Alarm {} was missed.", a.what)));
            }
            None => {}
        }
    }

    /// The talk as part of the Search tab, with a way back to its results.
    pub fn in_search(mut self) -> Self {
        self.back = true;
        self
    }

    pub fn set_apps(&mut self, apps: Vec<AppItem>) {
        self.apps = apps;
    }

    /// Hermes is still at it.
    pub fn busy(&self) -> bool {
        self.asking > 0
    }

    /// The last thing asked in the talk, when there is a talk to go back to.
    pub fn last_asked(&self) -> Option<&str> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::User(t) => Some(t.as_str()),
            _ => None,
        })
    }

    /// Hermes' last answer, for a popup while the island is closed.
    pub fn last_answer(&self) -> Option<&str> {
        self.entries.iter().rev().find_map(|e| match e {
            Entry::Answer(t) => Some(t.as_str()),
            _ => None,
        })
    }

    /// Back to the talk from Search, asking nothing new.
    pub fn resume(&mut self, ctx: &Ctx) {
        self.mode = Mode::Commands;
        self.follow = true;
        self.input.keys.focus(ctx.hwnd);
    }

    /// What Hermes is at, for the closed island.
    pub fn status(&self) -> Option<String> {
        self.busy().then(|| format!("Hermes \u{00B7} {}", self.step.split(" \u{00B7} ").next().unwrap_or("Thinking")))
    }

    /// Asked from the Search field: `found` is what this PC found for it.
    pub fn submit_from_search(&mut self, text: String, found: Vec<Found>, ctx: &Ctx) {
        self.mode = Mode::Commands;
        self.input.keys.focus(ctx.hwnd);
        self.submit(text, found);
    }

    fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() > 300 {
            let drop = self.entries.len() - 300;
            self.entries.drain(0..drop);
        }
        self.follow = true;
    }

    fn local_at(at: i64) -> Option<chrono::DateTime<chrono::Local>> {
        let base = chrono::Local.timestamp_opt(0, 0).single()?;
        Some(base + chrono::Duration::minutes(at))
    }

    fn when_text(target: &chrono::DateTime<chrono::Local>) -> String {
        let now = chrono::Local::now();
        if target.date_naive() == now.date_naive() {
            target.format("%H:%M").to_string()
        } else {
            format!("{} ({})", target.format("%H:%M"), target.format("%d %b"))
        }
    }

    fn arm(&mut self, what: String, at: i64, when: String) {
        let Some(target) = Self::local_at(at) else {
            return;
        };
        let Ok(dur) = (target - chrono::Local::now()).to_std() else {
            return;
        };
        if dur.is_zero() {
            return;
        }
        let at_inst = Instant::now() + dur;
        if let Some(old) = self.alarm.take() {
            old.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_watch = Arc::clone(&cancel);
        let tx = self.tx.clone();
        let what_what = what.clone();
        let when_what = when.clone();
        std::thread::spawn(move || {
            while Instant::now() < at_inst {
                if cancel_watch.load(Ordering::Relaxed) {
                    return;
                }
                let left = at_inst.saturating_duration_since(Instant::now());
                std::thread::sleep(left.min(Duration::from_millis(200)));
            }
            if !cancel_watch.load(Ordering::Relaxed) {
                tx.send(AppEvent::AlarmFired {
                    what: what_what,
                    when: when_what,
                });
            }
        });
        self.alarm = Some(Armed {
            what,
            when,
            at: at_inst,
            cancel,
        });
    }

    fn set_alarm(&mut self, what: String, at: i64) {
        let Some(target) = Self::local_at(at) else {
            self.push(Entry::Error("That time could not be read.".into()));
            return;
        };
        if target <= chrono::Local::now() {
            self.push(Entry::Error("That time has already passed.".into()));
            return;
        }
        let when = Self::when_text(&target);
        self.arm(what.clone(), at, when.clone());
        let _ = kept::save(
            &alarm_file(),
            &SavedAlarm {
                what: what.clone(),
                at,
            },
        );
        self.push(Entry::Info(format!("Alarm set for {when}: {what}.")));
    }

    fn cancel_alarm(&mut self) {
        match self.alarm.take() {
            Some(a) => {
                a.cancel.store(true, Ordering::Relaxed);
                let _ = kept::save(&alarm_file(), &Option::<SavedAlarm>::None);
                self.push(Entry::Info("Alarm canceled.".into()));
            }
            None => self.push(Entry::Info("No alarm is set.".into())),
        }
    }

    fn start_shutdown(&mut self, seconds: u64) {
        let flag = seconds.to_string();
        let ok = Command::new("shutdown")
            .args(["/s", "/t", flag.as_str()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            self.shutdown = Some(Shutdown {
                deadline: Instant::now() + Duration::from_secs(seconds),
            });
            self.push(Entry::Info(format!(
                "Shutdown scheduled in {}. Say \"batal\" to cancel.",
                fmt_duration(seconds)
            )));
        } else {
            self.push(Entry::Error(
                "Could not start shutdown (need permission, or it already ran?).".into(),
            ));
        }
    }

    fn cancel_shutdown(&mut self) {
        let ok = Command::new("shutdown")
            .arg("/a")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            self.shutdown = None;
            self.push(Entry::Info("Shutdown canceled.".into()));
        } else {
            self.push(Entry::Error(
                "Could not cancel it (maybe it already started?).".into(),
            ));
        }
    }

    /// Opens what Hermes named; the island closes for it.
    fn launch(&mut self, f: &Found, ctx: &Ctx) {
        if crate::search::panel::open_found(f) {
            self.push(Entry::Info(format!("Opened {}", f.name)));
            ctx.tx.send(AppEvent::CloseIsland);
        } else {
            self.push(Entry::Error(format!("{} couldn't be opened.", f.name)));
        }
    }

    fn cancel_any(&mut self) {
        if self.shutdown.is_some() {
            self.cancel_shutdown();
        } else if self.alarm.is_some() {
            self.cancel_alarm();
        } else {
            self.push(Entry::Info("Nothing to cancel.".into()));
        }
    }

    fn start_find(&mut self, query: String) {
        self.find_id += 1;
        let search_id = self.find_id;
        self.find_query = query.clone();
        self.push(Entry::Info(format!(
            "Searching for \u{201C}{query}\u{201D}\u{2026}"
        )));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let results = find::search(&query, 6);
            tx.send(AppEvent::FindResults {
                query,
                search_id,
                results,
            });
        });
    }

    fn ask_hermes(&mut self, prompt: String, found: Vec<Found>) {
        if prompt.is_empty() {
            self.push(Entry::Error("Ask Hermes something after the ?.".into()));
            return;
        }
        // Without results from Search, the apps whose names come near.
        let found = if found.is_empty() { super::picks::worth_naming(&crate::search::rank(&self.apps, &[], &prompt)) } else { found };
        self.hermes_id += 1;
        self.asking += 1;
        self.push(Entry::Info("Hermes is thinking\u{2026}".into()));
        self.step = "Thinking".into();
        self.live.clear();
        self.since = Some(Instant::now());
        let mut question = super::picks::with_context(&prompt, &found);
        if let Some(t) = self.thread.as_mut() {
            question.push_str(&topic_block(t));
            t.last_asked = prompt.clone();
        }
        self.named = found;
        super::hermes::ask(question, self.hermes_id, self.tx.clone());
    }

    fn send(&mut self) {
        let text = self.input.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.set("");
        self.submit(text, Vec::new());
    }

    fn submit(&mut self, text: String, found: Vec<Found>) {
        if commands::new_talk(&text) && super::hermes::exe().is_some() {
            super::hermes::forget();
            self.entries.clear();
            self.thread = None;
            self.push(Entry::Info("New talk with Hermes. The last one stays in Hermes' history.".into()));
            return;
        }
        self.push(Entry::User(text.clone()));
        if let Some(prompt) = commands::for_hermes(&text) {
            return self.ask_hermes(prompt.to_string(), found);
        }
        if !commands::understood(&text) && super::hermes::exe().is_some() {
            return self.ask_hermes(text, found);
        }
        self.command(&text);
    }

    /// The tab's own commands: alarm, shutdown, find, cancel, help.
    fn command(&mut self, text: &str) {
        match commands::parse(text, crate::calendar::remind::now()) {
            Ok(Intent::Alarm { what, at }) => self.set_alarm(what, at),
            Ok(Intent::Shutdown { seconds }) => self.start_shutdown(seconds),
            Ok(Intent::Find { query }) => self.start_find(query),
            Ok(Intent::Cancel) => self.cancel_any(),
            Ok(Intent::CancelShutdown) => self.cancel_shutdown(),
            Ok(Intent::CancelAlarm) => self.cancel_alarm(),
            Ok(Intent::Help) => self.push(Entry::Info(HELP.into())),
            Err(err) => self.push(Entry::Error(err)),
        }
    }

    /// Carries out what Hermes said to do (owner's fork).
    fn act(&mut self, a: super::act::Act, ctx: &Ctx) {
        use super::act::{Act, Media, press};
        match a {
            Act::Strip(words) => {
                crate::search::strip::send(&words);
                self.push(Entry::Info(format!("Done: {}", words.trim_start_matches("ctl "))));
            }
            Act::Music(m) => {
                press(m);
                let what = match m {
                    Media::PlayPause => "Play/pause",
                    Media::Next => "Next track",
                    Media::Prev => "Previous track",
                };
                self.push(Entry::Info(what.into()));
            }
            Act::Todo(text) => {
                self.tx.send(AppEvent::Jot { note: false, text: text.clone() });
                self.push(Entry::Info(format!("Task added: {text}")));
            }
            Act::Note(text) => {
                self.tx.send(AppEvent::Jot { note: true, text: text.clone() });
                self.push(Entry::Info("Note written.".into()));
            }
            Act::Copy(text) => match crate::clipboard::watch::write(ctx.hwnd, crate::clipboard::watch::Payload::Text(&text)) {
                Ok(()) => self.push(Entry::Info("Copied.".into())),
                Err(_) => self.push(Entry::Error("The clipboard was busy.".into())),
            },
            Act::Web(words) => {
                system::open(&format!("https://www.google.com/search?q={}", crate::net::url_encode(&words)));
                self.push(Entry::Info(format!("Searching the web for \u{201C}{words}\u{201D}")));
            }
            Act::Command(words) => self.command(&words),
        }
    }

    fn lines(&self) -> Vec<Line> {
        self.entries
            .iter()
            .flat_map(|e| match e {
                Entry::Answer(t) => t
                    .lines()
                    .map(|l| Line {
                        text: l.to_string(),
                        style: Style::Info,
                        file: None,
                    })
                    .collect::<Vec<_>>(),
                _ => vec![self.line(e)],
            })
            .collect()
    }

    /// Words in rows no wider than `max`; a word longer than that is cut.
    fn wrap(&self, p: &Painter, text: &str, style: &TextStyle, max: f32) -> Vec<String> {
        if text.is_empty() || p.text_width(text, style) <= max {
            return vec![text.to_string()];
        }
        let mut rows = Vec::new();
        let mut row = String::new();
        for word in text.split(' ') {
            let trial = if row.is_empty() { word.to_string() } else { format!("{row} {word}") };
            if p.text_width(&trial, style) <= max {
                row = trial;
                continue;
            }
            if !row.is_empty() {
                rows.push(std::mem::take(&mut row));
            }
            row = if p.text_width(word, style) <= max { word.to_string() } else { self.truncate(p, word, style, max) };
        }
        if !row.is_empty() {
            rows.push(row);
        }
        rows
    }

    fn line(&self, e: &Entry) -> Line {
        match e {
                Entry::User(t) => Line {
                    text: format!("> {t}"),
                    style: Style::User,
                    file: None,
                },
                Entry::Info(t) => Line {
                    text: t.clone(),
                    style: Style::Info,
                    file: None,
                },
                Entry::Error(t) => Line {
                    text: t.clone(),
                    style: Style::Error,
                    file: None,
                },
                Entry::File(p) => Line {
                    text: p.display().to_string(),
                    style: Style::File,
                    file: Some(p.clone()),
                },
                Entry::Answer(t) => Line {
                    text: t.clone(),
                    style: Style::Info,
                    file: None,
                },
                Entry::Pick(f) => Line {
                    text: f.name.clone(),
                    style: Style::File,
                    file: None,
                },
        }
    }

    fn truncate(&self, p: &Painter, text: &str, style: &TextStyle, max: f32) -> String {
        if p.text_width(text, style) <= max {
            return text.to_string();
        }
        let mut out = String::new();
        for c in text.chars() {
            let trial = format!("{out}{c}");
            if p.text_width(&trial, style) > max {
                break;
            }
            out.push(c);
        }
        if out.is_empty() {
            String::new()
        } else {
            out.push('\u{2026}');
            out
        }
    }

    fn color(&self, theme: &crate::config::Theme, style: Style) -> Rgba {
        match style {
            Style::User => theme.accent,
            Style::Error => DANGER,
            Style::File => theme.subtext,
            Style::Info => theme.text,
        }
    }

    fn draw_commands(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let hermes = super::hermes::exe().is_some();
        let left = area.x + PAD;
        let width = area.w - 2.0 * PAD;

        // Header: who answers, and the way to the old assistant tiles.
        let mut head = RectF { x: left, y: area.y + 2.0, w: width, h: HEADER_H };
        if self.back {
            // Back to the Search results.
            let b = RectF { x: head.x - 4.0, y: head.y, w: 24.0, h: HEADER_H };
            p.icon('\u{E76B}', b, 11.0, theme.text);
            hits.push(HitRegion { rect: b, action: Action::Cmd(CmdAction::Back), drag: false });
            head = RectF { x: head.x + 22.0, w: head.w - 22.0, ..head };
        }
        let dot = RectF { x: head.x, y: head.y + (HEADER_H - 7.0) / 2.0, w: 7.0, h: 7.0 };
        let live = if self.asking > 0 { faint(theme.accent, (0x70 as f32 + 0x8F as f32 * pulse(0.0)) as u8) } else { faint(theme.text, if hermes { 0x99 } else { 0x40 }) };
        p.round_rect(dot, 3.5, live);
        let title = match (&self.thread, hermes) {
            (Some(t), true) => format!("Hermes \u{00B7} {}", t.title),
            (None, true) => "Hermes".to_string(),
            _ => "Commands".to_string(),
        };
        let tst = TextStyle { size: 12.5, weight: 600, color: theme.text, ..TextStyle::default() };
        let title = self.truncate(p, &title, &tst, (head.w - 13.0 - 62.0 - 10.0).max(40.0));
        p.text(&title, RectF { x: head.x + 13.0, y: head.y, w: head.w - 13.0 - 72.0, h: HEADER_H }, &tst);
        // What Hermes has done: its sessions and the topics talked over.
        if hermes {
            let link = RectF { x: head.x + head.w - 62.0, y: head.y + 1.0, w: 62.0, h: HEADER_H - 2.0 };
            p.round_rect(link, link.h / 2.0, faint(theme.text, 0x18));
            p.text(
                "History",
                link,
                &TextStyle { size: 10.5, weight: 600, color: theme.subtext, align: Align::Center, ..TextStyle::default() },
            );
            hits.push(HitRegion { rect: link, action: Action::Cmd(CmdAction::ModeHistory), drag: false });
        }

        // A running shutdown or alarm stays in sight above the talk.
        let banner: Option<(String, bool)> = if let Some(s) = &self.shutdown {
            let left_t = s.deadline.saturating_duration_since(Instant::now());
            Some((format!("Shutdown in {} \u{2014} say \"batal\" to cancel.", fmt_countdown(left_t)), true))
        } else {
            self.alarm.as_ref().map(|a| (format!("Alarm: {} at {}", a.what, a.when), false))
        };
        let mut top = head.y + HEADER_H + 6.0;
        if let Some((text, danger)) = banner {
            let r = RectF { x: left, y: top, w: width, h: 20.0 };
            p.round_rect(r, 10.0, faint(if danger { DANGER } else { theme.accent }, 0x26));
            let st = TextStyle { size: 10.5, weight: 600, color: if danger { DANGER } else { theme.text }, ..TextStyle::default() };
            let text = self.truncate(p, &text, &st, r.w - 20.0);
            p.text(&text, RectF { x: r.x + 10.0, y: r.y, w: r.w - 20.0, h: r.h }, &st);
            top += 26.0;
        }

        // The field at the bottom: a pill, and a round button beside it. It
        // grows upward with each line typed or wrapped, up to INPUT_LINES.
        let line = FONT * 1.4;
        let pill_w = width - INPUT_H - 8.0;
        let rows = self.input.lines_at(p, pill_w - 28.0, FONT).min(INPUT_LINES);
        let pill_h = INPUT_H + (rows - 1) as f32 * line;
        let input_y = area.y + area.h - pill_h - 6.0;
        let pill = RectF { x: left, y: input_y, w: pill_w, h: pill_h };
        p.round_rect(pill, INPUT_H / 2.0, faint(theme.text, if self.input.keys.active() { 0x22 } else { 0x16 }));
        let hint = if self.asking > 0 {
            "Hermes is thinking\u{2026}"
        } else if hermes {
            "Ask Hermes or type a command\u{2026}"
        } else {
            "Type a command\u{2026}"
        };
        // The lines in the middle of the pill: the words sit where the eye
        // expects them, not at its top.
        let field = RectF { x: pill.x + 14.0, y: pill.y + (INPUT_H - line) / 2.0, w: pill.w - 28.0, h: rows as f32 * line };
        self.input.draw(p, field, hint, FONT);
        // The button stays by the last line.
        let btn = RectF { x: pill.x + pill.w + 8.0, y: pill.y + pill.h - INPUT_H, w: INPUT_H, h: INPUT_H };
        let (glyph, action, fill) = if self.shutdown.is_some() {
            ('\u{E711}', CmdAction::CancelShutdown, DANGER)
        } else if self.alarm.is_some() && self.input.text().trim().is_empty() {
            ('\u{E711}', CmdAction::CancelAlarm, faint(theme.text, 0x40))
        } else {
            ('\u{E724}', CmdAction::Send, theme.accent)
        };
        p.round_rect(btn, INPUT_H / 2.0, fill);
        p.icon(glyph, btn, 13.0, Rgba(0xFF, 0xFF, 0xFF, 0xFF));
        hits.push(HitRegion { rect: btn, action: Action::Cmd(action), drag: false });

        // The talk: the user's lines on the right, answers on the left.
        self.list_rect = RectF { x: left, y: top, w: width, h: (input_y - 8.0 - top).max(LINE_H) };
        let list = self.list_rect;
        if self.entries.is_empty() && self.asking == 0 {
            let st = TextStyle { size: FONT, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
            let lines = if hermes {
                ["Ask Hermes anything. It remembers this talk; /baru starts a new one.", "alarm 7 pagi  \u{00B7}  cari file laporan  \u{00B7}  shutdown 10 menit"]
            } else {
                ["Try a command:", "alarm 7 pagi  \u{00B7}  cari file laporan  \u{00B7}  shutdown 10 menit"]
            };
            let mid = list.y + list.h / 2.0 - LINE_H;
            for (i, l) in lines.iter().enumerate() {
                p.text(l, RectF { x: list.x, y: mid + i as f32 * (LINE_H + 4.0), w: list.w, h: LINE_H + 2.0 }, &st);
            }
            return;
        }
        let bubbles = self.bubbles(p, &theme, list.w);
        let total: f32 = bubbles.iter().map(|b| b.h + BUBBLE_GAP).sum();
        let max = (total - list.h).max(0.0);
        if self.follow {
            self.scroll = max;
        }
        self.scroll = self.scroll.clamp(0.0, max);
        // Bubbles scrolled under the header or toward the field fade there
        // instead of being cut off.
        let (fade_top, fade_bottom) = (if self.scroll > 0.5 { EDGE_FADE } else { 0.0 }, if self.scroll < max - 0.5 { EDGE_FADE } else { 0.0 });
        p.push_fade(list, fade_top, fade_bottom);
        let mut y = list.y - self.scroll;
        for b in &bubbles {
            if y + b.h >= list.y && y <= list.y + list.h {
                let x = if b.right { list.x + list.w - b.w } else { list.x };
                let r = RectF { x, y, w: b.w, h: b.h };
                if let Some(fill) = b.fill {
                    p.round_rect(r, BUBBLE_R.min(b.h / 2.0), fill);
                }
                let pad = if b.fill.is_some() { BUBBLE_PAD } else { 0.0 };
                if b.thinking {
                    // Three dots that rise and fall in turn, then what Hermes is at.
                    for k in 0..3 {
                        let lift = pulse(k as f32 * 0.22);
                        let d = RectF { x: r.x + pad + k as f32 * 9.0, y: r.y + r.h / 2.0 - 3.0 - lift * 3.0, w: 6.0, h: 6.0 };
                        p.round_rect(d, 3.0, faint(theme.accent, (0x60 as f32 + 0x9F as f32 * lift) as u8));
                    }
                    if let Some(line) = b.lines.first() {
                        let lr = RectF { x: r.x + pad + DOTS_W, y: r.y + BUBBLE_PAD_Y, w: b.w - 2.0 * pad - DOTS_W, h: LINE_H };
                        p.text(line, lr, &b.style);
                    }
                    y += b.h + BUBBLE_GAP;
                    continue;
                }
                let icon = if b.file.is_some() || b.pick.is_some() { FILE_ICON_W } else { 0.0 };
                if b.file.is_some() {
                    p.icon('\u{E8A5}', RectF { x: r.x + pad - 2.0, y: r.y, w: 14.0, h: r.h }, 12.0, theme.subtext);
                }
                if let Some(f) = &b.pick {
                    let glyph = crate::search::panel::glyph_of(&f.target);
                    p.icon(glyph, RectF { x: r.x + pad - 2.0, y: r.y, w: 14.0, h: r.h }, 12.0, theme.accent);
                    hits.push(HitRegion { rect: r, action: Action::Cmd(CmdAction::Launch(f.clone())), drag: false });
                }
                for (i, line) in b.lines.iter().enumerate() {
                    let lr = RectF { x: r.x + pad + icon, y: r.y + BUBBLE_PAD_Y + i as f32 * LINE_H, w: b.w - 2.0 * pad - icon, h: LINE_H };
                    p.text(line, lr, &b.style);
                }
                if let Some(path) = &b.file {
                    hits.push(HitRegion { rect: r, action: Action::Cmd(CmdAction::Open(path.clone())), drag: false });
                }
            }
            y += b.h + BUBBLE_GAP;
        }
        p.pop_fade();
    }

    /// Each entry as a bubble: its rows, size and look. Files and short notes
    /// have no bubble of their own; the user's lines go right, in the accent.
    fn bubbles(&self, p: &Painter, theme: &crate::config::Theme, w: f32) -> Vec<Bubble> {
        let most = (w * 0.82).floor();
        let mut out = Vec::new();
        let thinking = self.asking > 0;
        let entries: Vec<&Entry> = self.entries.iter().collect();
        for e in entries {
            let pick = match e {
                Entry::Pick(f) => Some(f.clone()),
                _ => None,
            };
            let (text, right, fill, color, weight, file) = match e {
                Entry::Pick(f) => (f.name.clone(), false, Some(faint(theme.accent, 0x22)), theme.text, 500, None),
                Entry::User(t) => (t.clone(), true, Some(faint(theme.accent, 0x5C)), theme.text, 500, None),
                Entry::Answer(t) => (t.clone(), false, Some(faint(theme.text, 0x1E)), theme.text, 400, None),
                Entry::Info(t) if t.starts_with("Hermes is thinking") => continue,
                Entry::Info(t) => (t.clone(), false, None, theme.subtext, 400, None),
                Entry::Error(t) => (t.clone(), false, Some(faint(DANGER, 0x22)), DANGER, 500, None),
                Entry::File(path) => (
                    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string()),
                    false,
                    Some(faint(theme.text, 0x0E)),
                    theme.text,
                    400,
                    Some(path.clone()),
                ),
            };
            let style = TextStyle { size: FONT, weight, color, ..TextStyle::default() };
            let pad = if fill.is_some() { BUBBLE_PAD } else { 0.0 };
            let icon = if file.is_some() || pick.is_some() { FILE_ICON_W } else { 0.0 };
            let room = most - 2.0 * pad - icon;
            let mut lines = Vec::new();
            for l in text.lines() {
                if file.is_some() || pick.is_some() {
                    lines.push(self.truncate(p, l, &style, room));
                } else {
                    lines.extend(self.wrap(p, l, &style, room));
                }
            }
            if lines.is_empty() {
                lines.push(String::new());
            }
            let widest = lines.iter().map(|l| p.text_width(l, &style).ceil() + 1.0).fold(0.0_f32, f32::max);
            let bw = if fill.is_some() { (widest + 2.0 * pad + icon).min(most).max(28.0) } else { widest.min(w) };
            let h = lines.len() as f32 * LINE_H + 2.0 * BUBBLE_PAD_Y;
            out.push(Bubble { lines, w: bw, h, right, fill, style, file, pick, thinking: false });
        }
        if thinking {
            // The answer as it comes, then the dots and what Hermes is at.
            if !self.live.is_empty() {
                let style = TextStyle { size: FONT, color: theme.text, ..TextStyle::default() };
                let room = most - 2.0 * BUBBLE_PAD;
                let lines: Vec<String> = self.live.lines().flat_map(|l| self.wrap(p, l, &style, room)).collect();
                let widest = lines.iter().map(|l| p.text_width(l, &style).ceil() + 1.0).fold(0.0_f32, f32::max);
                let h = lines.len().max(1) as f32 * LINE_H + 2.0 * BUBBLE_PAD_Y;
                out.push(Bubble { lines, w: (widest + 2.0 * BUBBLE_PAD).min(most).max(28.0), h, right: false, fill: Some(faint(theme.text, 0x1E)), style, file: None, pick: None, thinking: false });
            }
            let secs = self.since.map_or(0, |s| s.elapsed().as_secs());
            let step = if self.step.is_empty() { "Thinking" } else { &self.step };
            let words = if secs >= 2 { format!("{step}\u{2026}  {secs}s") } else { format!("{step}\u{2026}") };
            // The words breathe a little while it works.
            let style = TextStyle { size: 11.5, weight: 500, color: faint(theme.subtext, (0xA0 as f32 + 0x5F as f32 * pulse(0.5)) as u8), ..TextStyle::default() };
            let line = self.truncate(p, &words, &style, most - 2.0 * BUBBLE_PAD - DOTS_W);
            let w = (p.text_width(&line, &style).ceil() + 2.0 * BUBBLE_PAD + DOTS_W + 2.0).min(most);
            out.push(Bubble { lines: vec![line], w, h: LINE_H + 2.0 * BUBBLE_PAD_Y, right: false, fill: Some(faint(theme.text, 0x14)), style, file: None, pick: None, thinking: true });
        }
        out
    }

    /// Reads the topics, or the steps of topic `key`, again.
    fn load_history(&mut self, want: Option<String>) {
        self.history_loading = true;
        self.history_at = Some(Instant::now());
        self.history_want = want.clone();
        match want {
            Some(key) => super::history::load_steps(key, self.busy(), self.tx.clone()),
            None => super::history::load_topics(self.busy(), self.tx.clone()),
        }
    }

    fn open_history(&mut self, want: Option<String>) {
        self.mode = Mode::History;
        self.input.keys.release();
        if want != self.history_want {
            self.history = None;
            self.history_scroll = 0.0;
        }
        self.history_follow = want.is_some();
        self.load_history(want);
    }

    /// What Hermes has done; while it works, straight to what it is doing.
    pub fn show_history(&mut self) {
        match super::hermes::current_session().filter(|_| self.asking > 0) {
            Some(id) => {
                self.history_title = self.last_asked().map_or_else(|| "Now".to_string(), str::to_string);
                self.open_history(Some(format!("now:{id}")));
            }
            None => self.open_history(None),
        }
    }

    /// The talk takes up the topic in view: its questions and answers, and
    /// what goes to Hermes next names it.
    fn continue_topic(&mut self) {
        let Some(super::history::History::Steps { moments, thread: Some(thread), .. }) = &self.history else { return };
        let mut talk: Vec<Entry> = moments
            .iter()
            .filter_map(|m| match m.kind {
                super::history::Kind::Asked if !m.full.is_empty() => Some(Entry::User(m.full.clone())),
                super::history::Kind::Said if !m.full.is_empty() => Some(Entry::Answer(m.full.clone())),
                _ => None,
            })
            .collect();
        let drop = talk.len().saturating_sub(TOPIC_ENTRIES);
        talk.drain(..drop);
        self.thread = Some(thread.clone());
        self.entries = talk;
        self.named.clear();
        self.mode = Mode::Commands;
        self.follow = true;
    }

    /// The topic in view is the one the Island is on, and Hermes is at it.
    fn watching_live(&self) -> bool {
        self.asking > 0 && self.history_want.as_deref().is_some_and(|w| w.starts_with("now:"))
    }

    fn draw_history(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let left = area.x + PAD;
        let width = area.w - 2.0 * PAD;
        let steps = self.history_want.is_some();
        if self.watching_live()
            && !self.history_loading
            && self.history_at.is_none_or(|t| t.elapsed() >= HISTORY_LIVE)
        {
            self.load_history(self.history_want.clone());
        }

        // Header: back, what this is, and on the list the way to the tiles.
        let head = RectF { x: left, y: area.y + 2.0, w: width, h: HEADER_H };
        let b = RectF { x: head.x - 4.0, y: head.y, w: 24.0, h: HEADER_H };
        p.icon('\u{E76B}', b, 11.0, theme.text);
        let back = if steps { CmdAction::HistoryBack } else { CmdAction::ModeCommands };
        hits.push(HitRegion { rect: b, action: Action::Cmd(back), drag: false });
        let title = if steps { self.history_title.clone() } else { "Hermes history".to_string() };
        let right_w = 56.0;
        let tst = TextStyle { size: 12.5, weight: 600, color: theme.text, ..TextStyle::default() };
        let title = self.truncate(p, &title, &tst, head.w - 22.0 - right_w - 8.0);
        p.text(&title, RectF { x: head.x + 22.0, y: head.y, w: head.w - 22.0 - right_w - 8.0, h: HEADER_H }, &tst);
        let side = RectF { x: head.x + head.w - right_w, y: head.y + 1.0, w: right_w, h: HEADER_H - 2.0 };
        if steps {
            // Live while Hermes works on it.
            if self.watching_live() {
                let dot = RectF { x: side.x + 8.0, y: side.y + (side.h - 7.0) / 2.0, w: 7.0, h: 7.0 };
                p.round_rect(dot, 3.5, faint(theme.accent, (0x70 as f32 + 0x8F as f32 * pulse(0.0)) as u8));
                p.text("Live", RectF { x: dot.x + 11.0, w: side.w - 19.0, ..side }, &TextStyle { size: 10.5, weight: 600, color: theme.accent, ..TextStyle::default() });
            }
        }

        let top = head.y + HEADER_H + 6.0;
        // A topic's steps end with the way to go on talking about it.
        let thread = match &self.history {
            Some(super::history::History::Steps { thread: Some(t), .. }) if steps => Some(t.title.clone()),
            _ => None,
        };
        let mut bottom = area.y + area.h - 6.0;
        if thread.is_some() {
            let bar = RectF { x: left, y: bottom - INPUT_H, w: width, h: INPUT_H };
            p.round_rect(bar, INPUT_H / 2.0, faint(theme.text, 0x16));
            p.icon('\u{E8BD}', RectF { x: bar.x + 10.0, w: 20.0, ..bar }, 12.0, theme.accent);
            p.text("Continue this topic with Hermes\u{2026}", RectF { x: bar.x + 36.0, w: bar.w - 80.0, ..bar }, &TextStyle { size: FONT, color: theme.subtext, ..TextStyle::default() });
            let go = RectF { x: bar.x + bar.w - INPUT_H, w: INPUT_H, ..bar };
            p.round_rect(go, INPUT_H / 2.0, theme.accent);
            p.icon('\u{E72A}', go, 12.0, Rgba(0xFF, 0xFF, 0xFF, 0xFF));
            hits.push(HitRegion { rect: bar, action: Action::Cmd(CmdAction::HistoryContinue), drag: false });
            bottom = bar.y - 8.0;
        }
        self.history_rect = RectF { x: left, y: top, w: width, h: (bottom - top).max(LINE_H) };
        let list = self.history_rect;
        let quiet = TextStyle { size: FONT, color: theme.subtext, align: Align::Center, ..TextStyle::default() };
        let middle = RectF { x: list.x, y: list.y + list.h / 2.0 - LINE_H, w: list.w, h: LINE_H + 2.0 };
        let Some(history) = &self.history else {
            p.text(if self.history_loading { "Reading Hermes' history\u{2026}" } else { "" }, middle, &quiet);
            return;
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        // Each row: its height, then how to draw it.
        let mut rows: Vec<HistoryRow> = Vec::new();
        match history {
            super::history::History::Failed(why) => {
                p.text(why, middle, &TextStyle { color: DANGER, ..quiet });
                return;
            }
            super::history::History::Topics(list_t) if list_t.is_empty() => {
                p.text("Nothing worked on yet. Commands and quick questions aren't kept here.", middle, &quiet);
                return;
            }
            super::history::History::Steps { moments, .. } if moments.is_empty() => {
                p.text("Nothing done on this topic yet.", middle, &quiet);
                return;
            }
            super::history::History::Topics(list_t) => {
                for t in list_t {
                    let mut sub = format!("{} \u{00B7} {}", super::history::source_name(&t.source), super::history::ago(t.last, now));
                    if t.questions > 1 {
                        sub.push_str(&format!(" \u{00B7} {} questions", t.questions));
                    }
                    if t.tools > 0 {
                        sub.push_str(&format!(" \u{00B7} {} steps", t.tools));
                    }
                    let glyph = if t.here { '\u{E945}' } else { '\u{E81C}' };
                    rows.push(HistoryRow { h: 38.0, glyph, strong: t.here, title: t.title.clone(), detail: sub, at: String::new(), open: Some((t.key.clone(), t.title.clone())) });
                }
            }
            super::history::History::Steps { moments, .. } => {
                for m in moments {
                    let glyph = match m.kind {
                        super::history::Kind::Asked => '\u{E77B}',
                        super::history::Kind::Tool => '\u{E756}',
                        super::history::Kind::Said => '\u{E8BD}',
                    };
                    let at = chrono::Local
                        .timestamp_opt(m.at as i64, 0)
                        .single()
                        .map(|t| t.format("%H:%M").to_string())
                        .unwrap_or_default();
                    let h = if m.detail.is_empty() { 24.0 } else { 38.0 };
                    rows.push(HistoryRow { h, glyph, strong: m.kind == super::history::Kind::Asked, title: m.title.clone(), detail: m.detail.clone(), at, open: None });
                }
            }
        }

        let total: f32 = rows.iter().map(|r| r.h).sum();
        let max = (total - list.h).max(0.0);
        self.history_end = max;
        if self.history_follow {
            self.history_scroll = max;
        }
        self.history_scroll = self.history_scroll.clamp(0.0, max);
        let (fade_top, fade_bottom) = (if self.history_scroll > 0.5 { EDGE_FADE } else { 0.0 }, if self.history_scroll < max - 0.5 { EDGE_FADE } else { 0.0 });
        p.push_fade(list, fade_top, fade_bottom);
        let mut y = list.y - self.history_scroll;
        let at_st = TextStyle { size: 10.0, color: theme.subtext, align: Align::Right, ..TextStyle::default() };
        for row in &rows {
            if y + row.h >= list.y && y <= list.y + list.h {
                let r = RectF { x: list.x, y, w: list.w, h: row.h - 2.0 };
                if row.open.is_some() {
                    p.round_rect(r, 9.0, faint(theme.text, if row.strong { 0x1E } else { 0x10 }));
                } else if row.strong {
                    p.round_rect(r, 9.0, faint(theme.accent, 0x26));
                }
                let color = if row.strong { theme.accent } else { theme.subtext };
                p.icon(row.glyph, RectF { x: r.x + 6.0, y: r.y, w: 16.0, h: if row.detail.is_empty() { r.h } else { 22.0 } }, 11.0, color);
                let text_x = r.x + 28.0;
                let at_w = if row.at.is_empty() { 0.0 } else { 36.0 };
                let room = r.w - 28.0 - 8.0 - at_w;
                let tst = TextStyle { size: 11.5, weight: if row.strong || row.open.is_some() { 600 } else { 500 }, color: theme.text, ..TextStyle::default() };
                let title = self.truncate(p, &row.title, &tst, room);
                let line_h = if row.detail.is_empty() { r.h } else { 20.0 };
                p.text(&title, RectF { x: text_x, y: r.y + if row.detail.is_empty() { 0.0 } else { 2.0 }, w: room, h: line_h }, &tst);
                if !row.at.is_empty() {
                    p.text(&row.at, RectF { x: r.x + r.w - at_w - 6.0, y: r.y + 2.0, w: at_w, h: 18.0 }, &at_st);
                }
                if !row.detail.is_empty() {
                    let dst = TextStyle { size: 10.5, color: theme.subtext, ..TextStyle::default() };
                    let detail = self.truncate(p, &row.detail, &dst, r.w - 28.0 - 8.0);
                    p.text(&detail, RectF { x: text_x, y: r.y + 19.0, w: r.w - 36.0, h: 16.0 }, &dst);
                }
                if let Some((id, title)) = &row.open {
                    let name = if title.is_empty() { "Untitled topic".to_string() } else { title.clone() };
                    hits.push(HitRegion { rect: r, action: Action::Cmd(CmdAction::HistoryOpen(format!("{id}\n{name}"))), drag: false });
                }
            }
            y += row.h;
        }
        p.pop_fade();
    }
}

/// One row of the History view.
struct HistoryRow {
    h: f32,
    glyph: char,
    /// The Island's session, or a question asked.
    strong: bool,
    title: String,
    detail: String,
    /// The time, for a step.
    at: String,
    /// A session's id and title, to open its steps.
    open: Option<(String, String)>,
}

impl Panel for CommandPanel {
    fn id(&self) -> PanelId {
        PanelId::Ai
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        match self.mode {
            Mode::Commands => self.draw_commands(p, area, hits),
            Mode::History => self.draw_history(p, area, hits),
        }
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        if self.mode == Mode::Commands {
            self.input.keys.focus(ctx.hwnd);
        }
        if self.mode == Mode::History && !self.history_loading {
            self.load_history(self.history_want.clone());
        }
    }

    fn on_close(&mut self, _ctx: &mut Ctx) {
        self.input.keys.release();
    }

    fn tick_ms(&self) -> Option<u32> {
        // The thinking dots move while Hermes works; the History view
        // reads a session again while Hermes works on it.
        if self.mode == Mode::History {
            self.watching_live().then_some(100)
        } else if self.asking > 0 {
            Some(50)
        } else {
            self.shutdown.is_some().then_some(400)
        }
    }

    fn holds_open(&self) -> bool {
        self.input.keys.has_keyboard()
    }

    fn on_press(&mut self, x: f32, y: f32, ctx: &mut Ctx) -> bool {
        if self.mode != Mode::Commands {
            return false;
        }
        if self.input.press_near(x, y, 14.0, (INPUT_H - FONT * 1.4) / 2.0) {
            self.input.keys.focus(ctx.hwnd);
            return true;
        }
        false
    }

    fn on_press_move(&mut self, x: f32, y: f32) {
        if self.mode == Mode::Commands {
            self.input.drag(x, y);
        }
    }

    fn on_hover(&mut self, x: f32, y: f32) {
        self.over_list = self.mode == Mode::Commands && self.list_rect.contains(x, y);
        self.over_history = self.mode == Mode::History && self.history_rect.contains(x, y);
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
        if self.mode == Mode::History {
            if !self.over_history {
                return false;
            }
            self.history_scroll -= delta as f32 / 120.0 * WHEEL_STEP;
            // Back at the bottom, it follows new steps again.
            self.history_follow = delta < 0 && self.history_want.is_some() && self.history_scroll >= self.history_end - 0.5;
            return true;
        }
        if self.mode != Mode::Commands {
            return false;
        }
        if self.over_list {
            self.scroll -= delta as f32 / 120.0 * WHEEL_STEP;
            self.follow = false;
            return true;
        }
        self.input.on_wheel(delta);
        true
    }

    fn on_char(&mut self, c: char, ctx: &mut Ctx) -> bool {
        if self.mode == Mode::Commands && self.input.keys.active() {
            // Enter was taken as a key (send, or a new line with Shift).
            if c != '\r' && c != '\n' {
                self.input.on_char(c, ctx.hwnd);
            }
            true
        } else {
            false
        }
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, ctx: &mut Ctx) -> bool {
        if self.mode != Mode::Commands || !self.input.keys.active() {
            return false;
        }
        if key == VK_RETURN {
            if unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0 {
                self.input.on_char('\n', ctx.hwnd);
            } else {
                self.send();
            }
            return true;
        }
        if key == VK_ESCAPE {
            self.input.keys.release();
            return true;
        }
        self.input.on_key(key)
    }

    fn on_action(&mut self, action: &Action, ctx: &mut Ctx) -> bool {
        let Action::Cmd(cmd) = action else {
            return false;
        };
        match cmd {
            CmdAction::Send => {
                self.send();
                true
            }
            CmdAction::ModeCommands => {
                self.mode = Mode::Commands;
                self.input.keys.focus(ctx.hwnd);
                true
            }
            CmdAction::ModeHistory => {
                self.show_history();
                true
            }
            CmdAction::HistoryOpen(what) => {
                let (id, title) = what.split_once('\n').unwrap_or((what.as_str(), ""));
                self.history_title = title.to_string();
                self.open_history(Some(id.to_string()));
                true
            }
            CmdAction::HistoryBack => {
                self.open_history(None);
                true
            }
            CmdAction::HistoryContinue => {
                self.continue_topic();
                self.input.keys.focus(ctx.hwnd);
                true
            }
            CmdAction::CancelShutdown => {
                self.cancel_shutdown();
                true
            }
            CmdAction::CancelAlarm => {
                self.cancel_alarm();
                true
            }
            CmdAction::Cancel => {
                self.cancel_any();
                true
            }
            // The Search tab takes it.
            CmdAction::Back => false,
            CmdAction::Launch(f) => {
                self.launch(f, ctx);
                true
            }
            CmdAction::Open(path) => {
                system::open(&path.to_string_lossy());
                self.push(Entry::Info(format!("Opened {}", path.display())));
                true
            }
        }
    }

    fn on_event(&mut self, event: &AppEvent, ctx: &mut Ctx) -> bool {
        match event {
            AppEvent::AlarmFired { what, when } => {
                let Some(alarm) = &self.alarm else {
                    return false;
                };
                if alarm.what != *what || alarm.when != *when {
                    return false;
                }
                self.alarm = None;
                let _ = kept::save(&alarm_file(), &Option::<SavedAlarm>::None);
                self.push(Entry::Info(format!("Alarm: {what} ({when})")));
                true
            }
            AppEvent::HermesHistory(h) => {
                let fits = match h {
                    super::history::History::Topics(_) => self.history_want.is_none(),
                    super::history::History::Steps { id, .. } => self.history_want.as_deref() == Some(id.as_str()),
                    super::history::History::Failed(_) => true,
                };
                if !fits {
                    return false;
                }
                self.history_loading = false;
                // A failed live read keeps what shows.
                if !(matches!(h, super::history::History::Failed(_)) && self.history.is_some() && self.watching_live()) {
                    self.history = Some(h.clone());
                }
                self.mode == Mode::History
            }
            AppEvent::HermesProgress { id, progress } => {
                if *id != self.hermes_id {
                    return false;
                }
                match progress {
                    super::hermes::Progress::Step(s) => self.step = s.clone(),
                    super::hermes::Progress::Text(t) => self.live = t.clone(),
                }
                self.follow = true;
                true
            }
            AppEvent::HermesAnswer { id: _, answer } => {
                // The last steps of the session in view, now it's done.
                let live = self.mode == Mode::History && self.watching_live();
                self.asking = self.asking.saturating_sub(1);
                if live {
                    self.load_history(self.history_want.clone());
                }
                if self.asking == 0 {
                    self.step.clear();
                    self.live.clear();
                    self.since = None;
                }
                match answer {
                    Ok(text) => {
                        if let Some(t) = self.thread.as_mut() {
                            t.last_said = text.clone();
                        }
                        let (text, acts) = super::act::take_acts(text);
                        let picks = super::picks::picks(&text, &self.named, &self.apps);
                        if !picks.text.is_empty() {
                            self.push(Entry::Answer(picks.text));
                        }
                        for f in &picks.rows {
                            self.push(Entry::Pick(f.clone()));
                        }
                        for a in acts {
                            self.act(a, ctx);
                        }
                        if let Some(f) = picks.now {
                            self.launch(&f, ctx);
                        }
                    }
                    Err(why) => self.push(Entry::Error(why.clone())),
                }
                true
            }
            AppEvent::FindResults {
                query,
                search_id,
                results,
            } => {
                if *search_id != self.find_id || *query != self.find_query {
                    return false;
                }
                if results.is_empty() && super::hermes::exe().is_some() {
                    // Nothing by that name: Hermes may know what was meant.
                    self.push(Entry::Info(format!("No file named \u{201C}{query}\u{201D}: asking Hermes.")));
                    let asked = format!("cari {query}");
                    self.ask_hermes(asked, Vec::new());
                } else if results.is_empty() {
                    self.push(Entry::Error(format!(
                        "No files match \u{201C}{query}\u{201D}."
                    )));
                } else {
                    self.push(Entry::Info(format!("Found {}:", results.len())));
                    for path in results.iter().take(6) {
                        self.push(Entry::File(path.clone()));
                    }
                    if results.len() > 6 {
                        self.push(Entry::Info(format!(
                            "\u{2026} and {} more",
                            results.len() - 6
                        )));
                    }
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "a picture of the AI tab with Hermes"]
    fn picture_ai_hermes() {
        let (tx, _rx) = EventSender::new(windows::Win32::Foundation::HWND::default());
        let mut panel = CommandPanel::new(tx);
        panel.entries = vec![
            Entry::User("cari file laporan".into()),
            Entry::Info("Found 1:".into()),
            Entry::File(PathBuf::from(r"C:\Users\me\Documents\laporan-desember.docx")),
            Entry::User("Apa ide konten singkat untuk promosi KISI NIHON minggu ini?".into()),
            Entry::Answer("Tiga ide yang cocok untuk HP:\n\u{2022} Video 15 detik: satu kosakata kaigo per hari, dengan furigana.\n\u{2022} Kuis 3 soal JFT di story, jawabannya besok.\n\u{2022} Testimoni singkat peserta yang lulus SSW pertanian.".into()),
        ];
        crate::ui::painter::shot::tab(PanelId::Ai, |p, area, hits| panel.draw(p, area, hits));
    }

    #[test]
    #[ignore = "a picture of Hermes' history"]
    fn picture_hermes_history() {
        use super::super::history::{History, Kind, Moment};
        let (tx, _rx) = EventSender::new(windows::Win32::Foundation::HWND::default());
        let mut panel = CommandPanel::new(tx).in_search();
        panel.mode = Mode::History;
        panel.history_want = Some("island_1".into());
        panel.history_title = "rapikan folder docs/ssw per bidang".into();
        let m = |kind, title: &str, detail: &str| Moment { at: 1_798_070_000.0, kind, title: title.into(), detail: detail.into(), full: title.into() };
        panel.history = Some(History::Steps {
            id: "island_1".into(),
            moments: vec![
                m(Kind::Asked, "rapikan folder docs/ssw per bidang, bukan per kelompok", ""),
                m(Kind::Tool, "terminal", "ls docs/ssw"),
                m(Kind::Tool, "read_file", "docs/ssw/README.md"),
                m(Kind::Tool, "terminal", "mkdir -p docs/ssw/kaigo docs/ssw/pertanian docs/ssw/konstruksi"),
                m(Kind::Said, "Sudah dipindah per bidang SSW.", "Ada 16 bidang, 38 file; README diperbarui."),
                m(Kind::Asked, "cek lagi yang belum masuk", ""),
                m(Kind::Tool, "search_files", "*.md"),
            ],
            thread: Some(super::super::history::Thread {
                key: "island_1#1".into(),
                title: "rapikan folder docs/ssw per bidang".into(),
                session: "island_1".into(),
                last_asked: "cek lagi yang belum masuk".into(),
                last_said: "Sudah dipindah per bidang SSW.".into(),
            }),
        });
        crate::ui::painter::shot::tab(PanelId::Search, |p, area, hits| panel.draw(p, area, hits));
        // Going on with it fills the talk with its questions and answers.
        panel.continue_topic();
        assert_eq!(panel.mode, Mode::Commands);
        assert_eq!(panel.entries.first(), Some(&Entry::User("rapikan folder docs/ssw per bidang, bukan per kelompok".into())));
        assert_eq!(panel.entries.len(), 3);
        let block = topic_block(panel.thread.as_ref().unwrap());
        assert!(block.starts_with("Topik History: island_1#1\n") && block.contains("Sudah dipindah"));
    }

    #[test]
    #[ignore = "a picture of Hermes at work"]
    fn picture_hermes_working() {
        let (tx, _rx) = EventSender::new(windows::Win32::Foundation::HWND::default());
        let mut panel = CommandPanel::new(tx).in_search();
        panel.entries = vec![
            Entry::User("atur pixelperch".into()),
            Entry::Answer("Bisa. PixelPerch punya beberapa pengaturan yang sering diubah: tema island, urutan tab, tombol pintas, dan perilaku dock. Mau saya set apa dulu: tema (gelap/terang), bahasa UI, atau GPU/rendering? Kalau mau saya pilihkan sendiri, saya akan pakai tema default + GPU otomatis.".into()),
            Entry::User("apa nama HP saya? cek riwayat".into()),
        ];
        panel.input.set("saya ingin membuat project yang mendagangkan barang bekas, apakah anda bisa handle project tersebut dari awal sampai bisa dipakai, termasuk halaman admin dan laporan penjualan bulanan?");
        panel.asking = 1;
        panel.step = "Looking through past talks \u{00B7} recall: \"HP nama handphone POCO\"".into();
        panel.live = "POCO X7 Pro (Android 16), terhubung lewat".into();
        panel.since = Some(Instant::now() - Duration::from_secs(6));
        crate::ui::painter::shot::tab(PanelId::Search, |p, area, hits| panel.draw(p, area, hits));
    }

    #[test]
    #[ignore = "a picture of Hermes answering in the Search tab"]
    fn picture_search_hermes() {
        use crate::search::Target;
        let (tx, _rx) = EventSender::new(windows::Win32::Foundation::HWND::default());
        let mut panel = CommandPanel::new(tx).in_search();
        let app = |n: &str| Found { name: n.into(), detail: "App".into(), target: Target::App(n.into()) };
        panel.entries = vec![
            Entry::User("powr toys".into()),
            Entry::Answer("Maksudnya PowerToys. Yang mirip juga ada:".into()),
            Entry::Pick(app("PowerToys")),
            Entry::Pick(app("PowerShell")),
            Entry::User("laporn bulanan desember".into()),
            Entry::Answer("Ketemu satu di Documents:".into()),
            Entry::Pick(Found { name: "laporan-bulanan-desember.docx".into(), detail: String::new(), target: Target::File("C:\\x.docx".into()) }),
        ];
        crate::ui::painter::shot::tab(PanelId::Search, |p, area, hits| panel.draw(p, area, hits));
    }

    #[test]
    fn a_countdown_is_readable() {
        assert_eq!(fmt_countdown(Duration::from_secs(9)), "9s");
        assert_eq!(fmt_countdown(Duration::from_secs(61)), "01:01");
        assert_eq!(fmt_countdown(Duration::from_secs(3661)), "1h 01m");
    }

    #[test]
    fn a_duration_is_readable() {
        assert_eq!(fmt_duration(600), "10m");
        assert_eq!(fmt_duration(3600), "1h");
        assert_eq!(fmt_duration(90), "90s");
    }
}
