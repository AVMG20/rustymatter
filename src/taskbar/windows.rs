//! Win32: the app's identity for notifications, the overlay badge on the taskbar button, and the
//! taskbar flash. All calls run on the main thread (GPUI's UI thread, where COM is initialized).

use std::cell::RefCell;
use std::path::PathBuf;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegSetValueExW};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetCurrentProcessExplicitAppUserModelID, SetWindowSubclass, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetForegroundWindow, GetSystemMetrics, HICON,
    ICONINFO, RegisterWindowMessageW, SM_CXSMICON, WM_NCDESTROY,
};
use windows::core::{HSTRING, PCWSTR, w};

/// The AppUserModelID: groups the windows on the taskbar and names the app on notifications.
pub const APP_ID: &str = "dev.rustymatter.app";
const APP_NAME: &str = "Rustymatter";

/// Registers the app's identity before any window exists: the process gets [`APP_ID`], and
/// `HKCU\Software\Classes\AppUserModelId\<APP_ID>` gives notifications the name "Rustymatter"
/// and the app icon (without it Windows shows toasts of an unpackaged exe as another app's).
/// Returns whether the registration exists, so notifications may use [`APP_ID`].
pub fn register_app_id() -> bool {
    unsafe {
        if let Err(e) = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)) {
            log::warn!("taskbar: app id: {e}");
        }
    }
    let icon = write_icon();
    let path = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{APP_ID}"));
    let mut key = HKEY::default();
    let created =
        unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, &path, None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut key, None) };
    if created.is_err() {
        log::warn!("taskbar: registering the app id: {created:?}");
        return false;
    }
    let mut ok = set_string(key, "DisplayName", APP_NAME);
    if let Some(icon) = icon {
        ok &= set_string(key, "IconUri", &icon.to_string_lossy());
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
    ok
}

fn set_string(key: HKEY, name: &str, value: &str) -> bool {
    let data: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(u16::to_le_bytes).collect();
    let result = unsafe { RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(&data)) };
    if result.is_err() {
        log::warn!("taskbar: registry value {name}: {result:?}");
    }
    result.is_ok()
}

/// The app icon as a PNG next to the app's data (notifications read it from disk).
fn write_icon() -> Option<PathBuf> {
    const ICON: &[u8] = include_bytes!("../../assets/icon/AppIcon.png");
    let dir = rustymatter_store::db::app_support_dir(false);
    let path = dir.join("notification-icon.png");
    if std::fs::read(&path).ok().as_deref() != Some(ICON)
        && let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, ICON))
    {
        log::warn!("taskbar: writing the notification icon: {e}");
        return None;
    }
    Some(path)
}

/// A badge to show: the label drawn on it ("" for a plain dot) and its screen-reader text.
#[derive(Clone, PartialEq)]
struct Badge {
    label: String,
    description: String,
}

struct Overlay {
    list: ITaskbarList3,
    /// The badge every window should show (`None`: no badge).
    want: Option<Badge>,
    /// Windows whose button shows `want` (cleared for a window whose button was recreated).
    shown: Vec<isize>,
    /// Windows that report their taskbar button being (re)created to [`subclass_proc`].
    watched: Vec<isize>,
}

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

fn with_list<R>(f: impl FnOnce(&mut Overlay) -> R) -> Option<R> {
    OVERLAY.with(|cell| {
        // Busy: a COM call below pumps messages, so the subclass proc can run inside it.
        let mut slot = cell.try_borrow_mut().ok()?;
        if slot.is_none() {
            let list: ITaskbarList3 = unsafe {
                // GPUI already initialized COM on this thread; this only adds a reference then.
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            }
            .map_err(|e| log::warn!("taskbar: {e}"))
            .ok()?;
            if let Err(e) = unsafe { list.HrInit() } {
                log::warn!("taskbar: {e}");
                return None;
            }
            *slot = Some(Overlay { list, want: None, shown: Vec::new(), watched: Vec::new() });
        }
        slot.as_mut().map(f)
    })
}

/// Shows `text` ([`crate::notify::badge_text`]: a count, "•", or nothing) as the overlay badge
/// of every window's taskbar button. A window whose button doesn't exist yet, or was recreated
/// (Explorer restarted), gets it when Windows says the button is there.
pub fn set_badge(hwnds: &[isize], text: Option<&str>) {
    let want = text.map(|t| {
        let label = super::badge::label(t);
        let description = if label.is_empty() { "Unread messages".to_owned() } else { format!("{t} mentions") };
        Badge { label, description }
    });
    with_list(|o| {
        if o.want != want {
            o.want = want;
            o.shown.clear();
        }
        o.shown.retain(|h| hwnds.contains(h));
        for &h in hwnds {
            watch(o, h);
            if !o.shown.contains(&h) {
                apply(o, h);
            }
        }
    });
}

/// Sets the wanted badge on one window's button.
fn apply(o: &mut Overlay, h: isize) {
    let hwnd = HWND(h as *mut _);
    let result = match &o.want {
        None => unsafe { o.list.SetOverlayIcon(hwnd, HICON::default(), PCWSTR::null()) },
        Some(badge) => {
            let Some(icon) = badge_icon(&badge.label) else { return };
            let result = unsafe { o.list.SetOverlayIcon(hwnd, icon, &HSTRING::from(badge.description.as_str())) };
            // The taskbar keeps its own copy.
            unsafe {
                let _ = DestroyIcon(icon);
            }
            result
        }
    };
    match result {
        Ok(()) => o.shown.push(h),
        Err(e) => log::debug!("taskbar: overlay not set yet: {e}"),
    }
}

/// The message Windows sends a window when its taskbar button is created or recreated; the
/// overlay must be set (again) after it.
fn taskbar_created() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) })
}

fn watch(o: &mut Overlay, h: isize) {
    if o.watched.contains(&h) {
        return;
    }
    taskbar_created();
    if unsafe { SetWindowSubclass(HWND(h as *mut _), Some(subclass_proc), SUBCLASS_ID, 0) }.as_bool() {
        o.watched.push(h);
    }
}

const SUBCLASS_ID: usize = 0x7275_7374;

unsafe extern "system" fn subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let h = hwnd.0 as isize;
    if msg == taskbar_created() {
        with_list(|o| {
            o.shown.retain(|s| *s != h);
            apply(o, h);
        });
    } else if msg == WM_NCDESTROY {
        with_list(|o| {
            o.shown.retain(|s| *s != h);
            o.watched.retain(|s| *s != h);
        });
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// The badge as an icon at the small-icon size (16 px at 100% scaling, larger on HiDPI).
fn badge_icon(label: &str) -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
    let rgba = super::badge::render(label, size);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            // Negative: rows top to bottom, like `render`.
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    unsafe {
        let color = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(color.into());
            return None;
        }
        // BGRA, straight alpha (what a 32-bit icon expects).
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, rgba.len());
        for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(rgba.as_chunks::<4>().0) {
            *d = [s[2], s[1], s[0], s[3]];
        }
        // The mask is ignored for 32-bit color with alpha, but must exist (zeroed: opaque where
        // a path drops the alpha). Rows of a 1-bit bitmap are padded to 16 bits.
        let mask_bits = vec![0u8; size.div_ceil(16) as usize * 2 * size as usize];
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask_bits.as_ptr().cast()));
        let icon_info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&icon_info);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

/// Flashes the taskbar buttons of windows that aren't in front until one is brought forward
/// (the Dock bounce on macOS).
pub fn flash(hwnds: &[isize]) {
    let front = unsafe { GetForegroundWindow() };
    for &h in hwnds {
        let hwnd = HWND(h as *mut _);
        if hwnd == front {
            continue;
        }
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 0,
            dwTimeout: 0,
        };
        unsafe {
            let _ = FlashWindowEx(&info);
        }
    }
}
