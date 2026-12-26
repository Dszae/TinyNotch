// Dragging files in and out, and the tray icon.
use crate::app::{catching, current_screen, with_app};
use crate::native::{self, RUN, SETTINGS};
use std::cell::Cell;
use std::ffi::OsString;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 2;

// ---- Files in and out ----

const FILES: FORMATETC = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };

pub fn files_in(data: &IDataObject) -> Vec<PathBuf> {
    unsafe {
        let Ok(mut medium) = data.GetData(&FILES) else { return vec![] };
        let drop = HDROP(medium.u.hGlobal.0);
        let list = (0..DragQueryFileW(drop, u32::MAX, None)).map(|i| {
            let mut name = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
            let n = DragQueryFileW(drop, i, Some(&mut name));
            PathBuf::from(OsString::from_wide(&name[..n as usize]))
        }).collect();
        ReleaseStgMedium(&mut medium);
        list
    }
}

pub fn data_with(paths: &[PathBuf]) -> Result<IDataObject> {
    let mut names: Vec<u16> = vec![];
    for p in paths { names.extend(p.as_os_str().encode_wide().chain([0])) }
    names.push(0);
    unsafe {
        let data: IDataObject = SHCreateDataObject(None, None, None)?;
        let head = size_of::<DROPFILES>();
        let memory = GlobalAlloc(GMEM_MOVEABLE, head + names.len() * 2)?;
        let at = GlobalLock(memory) as *mut u8;
        if at.is_null() { return Err(Error::from_win32()) }
        (at as *mut DROPFILES).write_unaligned(DROPFILES { pFiles: head as u32, fWide: true.into(), ..Default::default() });
        std::ptr::copy_nonoverlapping(names.as_ptr() as *const u8, at.add(head), names.len() * 2);
        _ = GlobalUnlock(memory);
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: memory }, pUnkForRelease: ManuallyDrop::new(None) };
        data.SetData(&FILES, &medium, true)?;
        Ok(data)
    }
}

// Waits until the drag ends. True if another app took the files.
pub fn drag(hwnd: HWND, paths: &[PathBuf]) -> bool {
    let Ok(data) = data_with(paths) else { return false };
    unsafe { SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK) }.is_ok_and(|e| e != DROPEFFECT_NONE)
}

#[implement(IDropTarget)]
#[derive(Default)]
pub struct DropTarget { has_files: Cell<bool> }

impl DropTarget_Impl {
    fn answer(&self, effect: *mut DROPEFFECT) -> DROPEFFECT {
        let allowed = unsafe { *effect };
        // Never answer "Move": the source app could delete a file the shelf only points to.
        let mut e = if allowed.contains(DROPEFFECT_COPY) { DROPEFFECT_COPY } else { allowed & DROPEFFECT_LINK };
        if !self.has_files.get() || e == DROPEFFECT_NONE || with_app(|a| a.drag_over()) != Some(true) { e = DROPEFFECT_NONE }
        unsafe { *effect = e };
        e
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Ref<'_, IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.has_files.set(unsafe { data.ok()?.QueryGetData(&FILES) } == S_OK);
        self.answer(effect);
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> { self.answer(effect); Ok(()) }
    fn DragLeave(&self) -> Result<()> { Ok(()) }
    fn Drop(&self, data: Ref<'_, IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        if self.answer(effect) != DROPEFFECT_NONE {
            let files = files_in(data.ok()?);
            with_app(|a| a.add_files(files));
        }
        Ok(())
    }
}

// ---- Starting with Windows ----

fn command() -> String { format!("\"{}\"", std::env::current_exe().unwrap_or_default().display()) }

// On at the first launch, and after that only repaired if the exe was moved. Turned off stays off.
pub fn should_register(first: bool, entry: Option<&str>) -> bool {
    first || entry.is_some_and(|e| !std::path::Path::new(e.trim_matches('"')).exists())
}

// True the first time, when it was just turned on.
pub fn register_startup() -> bool {
    let first = native::reg_number(SETTINGS, "StartupSet").is_none();
    if should_register(first, native::reg_text(RUN, "TinyNotch").as_deref()) { native::reg_set_text(RUN, "TinyNotch", &command()) }
    if first { native::reg_set_number(SETTINGS, "StartupSet", 1) }
    first
}

// ---- Tray ----

fn tray(hwnd: HWND) -> NOTIFYICONDATAW { NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() } }

pub fn add_tray(hwnd: HWND) {
    let mut t = tray(hwnd);
    t.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    t.uCallbackMessage = WM_TRAY;
    for (to, c) in t.szTip.iter_mut().zip("TinyNotch".encode_utf16()) { *to = c }
    unsafe {
        let module = GetModuleHandleW(None).unwrap_or_default();
        if let Ok(icon) = LoadImageW(Some(module.into()), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED) { t.hIcon = HICON(icon.0) }
        _ = Shell_NotifyIconW(NIM_ADD, &t);
    }
}

pub fn remove_tray(hwnd: HWND) { unsafe { _ = Shell_NotifyIconW(NIM_DELETE, &tray(hwnd)) } }

pub fn tray_menu(hwnd: HWND) {
    const CATCH: usize = 100;
    const STARTUP: usize = 101;
    const QUIT: usize = 102;
    let command = command();
    let starts = native::reg_text(RUN, "TinyNotch").as_ref() == Some(&command);
    let catches = catching();
    let screens = native::screens();
    let current = current_screen().map(|s| s.name);
    let picked = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, checked: bool| _ = AppendMenuW(menu, if checked { MF_CHECKED } else { MF_STRING }, id, &HSTRING::from(text));
        for (i, s) in screens.iter().enumerate() { add(i + 1, &format!("Show on display {}{}", i + 1, if s.primary { " (main)" } else { "" }), Some(&s.name) == current.as_ref()) }
        _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(CATCH, "Put new screenshots and downloads on the shelf", catches);
        add(STARTUP, "Start with Windows", starts);
        add(QUIT, "Quit", false);
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        _ = SetForegroundWindow(hwnd); // or the menu stays open when you click elsewhere
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None).0 as usize;
        _ = DestroyMenu(menu);
        picked
    };
    match picked {
        0 => {}
        CATCH => {
            native::reg_set_number(SETTINGS, "CatchFiles", !catches as u32);
            with_app(|a| a.watch(if catches { vec![] } else { native::catch_folders() }));
        }
        STARTUP => if starts { native::reg_delete(RUN, "TinyNotch") } else { native::reg_set_text(RUN, "TinyNotch", &command) },
        QUIT => unsafe { _ = DestroyWindow(hwnd) },
        n => {
            native::reg_set_text(SETTINGS, "Monitor", &screens[n - 1].name);
            with_app(|a| a.place());
        }
    }
}
