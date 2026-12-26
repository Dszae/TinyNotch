// TinyNotch.exe --selftest <folder>: drives the real window, saves a picture of each state, exit code 0 = passed.
use crate::app::*;
use crate::draw::Id;
use crate::{native, shell};
use std::fs;
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::thread::{self, sleep};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HWND, POINTL, RECT};
use windows::Win32::System::Com::{CoInitializeEx, IDataObject, COINIT_MULTITHREADED};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Test { dir: PathBuf, log: String, failed: i32 }

fn ms(n: u64) { sleep(Duration::from_millis(n)) }

// Runs something on the window's thread and waits for the answer.
fn ui<R: Send + 'static>(f: impl FnOnce(&mut App) -> R + Send + 'static) -> R {
    let (tx, rx) = channel();
    native::post(move |a| { let r = f(a); a.paint(); _ = tx.send(r) });
    rx.recv_timeout(Duration::from_secs(10)).expect("the window didn't answer")
}

fn until(done: impl Fn() -> bool) { for _ in 0..50 { if done() { return } ms(100) } }

fn height() -> f64 { ui(|a| a.size().1) }
fn click_through() -> bool { ui(|a| unsafe { GetWindowLongW(a.hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 }) }
fn texts() -> Vec<String> { ui(|a| a.items.iter().filter(|i| matches!(i.id, Id::Text(_))).map(|i| i.name.clone()).collect()) }
fn shows(text: &str) -> bool { texts().iter().any(|t| t == text) }
fn files() -> Vec<PathBuf> { ui(|a| a.files.clone()) }
fn slider(id: Id) -> Option<f64> { ui(move |a| a.items.iter().find(|i| i.id == id)?.value.map(|v| v.0)) }

// Presses the real button: where it is drawn, through the same code as the mouse.
fn click(id: Id) {
    let clicked = ui(move |a| {
        let r = a.items.iter().find(|i| i.id == id)?.rect;
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        a.mouse_down(x, y);
        a.mouse_up(x, y);
        a.mouse_leave();
        Some(())
    });
    assert!(clicked.is_some(), "{id:?} isn't on the notch");
}

fn post(args: &[&str]) -> bool {
    let sent = crate::send(&crate::message(args).unwrap(), true);
    ms(700);
    sent
}

pub fn begin(dir: PathBuf) {
    thread::spawn(move || {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        _ = fs::create_dir_all(&dir);
        let mut t = Test { dir, log: String::new(), failed: 0 };
        if catch_unwind(AssertUnwindSafe(|| t.run())).is_err() { t.check("no panic", false) }
        _ = fs::write(t.dir.join("result.txt"), &t.log);
        std::process::exit(t.failed);
    });
}

impl Test {
    fn check(&mut self, what: &str, ok: bool) {
        self.log += &format!("{} {what}\n", if ok { "PASS" } else { "FAIL" });
        self.failed += !ok as i32;
        _ = fs::write(self.dir.join("result.txt"), &self.log); // survives a crash
    }

    fn snap(&mut self, name: &str) {
        let path = self.dir.join(format!("{name}.png"));
        let saved = ui(move |a| a.snapshot().and_then(|p| native::save_png(&path, &p)).is_ok());
        if !saved { self.check(&format!("saves {name}.png"), false) }
    }

    fn run(&mut self) {
        self.rules();
        ms(1500);
        self.snap("1-idle");
        ui(|a| a.tuck(true));
        ms(700);
        self.check(&format!("tucks to a line, height {}", height()), height() <= 4.0);
        self.check("line lets clicks through", click_through());
        self.snap("1-tucked");
        ui(|a| a.expand());
        ms(700);
        self.check("opens from the line", height() == 238.0 && !click_through());
        ui(|a| a.collapse());
        ms(700);
        self.check("goes back to the line", height() <= 4.0 && click_through());
        ui(|a| a.tuck(false));
        ms(700);
        self.check("untucks", height() >= 20.0 && !click_through());

        let (a, b, folder) = (self.dir.join("Budget 2026.txt"), self.dir.join("photo.png"), self.dir.join("Folder"));
        fs::write(&a, "x").unwrap();
        fs::write(&b, "x").unwrap();
        fs::create_dir_all(&folder).unwrap();
        let list = vec![a.clone(), PathBuf::from(a.to_string_lossy().to_uppercase()), b.clone(), folder.clone(), r"C:\missing\nope.txt".into()];
        self.drops(&list);
        let again = b.clone();
        ui(move |n| n.add_files(vec![again]));
        self.check("shelf keeps real files once", files() == [a.clone(), b.clone(), folder.clone()]);
        ms(700);
        self.snap("2-files");

        ui(|a| a.expand());
        ms(700);
        self.snap("3-expanded");
        self.levels();
        click(Id::TimerMore);
        self.check("timer adjusts", shows("15 min"));
        self.screen_reader();
        ms(1900); // the display refreshes every half second
        self.check("timer counts down", texts().iter().any(|t| t.starts_with("14:5")));
        self.snap("4-expanded-timer");
        // The first chip holds all three files.
        ui(|n| n.mouse_move(97.0, 170.0, false));
        click(Id::Remove(0));
        self.check("shelf empties without touching files", files().is_empty() && a.exists() && b.exists() && folder.exists());
        ui(|a| a.collapse());
        ms(700);
        self.snap("5-timer");
        ui(|a| a.tuck(true));
        ms(700);
        self.check("tucked timer stays readable and lets clicks through", texts().iter().any(|t| t.starts_with("14:")) && height() > 15.0 && click_through());
        self.snap("5-timer-tucked");
        ui(|a| { a.tuck(false); a.expand() });
        ms(700);
        click(Id::TimerCancel);
        self.check("timer cancels", ui(|a| a.timer_end.is_none()));
        ui(|a| { a.collapse(); a.start_timer(Duration::from_secs(1)) });
        ms(2300);
        self.check("timer finishes", ui(|a| a.timer_end.is_none()) && shows("Time's up"));
        self.snap("6-timer-done");

        self.check("message arrives", post(&["--show", "Claude needs\r\nyour answer"]) && shows("Claude needs your answer"));
        self.snap("7-message");
        post(&["--show", "A message far too long to fit in the notch without being cut off somewhere"]);
        self.snap("7-message-long");
        ms(6500);
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis();
        self.catching(&self.dir.join(format!("Downloads {stamp}")), &a);
        let manual = a.clone();
        ui(move |n| { n.add_files(vec![manual]); n.start_timer(Duration::from_secs(900)) });
        self.check("progress arrives", post(&["--show", "Rendering नेपाली video", "--progress", "60"]) && shows("Rendering नेपाली video") && shows("60%"));
        self.snap("8-progress");
        ui(|a| a.expand());
        ms(700);
        self.snap("8-progress-expanded");
        ui(|a| { a.collapse(); a.tuck(true) });
        ms(700);
        self.check("tucked progress lets clicks through", height() > 15.0 && click_through());
        self.snap("8-progress-tucked");
        ui(|a| a.tuck(false));
        post(&["--show", "Rendering", "--progress", "100"]);
        self.check("100 finishes", shows("Rendering") && !shows("60%"));
        until(|| ui(|a| !a.hud_on));
        post(&["--show", "Again", "--progress", "-5"]);
        self.check("progress stays in range", shows("0%"));
        post(&["--clear"]);
        self.check("clears", !shows("Again"));
        let media = ui(|a| format!("media: {} / {}, playing {}, {} of {}, art {}", a.media.title, a.media.artist, a.media.playing, clock(a.media.position()), clock(a.media.length), a.media.art.is_some()));
        self.check(&media, true);
    }

    fn rules(&mut self) {
        self.check("clock", clock(65.9) == "1:05" && clock(3725.0) == "1:02:05" && clock(0.0) == "0:00");
        self.check("timer steps", step(5, true) == 10 && step(4, true) == 5 && step(5, false) == 4 && step(10, false) == 5 && step(1, false) == 1 && step(180, true) == 180);
        self.check("low battery warns once per mark", crossed_low(21, 20) && !crossed_low(20, 19) && crossed_low(11, 9) && !crossed_low(-1, 15));
        let here = std::env::current_exe().unwrap();
        let on = shell::should_register;
        self.check("starts with Windows once, and stays off if turned off", on(true, None) && !on(false, None) && !on(false, here.to_str()) && on(false, Some("\"C:\\moved\\TinyNotch.exe\"")));
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let screen = r(0, 0, 1920, 1080);
        self.check("fullscreen vs maximized", covers_screen(screen, screen, false, false) && !covers_screen(r(-8, -8, 1928, 1088), screen, true, true) && !covers_screen(r(0, 0, 1920, 1040), screen, false, false));
        let m = crate::message;
        self.check("command line", m(&["--show", "Hi"]).as_deref() == Some("\nHi") && m(&["--show", "Hi", "--progress", "60"]).as_deref() == Some("60\nHi") && m(&["--clear"]).as_deref() == Some("\n")
            && m(&["--show"]).is_none() && m(&["--show", " "]).is_none() && m(&["--show", "Hi", "--progress", "x"]).is_none() && m(&["--show", &"x".repeat(999)]).unwrap().len() == 201);
    }

    // Drops files the way Explorer does, allowing every effect.
    fn drops(&mut self, list: &[PathBuf]) {
        let list = list.to_vec();
        let (tx, rx) = channel();
        ui(move |a| a.after = Some(Box::new(move || {
            let effect = (|| unsafe {
                let data: IDataObject = shell::data_with(&list)?;
                let target: IDropTarget = shell::DropTarget::default().into();
                let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
                target.DragEnter(&data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut effect)?;
                effect |= DROPEFFECT_MOVE;
                target.Drop(&data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut effect)?;
                windows::core::Result::Ok(effect)
            })();
            _ = tx.send(effect.ok());
        })));
        let effect = rx.recv_timeout(Duration::from_secs(10)).ok().flatten();
        self.check("a drop opens the notch and never answers move", effect == Some(DROPEFFECT_COPY) && ui(|a| a.expanded));
        ui(|a| a.collapse());
    }

    // Finds and presses the start button from outside, like Narrator does.
    fn screen_reader(&mut self) {
        let hwnd = native::WINDOW.load(std::sync::atomic::Ordering::SeqCst);
        let found = (|| unsafe {
            let uia: IUIAutomation = windows::Win32::System::Com::CoCreateInstance(&CUIAutomation, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER)?;
            let root = uia.ElementFromHandle(HWND(hwnd as _))?;
            let named = |name: &str| root.FindFirst(TreeScope_Descendants, &uia.CreatePropertyCondition(UIA_NamePropertyId, &name.into())?);
            let volume = named("Volume")?.CurrentControlType()? == UIA_SliderControlTypeId;
            let start: IUIAutomationInvokePattern = named("Start timer")?.GetCurrentPatternAs(UIA_InvokePatternId)?;
            start.Invoke()?;
            windows::core::Result::Ok(volume)
        })();
        self.check(&format!("screen readers can use it: {found:?}"), found == Ok(true));
    }

    // Nudges the real volume and brightness by 3% and puts them back.
    fn levels(&mut self) {
        let nudge = |x: f64| if x > 0.5 { x - 0.03 } else { x + 0.03 };
        let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 0.011);
        match ui(|a| a.audio.read()) {
            Some((was, false)) => {
                let starts = near(slider(Id::Volume), was);
                ui(move |a| a.set_volume(nudge(was)));
                ms(500);
                let sets = near(ui(|a| a.audio.read()).map(|v| v.0), nudge(was)) && near(slider(Id::Volume), nudge(was));
                ui(move |a| a.audio.set(was));
                self.check("volume slider starts at the real level", starts);
                self.check("sets the volume", sets);
            }
            _ => self.check("volume skipped: no speakers or muted", true),
        }
        match native::brightness() {
            Some(was) => {
                let starts = near(slider(Id::Brightness), was);
                ui(move |a| { a.set_brightness(0.5); a.set_brightness(nudge(was)) }); // the first is skipped over
                ms(1500);
                let sets = near(native::brightness(), nudge(was)) && near(slider(Id::Brightness), nudge(was));
                ui(move |a| a.set_brightness(was));
                self.check("brightness slider starts at the real level", starts);
                self.check("sets the brightness", sets);
            }
            None => self.check("brightness skipped, slider hidden", slider(Id::Brightness).is_none()),
        }
        ms(1000);
    }

    fn catching(&mut self, downloads: &Path, manual: &Path) {
        fs::create_dir_all(downloads).unwrap();
        let at = |name: &str| downloads.join(name);
        fs::write(at("old.txt"), "x").unwrap();
        let (m, folders) = (manual.to_path_buf(), vec![downloads.to_path_buf(), at("missing")]);
        ui(move |a| { a.add_files(vec![m]); a.watch(folders) });
        ms(100); // the watching thread needs a moment to start

        fs::write(at("empty.txt"), "").unwrap();
        fs::write(at("movie.mp4.crdownload"), "x").unwrap();
        fs::write(at("hidden.txt"), "x").unwrap();
        unsafe { windows::Win32::Storage::FileSystem::SetFileAttributesW(&windows::core::HSTRING::from(at("hidden.txt").as_path()), windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN).unwrap() };
        fs::create_dir(at("folder")).unwrap();
        fs::rename(at("old.txt"), at("renamed.txt")).unwrap();
        let mut slow = fs::File::create(at("slow.zip")).unwrap();
        slow.write_all(b"half").unwrap();
        ms(1800);
        self.check("leaves unfinished files alone", files().len() == 1);
        drop(slow);
        fs::rename(at("movie.mp4.crdownload"), at("movie.mp4")).unwrap();
        until(|| files().len() == 3);
        let f = files();
        self.check("catches finished downloads", f.len() == 3 && f.contains(&at("slow.zip")) && f.contains(&at("movie.mp4")));

        native::save_png(&at("shot.png"), &native::Image { w: 200, h: 100, pixels: [0x90, 0x90, 0x90, 255].repeat(200 * 100) }).unwrap();
        until(|| files()[0] == at("shot.png"));
        let p = native::preview(&at("shot.png"));
        self.check("newest first, images get a preview", files()[0] == at("shot.png") && p.is_some_and(|p| p.w > p.h) && native::preview(&at("movie.mp4")).is_none());
        fs::write(at("broken.png"), "not a picture").unwrap();
        until(|| files()[0] == at("broken.png"));
        self.check("a broken image is still caught", files()[0] == at("broken.png") && native::preview(&at("broken.png")).is_none());
        self.snap("9-caught");
        ui(|a| a.expand());
        ms(700);
        self.snap("9-caught-expanded");
        ui(|a| a.collapse());

        let new = [at("1.txt"), at("2.txt"), at("3.txt")];
        for n in &new { fs::write(n, "x").unwrap() }
        until(|| { let f = files(); new.iter().all(|n| f.contains(n)) });
        let f = files();
        self.check("keeps the last five and what you dropped", f.len() == 6 && f.contains(&manual.to_path_buf()) && !f.contains(&at("slow.zip")) && at("slow.zip").exists());
        fs::remove_file(at("3.txt")).unwrap();
        until(|| files().len() == 5);
        self.check("forgets a deleted file", files().len() == 5 && !files().contains(&at("3.txt")));
        ui(|a| a.watch(vec![]));
        fs::write(at("off.txt"), "x").unwrap();
        ms(1800);
        self.check("off means off", files().len() == 5);
        ui(|a| { let all = a.files.clone(); a.remove_files(&all) });
        ms(2700); // lets the last message close
    }
}
