// Volume, brightness, pictures, folders, registry and other Windows calls.
use crate::app::App;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::{mpsc::{channel, Sender}, Arc, Mutex};
use std::{ptr, thread};
use windows::core::*;
use windows::Storage::Streams::IRandomAccessStreamWithContentType;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::Audio::{Endpoints::*, *};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::Win32::System::Wmi::*;
use windows::Win32::System::IO::CancelIoEx;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ---- Running things on the window's thread ----

pub const WM_JOBS: u32 = WM_APP + 1;
pub static WINDOW: AtomicIsize = AtomicIsize::new(0);
type Job = Box<dyn FnOnce(&mut App) + Send>;
pub static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());

pub fn post(job: impl FnOnce(&mut App) + Send + 'static) {
    JOBS.lock().unwrap().push_back(Box::new(job));
    wake();
}

pub fn wake() { unsafe { _ = PostMessageW(Some(HWND(WINDOW.load(SeqCst) as _)), WM_JOBS, WPARAM(0), LPARAM(0)) } }

// ---- Displays and windows ----

pub struct Screen { pub name: String, pub rect: RECT, pub primary: bool }

pub fn screens() -> Vec<Screen> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO).as_bool() {
            (*(list.0 as *mut Vec<Screen>)).push(Screen { name: from_wide(&info.szDevice), rect: info.monitorInfo.rcMonitor, primary: info.monitorInfo.dwFlags & 1 != 0 });
        }
        true.into()
    }
    let mut list: Vec<Screen> = vec![];
    unsafe { _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut list as *mut _ as isize)) };
    list
}

pub fn from_wide(s: &[u16]) -> String { String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or(&[])) }

pub fn class_name(h: HWND) -> String {
    let mut s = [0; 256];
    let n = unsafe { GetClassNameW(h, &mut s) };
    String::from_utf16_lossy(&s[..n as usize])
}

pub fn scale_at(x: i32, y: i32) -> f64 {
    let (mut dx, mut dy) = (96, 96);
    unsafe { _ = GetDpiForMonitor(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    dx as f64 / 96.0
}

// ---- Registry ----

pub const SETTINGS: &str = r"Software\TinyNotch";
pub const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn reg_text(key: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)) }.ok().ok()?;
    Some(from_wide(&buf))
}

pub fn reg_number(key: &str, name: &str) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut value as *mut _ as _), Some(&mut size)) }.ok().ok()?;
    Some(value)
}

pub fn reg_set_text(key: &str, name: &str, value: &str) {
    let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
    unsafe { _ = RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2) };
}

pub fn reg_set_number(key: &str, name: &str, value: u32) {
    unsafe { _ = RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), REG_DWORD.0, Some(&value as *const _ as _), 4) };
}

pub fn reg_delete(key: &str, name: &str) { unsafe { _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) }; }

// ---- Watching folders ----

// Downloads and Screenshots, wherever the user or OneDrive moved them.
pub fn catch_folders() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = vec![];
    for id in [FOLDERID_Downloads, FOLDERID_Screenshots] {
        unsafe {
            let Ok(p) = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) else { continue };
            let path = PathBuf::from(OsString::from_wide(p.as_wide()));
            CoTaskMemFree(Some(p.0 as _));
            if !found.contains(&path) { found.push(path) }
        }
    }
    found
}

pub struct Watcher { folder: Arc<File>, stop: Arc<AtomicBool> }

impl Watcher {
    // Calls back with the old name (for a rename) and the new path of every file that shows up.
    pub fn new(folder: &Path, seen: impl Fn(Option<PathBuf>, PathBuf) + Send + 'static) -> Option<Watcher> {
        if !folder.is_dir() { return None }
        let file = OpenOptions::new().access_mode(FILE_LIST_DIRECTORY.0).share_mode(7).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(folder).ok()?;
        let w = Watcher { folder: Arc::new(file), stop: Arc::default() };
        let (file, stop, root) = (w.folder.clone(), w.stop.clone(), folder.to_path_buf());
        thread::spawn(move || {
            let mut buf = vec![0u32; 4096]; // u32 because the records are aligned to 4 bytes
            let mut old = None;
            while !stop.load(SeqCst) {
                let mut n = 0;
                let h = HANDLE(file.as_raw_handle());
                if unsafe { ReadDirectoryChangesW(h, buf.as_mut_ptr() as _, buf.len() as u32 * 4, false, FILE_NOTIFY_CHANGE_FILE_NAME, Some(&mut n), None, None) }.is_err() { return }
                let mut at = 0;
                while n > 0 {
                    // SAFETY: Windows filled the buffer with a chain of records that ends at a zero offset.
                    let (next, action, name) = unsafe {
                        let r = (buf.as_ptr() as *const u8).add(at) as *const FILE_NOTIFY_INFORMATION;
                        let name = std::slice::from_raw_parts(ptr::addr_of!((*r).FileName) as *const u16, (*r).FileNameLength as usize / 2);
                        ((*r).NextEntryOffset, (*r).Action, root.join(OsString::from_wide(name)))
                    };
                    match action {
                        FILE_ACTION_ADDED => seen(None, name),
                        FILE_ACTION_RENAMED_OLD_NAME => old = Some(name),
                        FILE_ACTION_RENAMED_NEW_NAME => seen(old.take(), name),
                        _ => {}
                    }
                    if next == 0 { break }
                    at += next as usize;
                }
            }
        });
        Some(w)
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        unsafe { _ = CancelIoEx(HANDLE(self.folder.as_raw_handle()), None) };
    }
}

// ---- Pictures ----

pub struct Image { pub w: u32, pub h: u32, pub pixels: Vec<u8> } // premultiplied BGRA

fn wic() -> Result<IWICImagingFactory> { unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) } }

fn size(s: &IWICBitmapSource) -> Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    unsafe { s.GetSize(&mut w, &mut h)? };
    Ok((w, h))
}

fn to_image(wic: &IWICImagingFactory, source: &IWICBitmapSource, w: u32, h: u32) -> Result<Image> {
    unsafe {
        let small = wic.CreateBitmapScaler()?;
        small.Initialize(source, w.max(1), h.max(1), WICBitmapInterpolationModeFant)?;
        let c = wic.CreateFormatConverter()?;
        c.Initialize(&small, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (w, h) = size(&c.cast()?)?;
        let mut pixels = vec![0; (w * h * 4) as usize];
        c.CopyPixels(ptr::null(), w * 4, &mut pixels)?;
        Ok(Image { w, h, pixels })
    }
}

pub fn load_art(stream: &IRandomAccessStreamWithContentType) -> Result<Image> {
    unsafe {
        let wic = wic()?;
        let stream: IStream = CreateStreamOverRandomAccessStream(stream)?;
        let frame: IWICBitmapSource = wic.CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?.cast()?;
        let (w, h) = size(&frame)?;
        let to = h.min(264); // 88 units at 300% scaling
        to_image(&wic, &frame, (w as u64 * to as u64 / h.max(1) as u64) as u32, to)
    }
}

// A small picture of an image file, or None for anything else.
pub fn preview(path: &Path) -> Option<Image> {
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    if !["png", "jpg", "jpeg", "gif", "bmp", "webp"].contains(&kind.as_str()) { return None }
    let file = File::open(path).ok()?;
    // Any error is a broken image or a missing codec: the normal icon will do.
    unsafe {
        let wic = wic().ok()?;
        let decoder = wic.CreateDecoderFromFileHandle(file.as_raw_handle() as usize, ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame: IWICBitmapSource = decoder.GetFrame(0).ok()?.cast().ok()?;
        let (w, h) = size(&frame).ok()?;
        if w as u64 * h as u64 > 25_000_000 { return None } // too slow to decode on the UI thread
        let long = w.max(h).max(1);
        to_image(&wic, &frame, w * 64 / long, h * 64 / long).ok()
    }
}

pub fn file_icon(path: &Path) -> Option<Image> {
    unsafe {
        let mut info = SHFILEINFOW::default();
        SHGetFileInfoW(&HSTRING::from(path), FILE_FLAGS_AND_ATTRIBUTES(0), Some(&mut info), size_of::<SHFILEINFOW>() as u32, SHGFI_ICON);
        if info.hIcon.is_invalid() { return None }
        let image = (|| {
            let wic = wic()?;
            let icon: IWICBitmapSource = wic.CreateBitmapFromHICON(info.hIcon)?.cast()?;
            let (w, h) = size(&icon)?;
            to_image(&wic, &icon, w, h)
        })();
        _ = DestroyIcon(info.hIcon);
        image.ok()
    }
}

pub fn save_png(path: &Path, image: &Image) -> Result<()> {
    unsafe {
        let wic = wic()?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, ptr::null_mut())?;
        let frame = frame.unwrap();
        frame.Initialize(None)?;
        frame.SetSize(image.w, image.h)?;
        frame.SetPixelFormat(&mut GUID_WICPixelFormat32bppBGRA.clone())?;
        frame.WritePixels(image.h, image.w * 4, &image.pixels)?;
        frame.Commit()?;
        encoder.Commit()
    }
}

// ---- Volume ----

// Reports volume changes and switches of the default speaker.
#[implement(IAudioEndpointVolumeCallback, IMMNotificationClient)]
struct AudioEvents;

impl IAudioEndpointVolumeCallback_Impl for AudioEvents_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        let (muted, level) = unsafe { ((*data).bMuted.as_bool(), (*data).fMasterVolume as f64) };
        post(move |a| a.volume_changed(level, muted));
        Ok(())
    }
}

impl IMMNotificationClient_Impl for AudioEvents_Impl {
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eMultimedia { post(|a| a.audio.attach()) }
        Ok(())
    }
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> { Ok(()) }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> { Ok(()) }
}

// The volume and live output level of whatever the default speaker is.
pub struct Audio {
    devices: IMMDeviceEnumerator,
    volume: Option<IAudioEndpointVolume>,
    meter: Option<IAudioMeterInformation>,
    on_volume: IAudioEndpointVolumeCallback,
    on_device: IMMNotificationClient,
}

impl Audio {
    pub fn new() -> Result<Audio> {
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let on_volume: IAudioEndpointVolumeCallback = AudioEvents.into();
            let on_device: IMMNotificationClient = on_volume.cast()?;
            devices.RegisterEndpointNotificationCallback(&on_device)?;
            let mut a = Audio { devices, volume: None, meter: None, on_volume, on_device };
            a.attach();
            Ok(a)
        }
    }

    pub fn attach(&mut self) {
        unsafe {
            if let Some(v) = self.volume.take() { _ = v.UnregisterControlChangeNotify(&self.on_volume) } // the old device may already be unplugged
            self.meter = None;
            let Ok(device) = self.devices.GetDefaultAudioEndpoint(eRender, eMultimedia) else { return }; // no speakers
            // Can fail if it's unplugged between the calls; the next device change re-attaches.
            self.meter = device.Activate(CLSCTX_ALL, None).ok();
            self.volume = device.Activate(CLSCTX_ALL, None).ok();
            if let Some(v) = &self.volume { _ = v.RegisterControlChangeNotify(&self.on_volume) }
        }
    }

    pub fn peak(&self) -> f64 { self.meter.as_ref().and_then(|m| unsafe { m.GetPeakValue().ok() }).unwrap_or(0.0) as f64 }

    // The level and whether it's muted, or None without speakers.
    pub fn read(&self) -> Option<(f64, bool)> {
        let v = self.volume.as_ref()?;
        unsafe { Some((v.GetMasterVolumeLevelScalar().ok()? as f64, v.GetMute().ok()?.as_bool())) }
    }

    // Unmutes too, like the Windows slider.
    pub fn set(&self, level: f64) {
        let Some(v) = &self.volume else { return };
        unsafe {
            _ = v.SetMasterVolumeLevelScalar(level as f32, ptr::null());
            _ = v.SetMute(false, ptr::null());
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        unsafe {
            if let Some(v) = &self.volume { _ = v.UnregisterControlChangeNotify(&self.on_volume) }
            _ = self.devices.UnregisterEndpointNotificationCallback(&self.on_device);
        }
    }
}

// ---- Brightness ----

fn wmi() -> Result<IWbemServices> {
    unsafe {
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let none = BSTR::new();
        locator.ConnectServer(&BSTR::from(r"root\wmi"), &none, &none, &none, 0, &none, None)
    }
}

fn next(list: &IEnumWbemClassObject) -> Option<IWbemClassObject> {
    let (mut found, mut n) = ([None], 0);
    unsafe { _ = list.Next(WBEM_INFINITE, &mut found, &mut n) };
    found[0].take()
}

fn query(wmi: &IWbemServices, q: &str) -> Result<IEnumWbemClassObject> {
    unsafe { wmi.ExecQuery(&BSTR::from("WQL"), &BSTR::from(q), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None) }
}

fn property(o: &IWbemClassObject, name: PCWSTR) -> Result<VARIANT> {
    let mut v = VARIANT::default();
    unsafe { o.Get(name, 0, &mut v, None, None)? };
    Ok(v)
}

// None on screens Windows can't dim, such as most external monitors. Slow, so not for the window's thread.
pub fn brightness() -> Option<f64> {
    let list = query(&wmi().ok()?, "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active = TRUE").ok()?;
    let v = property(&next(&list)?, w!("CurrentBrightness")).ok()?;
    Some(i32::try_from(&v).ok()? as f64 / 100.0)
}

fn set_brightness(level: f64) -> Result<()> {
    let wmi = wmi()?;
    let class = BSTR::from("WmiMonitorBrightnessMethods");
    let method = BSTR::from("WmiSetBrightness");
    unsafe {
        let (mut object, mut input) = (None, None);
        wmi.GetObject(&class, WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut object), None)?;
        let Some(object) = object else { return Ok(()) };
        object.GetMethod(&method, 0, &mut input, ptr::null_mut())?;
        let Some(input) = input else { return Ok(()) };
        let input = input.SpawnInstance(0)?;
        input.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
        input.Put(w!("Brightness"), 0, &VARIANT::from((level * 100.0).round() as u8), 0)?;
        let list = query(&wmi, "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE")?;
        while let Some(screen) = next(&list) {
            let path = BSTR::try_from(&property(&screen, w!("__PATH"))?)?;
            wmi.ExecMethod(&path, &method, WBEM_GENERIC_FLAG_TYPE(0), None, &input, None, None)?;
        }
    }
    Ok(())
}

// Sends a level to set it, or None to read it. Setting is slow, so it skips to the newest value while dragging.
pub fn start_brightness() -> Sender<Option<f64>> {
    let (tx, rx) = channel::<Option<f64>>();
    thread::spawn(move || {
        while let Ok(first) = rx.recv() {
            let all: Vec<_> = [first].into_iter().chain(rx.try_iter()).collect();
            if let Some(level) = all.iter().flatten().last() { _ = set_brightness(*level) } // fails if the screen was just unplugged
            if all.contains(&None) {
                let level = brightness();
                post(move |a| a.show_brightness(level));
            }
        }
    });
    // Desktops with external monitors have no brightness events; the thread just ends there.
    thread::spawn(|| {
        let Ok(wmi) = wmi() else { return };
        let events = unsafe { wmi.ExecNotificationQuery(&BSTR::from("WQL"), &BSTR::from("SELECT * FROM WmiMonitorBrightnessEvent"), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None) };
        let Ok(events) = events else { return };
        while let Some(e) = next(&events) {
            if let Ok(level) = property(&e, w!("Brightness")).and_then(|v| i32::try_from(&v)) { post(move |a| a.brightness_changed(level as f64 / 100.0)) }
        }
    });
    tx
}
