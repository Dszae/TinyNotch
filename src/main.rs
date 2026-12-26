#![windows_subsystem = "windows"]

#[allow(non_upper_case_globals)] // Windows names its constants that way
mod access;
mod app;
mod draw;
mod media;
mod native;
mod selftest;
mod shell;

use app::{with_app, App, APP, FRAME, H, W};
use native::{JOBS, WINDOW, WM_JOBS};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};
use std::{process, thread};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
use windows::Win32::System::Com::{CoInitializeSecurity, EOAC_NONE, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{IDropTarget, OleInitialize, RegisterDragDrop, RevokeDragDrop};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Accessibility::UiaRootObjectId;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---- Messages from scripts ----

// One pipe per Windows session, like the single-instance mutex.
fn pipe_name(test: bool) -> String {
    let mut session = 0;
    unsafe { _ = ProcessIdToSessionId(process::id(), &mut session) };
    format!(r"\\.\pipe\TinyNotch-{session}{}", if test { "-test" } else { "" })
}

// What the command line sends, or None if it's wrong. App::receive explains the format.
fn message(args: &[&str]) -> Option<String> {
    let text = |s: &str| (!s.trim().is_empty()).then(|| s.chars().take(200).collect::<String>());
    match args {
        ["--clear"] => Some("\n".into()),
        ["--show", s] => Some(format!("\n{}", text(s)?)),
        ["--show", s, "--progress", p] => Some(format!("{}\n{}", p.trim().parse::<i32>().ok()?, text(s)?)),
        _ => None,
    }
}

// False if the notch isn't running.
fn send(message: &str, test: bool) -> bool {
    let (name, start) = (pipe_name(test), Instant::now());
    loop {
        match OpenOptions::new().write(true).open(&name) {
            Ok(mut pipe) => return pipe.write_all(message.as_bytes()).and_then(|_| pipe.sync_all()).is_ok(), // waits until it's read
            Err(_) if start.elapsed() < Duration::from_secs(2) => thread::sleep(Duration::from_millis(50)),
            Err(_) => return false,
        }
    }
}

fn listen(test: bool) {
    let name = HSTRING::from(pipe_name(test));
    thread::spawn(move || loop {
        unsafe {
            let h = CreateNamedPipeW(&name, PIPE_ACCESS_INBOUND, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 0, 2048, 0, None);
            if h.is_invalid() { thread::sleep(Duration::from_secs(1)); continue }
            let mut pipe = File::from_raw_handle(h.0);
            if ConnectNamedPipe(h, None).is_err_and(|e| e.code() != ERROR_PIPE_CONNECTED.to_hresult()) { continue }
            // On its own thread, so a stuck sender doesn't block the next one.
            thread::spawn(move || {
                let mut buffer = [0; 2048]; // `message` caps the text, so one read gets all of it
                if let Ok(n) = pipe.read(&mut buffer) {
                    let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                    native::post(move |a| a.receive(&text));
                }
            });
        }
    });
}

// ---- The window ----

static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn window(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = || ((l.0 & 0xFFFF) as i16 as i32, (l.0 >> 16 & 0xFFFF) as i16 as i32);
    let mouse = |a: &App, (x, y): (i32, i32)| (x as f32 / a.scale as f32, y as f32 / a.scale as f32);
    match msg {
        WM_JOBS => {
            with_app(|a| while let Some(job) = { let j = JOBS.lock().unwrap().pop_front(); j } {
                job(a);
                if a.after.is_some() { native::wake(); break }
            });
        }
        WM_TIMER => {
            with_app(|a| a.on_timer(w.0));
            if w.0 == FRAME { _ = DwmFlush() } // keeps the animation in step with the screen
            if w.0 == app::TICK && !JOBS.lock().unwrap().is_empty() { native::wake() } // in case one came at a bad moment
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 });
            with_app(|a| { let (x, y) = mouse(a, at()); a.mouse_move(x, y, w.0 as u32 & MK_LBUTTON.0 != 0) });
        }
        WM_MOUSELEAVE => { with_app(|a| a.mouse_leave()); }
        WM_LBUTTONDOWN => { with_app(|a| { let (x, y) = mouse(a, at()); a.mouse_down(x, y) }); }
        WM_LBUTTONUP => { with_app(|a| { let (x, y) = mouse(a, at()); a.mouse_up(x, y) }); }
        WM_CAPTURECHANGED => { with_app(|a| a.release()); }
        WM_MOUSEWHEEL => {
            let (x, y) = at();
            let mut p = POINT { x, y };
            _ = ScreenToClient(hwnd, &mut p);
            with_app(|a| { let (x, y) = mouse(a, (p.x, p.y)); a.wheel(x, y, (w.0 >> 16) as i16 as f32) });
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE => native::post(|a| a.place()),
        WM_POWERBROADCAST => { native::post(|a| a.check_battery()); return LRESULT(1) }
        WM_GETOBJECT if l.0 as i32 == UiaRootObjectId => return access::answer(hwnd, w, l),
        shell::WM_TRAY => if l.0 as u32 == WM_RBUTTONUP { shell::tray_menu(hwnd) },
        WM_DESTROY => {
            _ = RevokeDragDrop(hwnd);
            shell::remove_tray(hwnd);
            drop(APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.take())));
            PostQuitMessage(0);
        }
        _ if msg == TASKBAR_CREATED.load(SeqCst) && msg != 0 => shell::add_tray(hwnd), // Explorer restarted
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    LRESULT(0)
}

fn run(test: Option<&str>) -> Result<i32> {
    unsafe {
        _ = CreateMutexW(None, true, if test.is_some() { w!("TinyNotchSelfTest") } else { w!("TinyNotch") })?; // open until the process ends
        if GetLastError() == ERROR_ALREADY_EXISTS { return Ok(0) }
        OleInitialize(None)?;
        // Reading the brightness needs this; without it Windows answers "access denied".
        _ = CoInitializeSecurity(None, -1, None, None, RPC_C_AUTHN_LEVEL_DEFAULT, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE, None);

        let class = WNDCLASSW { lpfnWndProc: Some(window), hInstance: GetModuleHandleW(None)?.into(), hCursor: LoadCursorW(None, IDC_ARROW)?, lpszClassName: w!("TinyNotch"), ..Default::default() };
        RegisterClassW(&class);
        // Tool window: not in Alt+Tab. No-activate: never takes keyboard focus. Layered: fully transparent pixels let clicks through.
        let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(style, w!("TinyNotch"), w!("TinyNotch"), WS_POPUP, 0, 0, W as i32, H as i32, None, None, Some(class.hInstance), None)?;
        WINDOW.store(hwnd.0 as isize, SeqCst);
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), SeqCst);
        let app = App::new(hwnd, test.is_some())?;
        APP.with(|a| *a.borrow_mut() = Some(app));
        with_app(|_| ()); // the first picture
        _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let target: IDropTarget = shell::DropTarget::default().into();
        RegisterDragDrop(hwnd, &target)?;
        shell::add_tray(hwnd);
        listen(test.is_some());
        native::wake(); // whatever arrived before the notch was ready
        if let Some(folder) = test { selftest::begin(folder.into()) }
        else if shell::register_startup() { native::post(|a| a.receive("\nStarts with Windows from now on")) }

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
        Ok(m.wParam.0 as i32)
    }
}

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
    process::exit(match args[..] {
        ["--show" | "--clear", ..] => match message(&args) { Some(m) => !send(&m, false) as i32, None => 2 },
        ["--selftest", folder] => run(Some(folder)).unwrap_or(1),
        _ => run(None).unwrap_or(1),
    });
}
