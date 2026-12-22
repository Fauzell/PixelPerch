//! The tray's icons for a strip at the top of the screen (the owner's
//! JalurAtas, a menu bar like the Mac's). It posts `PixelPerch.StripTray`
//! to a dock with its own window in wParam; the dock answers with a
//! `WM_COPYDATA` listing the icons. The strip draws them and sends their
//! clicks itself, as Windows' taskbar does, so nothing here waits on it
//! beyond that one answer.

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, RegisterWindowMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_COPYDATA};
use windows::core::w;

use super::tray::host::Icon;

/// `COPYDATASTRUCT::dwData` of the answer: "PT".
pub const DATA_STRIP: usize = 0x5054;
/// The strip may be busy drawing; it gets this long.
const ANSWER_MS: u32 = 300;

thread_local! {
    static MSG: u32 = unsafe { RegisterWindowMessageW(w!("PixelPerch.StripTray")) };
}

/// The message a strip asks with.
pub fn message() -> u32 {
    MSG.with(|m| *m)
}

/// One line per icon, in the dock's order: window, id, callback message,
/// version, picture (an icon handle, good in every process of the
/// session), program and tooltip, between tabs. Tabs and line ends in a
/// tooltip become spaces.
pub fn lines<'a>(icons: impl Iterator<Item = &'a Icon>) -> String {
    let mut out = String::new();
    for i in icons {
        let pic = i.icon.as_ref().map_or(0, |o| o.handle().0 as isize);
        let tip: String = i.tip.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect();
        let exe = i.exe.replace(['\t', '\n', '\r'], " ");
        out.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\n", i.hwnd, i.uid, i.callback, i.version, pic, exe, tip.trim()));
    }
    out
}

/// Sends `text` to the strip's window `to`; nothing when it is gone.
pub fn answer(to: isize, text: &str) {
    let to = HWND(to as *mut _);
    if !unsafe { IsWindow(Some(to)) }.as_bool() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let data = COPYDATASTRUCT { dwData: DATA_STRIP, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut _ };
    unsafe {
        let _ = SendMessageTimeoutW(to, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG, ANSWER_MS, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::taskbar::tray::parse::TrayId;
    use crate::taskbar::tray::store::TrayIcon;

    #[test]
    fn each_icon_is_one_line_of_tab_separated_fields_and_a_tooltip_cannot_break_it() {
        let icon: Icon = TrayIcon {
            id: TrayId::Window(10, 1), hwnd: 10, uid: 1, callback: 0x8001, icon: None,
            tip: "Two\tlines\nhere ".into(), hidden: false, version: 4, exe: "app.exe".into(),
        };
        assert_eq!(lines([&icon].into_iter()), "10\t1\t32769\t4\t0\tapp.exe\tTwo lines here\n");
    }
}
