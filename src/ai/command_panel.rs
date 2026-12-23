//! The AI tab's first screen: type a short command, get an alarm, a file
//! search or a timed shutdown. The old assistant tiles are behind "Links".

use chrono::TimeZone;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_ESCAPE, VK_RETURN};

use super::CmdAction;
use super::commands::{self, Intent};
use super::find;
use super::panel::AiPanel;
use crate::config::{Rgba, data_dir};
use crate::controls::system;
use crate::events::{AppEvent, EventSender};
use crate::kept;
use crate::layout::RectF;
use crate::panels::{Ctx, Panel, PanelId};
use crate::ui::hit::{Action, HitRegion};
use crate::ui::painter::{Align, Painter, TextStyle};
use crate::ui::textbox::TextBox;

const PAD: f32 = 12.0;
const HEADER_H: f32 = 22.0;
const LINE_H: f32 = 14.0;
const FONT: f32 = 11.5;
const INPUT_H: f32 = 32.0;
const WHEEL_STEP: f32 = 34.0;
const DANGER: Rgba = Rgba(0xFF, 0x6B, 0x62, 0xFF);

const HELP: &str = "Try: alarm 7 pagi \u{00B7} cari file laporan \u{00B7} shutdown 10 minutes \u{00B7} batal to cancel \u{00B7} anything else goes to Hermes (or start with ?)";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Commands,
    Links,
}

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    User(String),
    Info(String),
    Error(String),
    File(PathBuf),
    /// Hermes Agent's answer, on as many lines as it takes.
    Answer(String),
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
    links: Option<AiPanel>,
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
}

impl CommandPanel {
    pub fn new(tx: EventSender) -> Self {
        let mut panel = Self {
            links: None,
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

    fn ask_hermes(&mut self, prompt: String) {
        if prompt.is_empty() {
            self.push(Entry::Error("Ask Hermes something after the ?.".into()));
            return;
        }
        self.hermes_id += 1;
        self.asking += 1;
        self.push(Entry::Info("Hermes is thinking\u{2026}".into()));
        super::hermes::ask(prompt, self.hermes_id, self.tx.clone());
    }

    fn send(&mut self) {
        let text = self.input.text().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.set("");
        self.push(Entry::User(text.clone()));
        if let Some(prompt) = commands::for_hermes(&text) {
            return self.ask_hermes(prompt.to_string());
        }
        if !commands::understood(&text) && super::hermes::exe().is_some() {
            return self.ask_hermes(text);
        }
        match commands::parse(&text, crate::calendar::remind::now()) {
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
        p.text(
            "Commands",
            RectF {
                x: area.x + PAD,
                y: 2.0,
                w: 220.0,
                h: 20.0,
            },
            &TextStyle {
                size: 13.0,
                weight: 600,
                color: theme.text,
                ..TextStyle::default()
            },
        );

        let link = RectF {
            x: area.x + area.w - PAD - 52.0,
            y: 1.0,
            w: 52.0,
            h: 20.0,
        };
        p.round_rect(link, 10.0, faint(theme.text, 0x1C));
        p.text(
            "Links",
            link,
            &TextStyle {
                size: 10.0,
                weight: 600,
                color: theme.text,
                align: Align::Center,
                ..TextStyle::default()
            },
        );
        hits.push(HitRegion {
            rect: link,
            action: Action::Cmd(CmdAction::ModeLinks),
            drag: false,
        });

        let banner: Option<(String, bool)> = if let Some(s) = &self.shutdown {
            let left = s.deadline.saturating_duration_since(Instant::now());
            Some((
                format!(
                    "Shutdown in {} \u{2014} say \"batal\" to cancel.",
                    fmt_countdown(left)
                ),
                true,
            ))
        } else if let Some(a) = &self.alarm {
            Some((format!("Alarm: {} at {}", a.what, a.when), false))
        } else {
            None
        };
        if let Some((text, danger)) = banner {
            let r = RectF {
                x: area.x + PAD,
                y: 24.0,
                w: area.w - 2.0 * PAD,
                h: 18.0,
            };
            let fill = faint(if danger { DANGER } else { theme.accent }, 0x24);
            p.round_rect(r, 9.0, fill);
            let st = TextStyle {
                size: 10.5,
                weight: 600,
                color: if danger { DANGER } else { theme.text },
                ..TextStyle::default()
            };
            let text = self.truncate(p, &text, &st, r.w - 16.0);
            p.text(
                &text,
                RectF {
                    x: r.x + 8.0,
                    y: r.y + 2.0,
                    w: r.w - 16.0,
                    h: r.h - 2.0,
                },
                &st,
            );
        }

        self.list_rect = RectF {
            x: area.x + PAD,
            y: 46.0,
            w: area.w - 2.0 * PAD,
            h: 100.0,
        };
        let list = self.list_rect;
        let colors = [Style::User, Style::Info, Style::Error, Style::File].map(|s| (s, self.color(&theme, s)));
        let style_of = move |s: Style| TextStyle {
            size: FONT,
            weight: if matches!(s, Style::User | Style::Error) { 600 } else { 400 },
            color: colors.iter().find(|(k, _)| *k == s).map_or(theme.text, |(_, c)| *c),
            ..TextStyle::default()
        };
        // Long lines go on below; a file's path stays one clickable line.
        let mut lines = Vec::new();
        for line in self.lines() {
            if line.file.is_some() {
                lines.push(line);
                continue;
            }
            for text in self.wrap(p, &line.text, &style_of(line.style), list.w) {
                lines.push(Line { text, style: line.style, file: None });
            }
        }
        let total = lines.len() as f32 * LINE_H;
        let max = (total - list.h).max(0.0);
        if self.follow {
            self.scroll = max;
        }
        self.scroll = self.scroll.clamp(0.0, max);

        p.push_clip(list);
        let start = (self.scroll / LINE_H).floor() as usize;
        let room = (list.h / LINE_H) as usize + 1;
        for (i, line) in lines.into_iter().enumerate().skip(start).take(room) {
            let y = list.y + i as f32 * LINE_H - self.scroll;
            let style = style_of(line.style);
            let r = RectF {
                x: list.x,
                y,
                w: list.w,
                h: LINE_H,
            };
            let text = self.truncate(p, &line.text, &style, list.w);
            p.text(&text, r, &style);
            if let Some(path) = &line.file {
                hits.push(HitRegion {
                    rect: r,
                    action: Action::Cmd(CmdAction::Open(path.clone())),
                    drag: false,
                });
            }
        }
        p.pop_clip();

        let y = 152.0;
        let field = RectF {
            x: area.x + PAD,
            y,
            w: area.w - 2.0 * PAD - 48.0,
            h: INPUT_H,
        };
        let hint = if self.asking > 0 {
            "Hermes is thinking\u{2026}"
        } else if super::hermes::exe().is_some() {
            "Ask Hermes or type a command\u{2026}"
        } else {
            "Type a command\u{2026}"
        };
        self.input.draw(p, field, hint, FONT);

        let btn = RectF {
            x: area.x + area.w - PAD - 40.0,
            y,
            w: 40.0,
            h: INPUT_H,
        };
        let (label, action, danger) = if self.shutdown.is_some() {
            ("Cancel", CmdAction::CancelShutdown, true)
        } else if self.alarm.is_some() {
            ("Cancel", CmdAction::CancelAlarm, false)
        } else {
            ("Send", CmdAction::Send, false)
        };
        p.round_rect(
            btn,
            8.0,
            faint(if danger { DANGER } else { theme.accent }, 0x33),
        );
        p.text(
            label,
            btn,
            &TextStyle {
                size: 10.5,
                weight: 600,
                color: if danger { DANGER } else { theme.text },
                align: Align::Center,
                ..TextStyle::default()
            },
        );
        hits.push(HitRegion {
            rect: btn,
            action: Action::Cmd(action),
            drag: false,
        });
    }

    fn draw_links(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        let theme = p.theme.clone();
        let back = RectF {
            x: area.x + area.w - PAD - 52.0,
            y: 1.0,
            w: 52.0,
            h: 20.0,
        };
        p.round_rect(back, 10.0, faint(theme.text, 0x1C));
        p.text(
            "Cmd",
            back,
            &TextStyle {
                size: 10.0,
                weight: 600,
                color: theme.text,
                align: Align::Center,
                ..TextStyle::default()
            },
        );
        hits.push(HitRegion {
            rect: back,
            action: Action::Cmd(CmdAction::ModeCommands),
            drag: false,
        });
        if let Some(links) = self.links.as_mut() {
            links.draw(
                p,
                RectF {
                    x: area.x,
                    y: 24.0,
                    w: area.w,
                    h: (area.h - 24.0).max(0.0),
                },
                hits,
            );
        }
    }
}

impl Panel for CommandPanel {
    fn id(&self) -> PanelId {
        PanelId::Ai
    }

    fn draw(&mut self, p: &mut Painter, area: RectF, hits: &mut Vec<HitRegion>) {
        match self.mode {
            Mode::Commands => self.draw_commands(p, area, hits),
            Mode::Links => self.draw_links(p, area, hits),
        }
    }

    fn on_open(&mut self, ctx: &mut Ctx) {
        if self.mode == Mode::Commands {
            self.input.keys.focus(ctx.hwnd);
        }
    }

    fn on_close(&mut self, ctx: &mut Ctx) {
        self.input.keys.release();
        if self.mode == Mode::Links {
            if let Some(links) = self.links.as_mut() {
                links.on_close(ctx);
            }
        }
    }

    fn tick_ms(&self) -> Option<u32> {
        if self.mode == Mode::Links {
            self.links.as_ref().and_then(|l| l.tick_ms())
        } else {
            self.shutdown.is_some().then_some(250)
        }
    }

    fn holds_open(&self) -> bool {
        if self.mode == Mode::Links {
            self.links.as_ref().is_some_and(|l| l.holds_open())
        } else {
            self.input.keys.has_keyboard()
        }
    }

    fn on_press(&mut self, x: f32, y: f32, ctx: &mut Ctx) -> bool {
        if self.mode == Mode::Links {
            return self.links.as_mut().is_some_and(|l| l.on_press(x, y, ctx));
        }
        if self.input.press(x, y) {
            self.input.keys.focus(ctx.hwnd);
            return true;
        }
        false
    }

    fn on_press_move(&mut self, x: f32, y: f32) {
        if self.mode == Mode::Links {
            if let Some(links) = self.links.as_mut() {
                links.on_press_move(x, y);
            }
        } else {
            self.input.drag(x, y);
        }
    }

    fn on_hover(&mut self, x: f32, y: f32) {
        self.over_list = self.mode == Mode::Commands && self.list_rect.contains(x, y);
        if self.mode == Mode::Links {
            if let Some(links) = self.links.as_mut() {
                links.on_hover(x, y);
            }
        }
    }

    fn on_wheel(&mut self, delta: i32) -> bool {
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
            self.input.on_char(c, ctx.hwnd);
            true
        } else {
            false
        }
    }

    fn on_key(&mut self, key: VIRTUAL_KEY, _ctx: &mut Ctx) -> bool {
        if self.mode != Mode::Commands || !self.input.keys.active() {
            return false;
        }
        if key == VK_RETURN {
            self.send();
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
            if self.mode == Mode::Links && matches!(action, Action::Ai(_)) {
                return self
                    .links
                    .as_mut()
                    .is_some_and(|l| l.on_action(action, ctx));
            }
            return false;
        };
        match cmd {
            CmdAction::Send => {
                self.send();
                true
            }
            CmdAction::ModeLinks => {
                self.mode = Mode::Links;
                self.input.keys.release();
                if self.links.is_none() {
                    let mut links = AiPanel::default();
                    links.on_open(ctx);
                    self.links = Some(links);
                }
                true
            }
            CmdAction::ModeCommands => {
                self.mode = Mode::Commands;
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
            AppEvent::HermesAnswer { id: _, answer } => {
                self.asking = self.asking.saturating_sub(1);
                match answer {
                    Ok(text) => self.push(Entry::Answer(text.clone())),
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
                if results.is_empty() {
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
            _ => {
                if self.mode == Mode::Links {
                    self.links.as_mut().is_some_and(|l| l.on_event(event, ctx))
                } else {
                    false
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
