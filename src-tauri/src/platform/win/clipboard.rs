//! Selected-text reading and clipboard writes, including paste-to-replace with
//! full clipboard backup and restore.

use super::window::{Source, describe, with_uia};
use crate::{
    platform::{BLOCKED, Context},
    services::privacy,
};
use sha2::{Digest, Sha256};
use std::{mem::size_of, ptr::null_mut, thread, time::Duration};
use windows::Win32::{System::Ole::*, UI::Accessibility::*};
use windows_sys::Win32::{
    Foundation::{GetLastError, GlobalFree, HANDLE, HWND, SetLastError},
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::GetWindowThreadProcessId},
};

const CF_UNICODETEXT: u32 = 13;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const SELECTION_LIMIT: usize = 16000;

pub fn selection(source: &Source, blocklist: &[String]) -> Result<(Context, [u8; 32], bool), String> {
    source.guard(blocklist)?;
    if source.password_focused() {
        return Err(BLOCKED.into());
    }
    let (selected, paragraph, editable) = uia_selection(source)
        .or_else(|| clipboard_selection(source).map(|text| (text, String::new(), false)))
        .ok_or("No selected text was found. Highlight text and try again.")?;
    if selected.len() > SELECTION_LIMIT {
        return Err("The selection is over 16 KB. Highlight a smaller part to summarize.".into());
    }
    if !source.context_unchanged() {
        return Err("The selection changed. Highlight it again.".into());
    }
    let fingerprint = Sha256::digest(selected.as_bytes()).into();
    let mut context = describe(source);
    let (text, text_count) = privacy::scrub(&selected);
    let (paragraph, paragraph_count) = privacy::scrub(&paragraph);
    context.text = text;
    context.paragraph = paragraph;
    context.redactions += text_count + paragraph_count;
    Ok((context, fingerprint, editable))
}

fn uia_selection(source: &Source) -> Option<(String, String, bool)> {
    with_uia(|uia| unsafe {
        let focus = uia.GetFocusedElement().ok()?;
        if focus.CurrentProcessId().ok()? as u32 != source.pid()
            || focus.CurrentIsPassword().ok()?.as_bool()
        {
            return None;
        }
        let text = focus
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let ranges = text.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        let selected = range.GetText(SELECTION_LIMIT as i32 + 1).ok()?.to_string();
        let paragraph = range
            .Clone()
            .ok()
            .and_then(|paragraph| {
                paragraph.ExpandToEnclosingUnit(TextUnit_Paragraph).ok()?;
                paragraph.GetText(4000).ok().map(|text| text.to_string())
            })
            .unwrap_or_default();
        let editable = super::uia::editable(&focus, &range);
        (!selected.trim().is_empty()).then_some((selected, paragraph, editable))
    })
}

fn modifiers_down() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|code| unsafe { GetAsyncKeyState(i32::from(code)) } < 0)
}

fn key(code: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Sends Ctrl+`letter` as one atomic input sequence.
fn chord(letter: u8) -> bool {
    let inputs = [
        key(VK_CONTROL, 0),
        key(u16::from(letter), 0),
        key(u16::from(letter), KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        ) == inputs.len() as u32
    }
}

unsafe fn clipboard_text(owner: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(owner) == 0 {
            return None;
        }
        let data = GetClipboardData(CF_UNICODETEXT);
        let mut result = None;
        if !data.is_null() {
            let pointer = GlobalLock(data);
            if !pointer.is_null() {
                let count = (GlobalSize(data) / 2).min(SELECTION_LIMIT + 2);
                let slice = std::slice::from_raw_parts(pointer.cast::<u16>(), count);
                result = slice
                    .iter()
                    .position(|&c| c == 0)
                    .map(|n| String::from_utf16_lossy(&slice[..n]));
                GlobalUnlock(data);
            }
        }
        CloseClipboard();
        result
    }
}

/// Fallback for apps without a UIA text selection: Ctrl+C, read, then restore
/// the previous clipboard if nothing else changed it meanwhile.
fn clipboard_selection(source: &Source) -> Option<String> {
    struct Ole;
    impl Drop for Ole {
        fn drop(&mut self) {
            unsafe { OleUninitialize() };
        }
    }
    unsafe { OleInitialize(None).ok()? };
    let _ole = Ole;
    unsafe {
        for _ in 0..20 {
            if !modifiers_down() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        if !source.current() || modifiers_down() {
            return None;
        }
        let previous = OleGetClipboard().ok();
        if previous.is_none() && CountClipboardFormats() > 0 {
            return None;
        }
        let before = GetClipboardSequenceNumber();
        if !chord(b'C') {
            return None;
        }
        for _ in 0..15 {
            thread::sleep(Duration::from_millis(20));
            let current = GetClipboardSequenceNumber();
            if current == before {
                continue;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(GetClipboardOwner(), &mut pid);
            if pid != source.pid() {
                return None;
            }
            let text = source
                .current()
                .then(|| clipboard_text(null_mut()))
                .flatten();
            if GetClipboardSequenceNumber() == current {
                OleSetClipboard(previous.as_ref()).ok()?;
                if previous.is_some() {
                    OleFlushClipboard().ok()?;
                }
            }
            return text.filter(|value| !value.trim().is_empty());
        }
        None
    }
}

pub fn replace(
    source: &Source,
    text: &str,
    clipboard_owner: isize,
    verify_selection: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !source.focused_again() {
        return Err("The original window could not be focused.".into());
    }
    verify_selection()?;
    if !source.current() {
        return Err("The selection changed. Capture it again before replacing it.".into());
    }
    let owner = clipboard_owner as HWND;
    let (previous, sequence) = read_clipboard_backup(owner)?;
    if !source.context_unchanged() || modifiers_down() {
        return Err("Release modifier keys and keep the original window focused.".into());
    }
    let copied = write_clipboard(text, owner, Some(sequence))?;
    let sent = source.context_unchanged() && chord(b'V');
    if sent {
        thread::sleep(Duration::from_millis(300));
    }
    restore_clipboard(owner, copied, previous).map_err(|error| {
        if sent {
            format!("Selection replaced. {error}")
        } else {
            error
        }
    })?;
    if !sent {
        return Err("Windows could not replace the selection.".into());
    }
    Ok(())
}

struct ClipboardAccess;

impl ClipboardAccess {
    fn open(owner: HWND) -> Option<Self> {
        for _ in 0..10 {
            if unsafe { OpenClipboard(owner) } != 0 {
                return Some(Self);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

impl Drop for ClipboardAccess {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

/// One duplicated clipboard format, freed with the right API unless handed back.
struct ClipboardFormat(u32, HANDLE);

impl Drop for ClipboardFormat {
    fn drop(&mut self) {
        if self.1.is_null() {
            return;
        }
        unsafe {
            match self.0 {
                CF_BITMAP | CF_PALETTE => {
                    DeleteObject(self.1);
                }
                CF_METAFILEPICT => {
                    let picture = GlobalLock(self.1).cast::<METAFILEPICT>();
                    if !picture.is_null() {
                        DeleteMetaFile((*picture).hMF);
                        GlobalUnlock(self.1);
                    }
                    GlobalFree(self.1);
                }
                CF_ENHMETAFILE => {
                    DeleteEnhMetaFile(self.1);
                }
                _ => {
                    GlobalFree(self.1);
                }
            }
        }
    }
}

fn read_clipboard_backup(owner: HWND) -> Result<(Vec<ClipboardFormat>, u32), String> {
    const ERROR: &str = "Could not preserve the clipboard for replacement.";
    let _clipboard = ClipboardAccess::open(owner).ok_or(ERROR)?;
    let mut backup = Vec::new();
    let mut format = 0;
    loop {
        unsafe {
            SetLastError(0);
            format = EnumClipboardFormats(format);
            if format == 0 {
                if GetLastError() == 0 {
                    return Ok((backup, GetClipboardSequenceNumber()));
                }
                return Err(ERROR.into());
            }
            // Owner-rendered display formats and private GDI formats require the original owner.
            if matches!(format, 0x80..=0x8e | 0x200..=0x3ff) {
                return Err(ERROR.into());
            }
            let source = GetClipboardData(format);
            if source.is_null() {
                return Err(ERROR.into());
            }
            let data = if format == CF_ENHMETAFILE {
                CopyEnhMetaFileW(source, null_mut())
            } else if matches!(format, CF_BITMAP | CF_METAFILEPICT | CF_PALETTE)
                || GlobalSize(source) != 0
            {
                windows_sys::Win32::System::Ole::OleDuplicateData(
                    source,
                    format as u16,
                    GMEM_MOVEABLE,
                )
            } else {
                return Err(ERROR.into());
            };
            if data.is_null() {
                return Err(ERROR.into());
            }
            backup.push(ClipboardFormat(format, data));
        }
    }
}

fn restore_clipboard(
    owner: HWND,
    sequence: u32,
    backup: Vec<ClipboardFormat>,
) -> Result<(), String> {
    const ERROR: &str = "Could not restore the previous clipboard.";
    let _clipboard = ClipboardAccess::open(owner).ok_or(ERROR)?;
    unsafe {
        if GetClipboardSequenceNumber() != sequence || GetClipboardOwner() != owner {
            return Ok(());
        }
        if EmptyClipboard() == 0 {
            return Err(ERROR.into());
        }
        let mut restored = true;
        for mut entry in backup {
            if SetClipboardData(entry.0, entry.1).is_null() {
                restored = false;
            } else {
                entry.1 = null_mut();
            }
        }
        restored.then_some(()).ok_or_else(|| ERROR.into())
    }
}

pub fn copy(text: &str, owner: isize) -> Result<(), String> {
    write_clipboard(text, owner as HWND, None).map(|_| ())
}

fn write_clipboard(text: &str, owner: HWND, sequence: Option<u32>) -> Result<u32, String> {
    let text: Vec<u16> = privacy::scrub(text).0.encode_utf16().chain([0]).collect();
    let clipboard = ClipboardAccess::open(owner).ok_or("Could not open the clipboard.")?;
    unsafe {
        if sequence.is_some_and(|sequence| GetClipboardSequenceNumber() != sequence) {
            return Err("The clipboard changed. Try replacing the selection again.".into());
        }
        let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        if memory.is_null() {
            return Err("Could not allocate clipboard content.".into());
        }
        let pointer = GlobalLock(memory).cast::<u16>();
        if pointer.is_null() {
            GlobalFree(memory);
            return Err("Could not write to the clipboard.".into());
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), pointer, text.len());
        GlobalUnlock(memory);
        if EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT, memory).is_null() {
            GlobalFree(memory);
            return Err("Could not write to the clipboard.".into());
        }
        drop(clipboard);
        Ok(GetClipboardSequenceNumber())
    }
}
