//! Windows' own dialogs. Only for the programs: tests can't load them, as they lack the manifest these need.
#![allow(dead_code)] // Neither program uses all of them

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    TaskDialogIndirect, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS, TDF_SIZE_TO_CONTENT,
    TD_ERROR_ICON,
};
use windows::Win32::UI::WindowsAndMessaging::IDCANCEL;

const YES: i32 = 100;

/// Asks a question. Returns whether `yes` was pressed, and whether the box with `tick` was ticked.
pub fn ask(title: &str, text: &str, yes: &str, no: &str, tick: Option<&str>) -> (bool, bool) {
    show(title, text, &[(YES, yes), (IDCANCEL.0, no)], tick, false)
}

pub fn failed(title: &str, text: &str) {
    show(title, text, &[(IDCANCEL.0, "Close")], None, true);
}

pub fn done(title: &str, text: &str) {
    show(title, text, &[(IDCANCEL.0, "Close")], None, false);
}

fn show(title: &str, text: &str, buttons: &[(i32, &str)], tick: Option<&str>, error: bool) -> (bool, bool) {
    let window = HSTRING::from(antinomy_setup::NAME);
    let (title, text, tick) = (HSTRING::from(title), HSTRING::from(text), HSTRING::from(tick.unwrap_or_default()));
    let labels: Vec<(i32, HSTRING)> = buttons.iter().map(|(id, l)| (*id, HSTRING::from(*l))).collect();
    let buttons: Vec<TASKDIALOG_BUTTON> =
        labels.iter().map(|(id, l)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: PCWSTR(l.as_ptr()) }).collect();
    let module = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    // The program's own icon
    let icon = if error { TD_ERROR_ICON } else { PCWSTR(1 as _) };
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hInstance: if error { HINSTANCE::default() } else { module.into() },
        dwFlags: TDF_SIZE_TO_CONTENT,
        dwCommonButtons: TASKDIALOG_COMMON_BUTTON_FLAGS(0),
        pszWindowTitle: PCWSTR(window.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: icon },
        pszMainInstruction: PCWSTR(title.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        pszVerificationText: if tick.is_empty() { PCWSTR::null() } else { PCWSTR(tick.as_ptr()) },
        ..Default::default()
    };
    let (mut pressed, mut ticked) = (0, Default::default());
    let shown = unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut ticked)) };
    (shown.is_ok() && pressed == YES, ticked.as_bool())
}
