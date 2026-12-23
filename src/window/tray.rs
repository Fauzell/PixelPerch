//! Notification-area (tray) icon and its right-click menu.

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, MF_CHECKED, MF_SEPARATOR, MF_STRING, SetForegroundWindow,
    TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

use crate::i18n::tr;
use crate::events::WM_APP_TRAY;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayCommand {
    OpenSettings,
    TogglePause,
    Restart,
    Quit,
    /// Turn our taskbar off and give Windows' back.
    ShowWindowsTaskbar,
    UsePixelPerchTaskbar,
    /// Put the fetched update in place.
    Update,
    /// The media keys, for the music playing now.
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    /// The island stays open when the pointer leaves it (or stops doing so).
    KeepOpen,
    /// Notifications are listed but don't pop up (or do again).
    QuietNotifications,
    /// Popups name only the app, not what the message says (or do again).
    HideContent,
}

/// What the owner's entries show ticked.
#[derive(Clone, Copy, Default, Debug)]
pub struct Ticks {
    pub keep_open: bool,
    pub quiet: bool,
    pub hide_content: bool,
}

const ID_SETTINGS: u32 = 1;
const ID_PAUSE: u32 = 2;
const ID_RESTART: u32 = 3;
const ID_QUIT: u32 = 4;
const ID_SHOW_TASKBAR: u32 = 5;
const ID_UPDATE: u32 = 6;
const ID_USE_PIXELPERCH: u32 = 7;
const ID_PREV: u32 = 8;
const ID_PLAY: u32 = 9;
const ID_NEXT: u32 = 10;
const ID_KEEP_OPEN: u32 = 11;
const ID_QUIET: u32 = 12;
const ID_HIDE: u32 = 13;
/// A separator line in `menu_items`.
const SEPARATOR: u32 = 0;

/// The menu's entries, top to bottom: (command id, label); id 0 is a
/// separator. "Show Windows taskbar" appears only while our bar replaces it,
/// "Install update" only when there is one.
pub fn menu_items(paused: bool, taskbar: bool, update: bool) -> Vec<(u32, &'static str)> {
    let mut items = if update { vec![(ID_UPDATE, tr("Install update")), (SEPARATOR, "")] } else { Vec::new() };
    items.extend([(ID_SETTINGS, tr("Settings")), (ID_PAUSE, if paused { tr("Show notch") } else { tr("Pause notch") })]);
    if taskbar {
        items.push((ID_SHOW_TASKBAR, tr("Show Windows taskbar")));
    } else {
        items.push((ID_USE_PIXELPERCH, tr("Use PixelPerch's taskbar")));
    }
    items.extend([(SEPARATOR, ""), (ID_RESTART, tr("Restart")), (ID_QUIT, tr("Quit"))]);
    items
}

/// The owner's entries above the rest: the music's keys, then switches
/// (id, label, ticked). Plain English: they are only in this fork.
pub fn owner_items(t: Ticks) -> Vec<(u32, &'static str, bool)> {
    vec![
        (ID_PREV, "Previous track", false),
        (ID_PLAY, "Play / pause", false),
        (ID_NEXT, "Next track", false),
        (SEPARATOR, "", false),
        (ID_KEEP_OPEN, "Keep island open", t.keep_open),
        (ID_QUIET, "Quiet notifications", t.quiet),
        (ID_HIDE, "Hide notification text", t.hide_content),
        (SEPARATOR, "", false),
    ]
}

pub struct Tray {
    hwnd: HWND,
    /// Whether the icon is added right now (off in Settings: hidden).
    shown: bool,
}

impl Tray {
    /// Adds the icon when `show`. Call again after Explorer restarts
    /// (`TaskbarCreated`) to re-add it.
    pub fn add(hwnd: HWND, show: bool) -> Tray {
        let mut tray = Tray { hwnd, shown: false };
        tray.set_visible(show);
        tray
    }

    /// Shows or hides the icon (the `general.show_tray_icon` setting).
    pub fn set_visible(&mut self, show: bool) {
        if show == self.shown {
            return;
        }
        self.shown = show;
        if show {
            self.add_icon();
        } else {
            self.remove_icon();
        }
    }

    /// Re-adds the icon after Explorer restarted (it drops them all); does
    /// nothing while it is hidden.
    pub fn readd(&self) {
        if self.shown {
            self.add_icon();
        }
    }

    fn add_icon(&self) {
        unsafe {
            let mut nid = self.data();
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_APP_TRAY;
            // Icon resource 1 from res/app.rc.
            if let Ok(inst) = GetModuleHandleW(None) {
                nid.hIcon = LoadIconW(Some(inst.into()), PCWSTR(1 as _)).unwrap_or_default();
            }
            let tip: Vec<u16> = "PixelPerch".encode_utf16().collect();
            nid.szTip[..tip.len()].copy_from_slice(&tip);
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn remove_icon(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() }
    }

    /// Shows the menu at the cursor and returns the chosen command.
    /// `taskbar`: our bar is replacing Windows' (offers to undo that);
    /// `update`: one can be installed.
    pub fn show_menu(&self, paused: bool, taskbar: bool, update: bool, dark: bool, ticks: Ticks) -> Option<TrayCommand> {
        theme_menus(dark);
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let rest = menu_items(paused, taskbar, update).into_iter().map(|(id, label)| (id, label, false));
            for (id, label, ticked) in owner_items(ticks).into_iter().chain(rest) {
                if id == SEPARATOR {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                } else {
                    let flags = if ticked { MF_STRING | MF_CHECKED } else { MF_STRING };
                    let _ = AppendMenuW(menu, flags, id as usize, &HSTRING::from(label));
                }
            }

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Required so the menu closes when clicking elsewhere (documented quirk).
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                None,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            match cmd.0 as u32 {
                ID_SETTINGS => Some(TrayCommand::OpenSettings),
                ID_PAUSE => Some(TrayCommand::TogglePause),
                ID_RESTART => Some(TrayCommand::Restart),
                ID_QUIT => Some(TrayCommand::Quit),
                ID_SHOW_TASKBAR => Some(TrayCommand::ShowWindowsTaskbar),
                ID_USE_PIXELPERCH => Some(TrayCommand::UsePixelPerchTaskbar),
                ID_UPDATE => Some(TrayCommand::Update),
                ID_PREV => Some(TrayCommand::MediaPrev),
                ID_PLAY => Some(TrayCommand::MediaPlayPause),
                ID_NEXT => Some(TrayCommand::MediaNext),
                ID_KEEP_OPEN => Some(TrayCommand::KeepOpen),
                ID_QUIET => Some(TrayCommand::QuietNotifications),
                ID_HIDE => Some(TrayCommand::HideContent),
                _ => None,
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove_icon();
    }
}

/// Whether menus should be dark to match `theme` (#22): its words are light.
pub fn wants_dark_menu(theme: &crate::config::Theme) -> bool {
    let crate::config::Rgba(r, g, b, _) = theme.text;
    // Rec. 709 luma, 0..=255.
    0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32 > 128.0
}

/// Makes this program's menus dark or light, as Windows' own (Explorer's,
/// Notepad's) follow its colour mode. Windows offers this only by number in
/// uxtheme.dll (since 2018's 1809); where those aren't there, menus stay as
/// Windows draws them.
fn theme_menus(dark: bool) {
    type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
    type FlushMenuThemes = unsafe extern "system" fn();
    const FORCE_DARK: i32 = 2;
    const FORCE_LIGHT: i32 = 3;
    unsafe {
        let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        let (Some(set), Some(flush)) = (GetProcAddress(ux, PCSTR(135 as *const u8)), GetProcAddress(ux, PCSTR(136 as *const u8))) else { return };
        let set: SetPreferredAppMode = std::mem::transmute(set);
        let flush: FlushMenuThemes = std::mem::transmute(flush);
        set(if dark { FORCE_DARK } else { FORCE_LIGHT });
        flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_is_dark_when_the_theme_has_light_words() {
        use crate::config::{Rgba, Theme};
        assert!(wants_dark_menu(&Theme::default()));
        let light = Theme { text: Rgba(0x10, 0x10, 0x12, 0xFF), ..Theme::default() };
        assert!(!wants_dark_menu(&light));
    }

    #[test]
    fn owner_entries_tick_what_is_on_and_ids_are_unique() {
        let t = Ticks { keep_open: true, quiet: false, hide_content: true };
        let items = owner_items(t);
        let ticked: Vec<u32> = items.iter().filter(|i| i.2).map(|i| i.0).collect();
        assert_eq!(ticked, [ID_KEEP_OPEN, ID_HIDE]);
        let mut ids: Vec<u32> = items.iter().map(|i| i.0).chain(menu_items(false, true, true).iter().map(|i| i.0)).filter(|i| *i != SEPARATOR).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }

    #[test]
    fn app_menu_offers_only_the_other_taskbar() {
        for update in [true, false] {
            for enabled in [true, false] {
                let entries = menu_items(false, enabled, update);
                let actions: Vec<_> = entries.iter().filter(|(id, _)| matches!(*id, ID_SHOW_TASKBAR | ID_USE_PIXELPERCH)).copied().collect();
                assert_eq!(actions, [if enabled { (ID_SHOW_TASKBAR, "Show Windows taskbar") } else { (ID_USE_PIXELPERCH, "Use PixelPerch's taskbar") }]);
            }
        }
        assert!(menu_items(false, true, false).iter().any(|(_, s)| *s == "Show Windows taskbar"));
        assert!(!menu_items(false, false, false).iter().any(|(_, s)| *s == "Show Windows taskbar"));
        assert!(menu_items(true, false, false).iter().any(|(_, s)| *s == "Show notch"));
        let has = |update| menu_items(false, false, update).iter().any(|(_, s)| *s == "Install update");
        assert!(has(true) && !has(false));
    }
}
