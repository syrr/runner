#[cfg(not(test))]
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use gpui::{div, prelude::FluentBuilder, px, Div, ParentElement, Styled, Window};

use crate::theme;

pub(crate) use super::desktop::*;

// Windows 10 draws the window's 1px frame border in the nonclient area, and the hidden
// titlebar leaves none along the top edge; Windows 11 draws the border over the whole window.
static WINDOWS_10: LazyLock<bool> = LazyLock::new(|| {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|build| build.parse::<u32>().ok())
        .is_some_and(|build| build < 22000)
});

pub(crate) fn system_reduce_motion() -> bool {
    use std::ffi::c_void;
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut animations_enabled = BOOL(1);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut animations_enabled as *mut BOOL).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
        )
        .is_ok()
    };
    ok && !animations_enabled.as_bool()
}

// The native side borders blend with the desktop behind the window, not with the caption bar,
// so an opaque line can only approximate them. Match the state DWM draws them in — accent color
// when it is applied to window borders, otherwise the light/dark default, paler when inactive —
// so the top edge at least sits in the same lightness range as the sides. The frame follows the
// app theme (DWM immersive dark mode), not the system appearance: with a light system and a dark
// app theme the sides stay dark, so keying off the system drew a pale line against them.
pub(super) fn top_frame_border(titlebar: Div, window: &Window) -> Div {
    sync_immersive_dark_mode(window);
    titlebar.when(
        *WINDOWS_10 && !window.is_maximized() && !window.is_fullscreen(),
        |titlebar| {
            let color = top_frame_border_color(
                dwm_accent_border(),
                theme::active_variant().is_light(),
                window.is_window_active(),
            );
            titlebar.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(1. / window.scale_factor()))
                    .bg(gpui::rgb(color)),
            )
        },
    )
}

/// Keeps the native frame's light/dark mode in step with the app theme.
///
/// Until something sets it, DWM draws the frame border per the system appearance, so with a
/// light system and a dark app theme the top border flashes bright at startup before the first
/// paint covers it with the caption bar and the line above. Syncing immersive dark mode to the
/// theme makes the native frame match from the start (and when the theme toggles). Called at
/// window open, before the window is shown, and again on titlebar renders for theme toggles.
/// Best effort: failures are ignored, the drawn line still covers the top edge on Windows 10.
pub(crate) fn sync_immersive_dark_mode(window: &Window) {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicI8, AtomicIsize, Ordering};

    use raw_window_handle::RawWindowHandle;
    use windows::core::BOOL;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};

    let dark = !theme::active_variant().is_light();
    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get();
    // Renders are on-demand but still far more frequent than theme changes; skip the syscall
    // when this window already has the right value. Keyed by HWND so a newly opened window
    // is not skipped just because another window was synced.
    static LAST_HWND: AtomicIsize = AtomicIsize::new(0);
    static LAST_DARK: AtomicI8 = AtomicI8::new(-1);
    if LAST_HWND.load(Ordering::Relaxed) == hwnd && LAST_DARK.load(Ordering::Relaxed) == dark as i8
    {
        return;
    }
    let value = BOOL::from(dark);
    let result = unsafe {
        DwmSetWindowAttribute(
            HWND(hwnd as *mut c_void),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const BOOL as *const c_void,
            size_of::<BOOL>() as u32,
        )
    };
    if result.is_ok() {
        LAST_HWND.store(hwnd, Ordering::Relaxed);
        LAST_DARK.store(dark as i8, Ordering::Relaxed);
    }
}

/// The DWM accent settings: whether the accent color is applied to title bars and window
/// borders (`ColorPrevalence`), and the accent color itself (`AccentColor`, ABGR byte order).
fn dwm_accent_border() -> Option<(bool, u32)> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\DWM")
        .ok()?;
    let accent = key.get_value::<u32, _>("AccentColor").ok()?;
    let prevalence = key.get_value::<u32, _>("ColorPrevalence").unwrap_or(0) == 1;
    Some((prevalence, accent))
}

fn top_frame_border_color(accent: Option<(bool, u32)>, theme_light: bool, active: bool) -> u32 {
    if active {
        if let Some((true, accent_abgr)) = accent {
            let r = accent_abgr & 0xff;
            let g = (accent_abgr >> 8) & 0xff;
            let b = (accent_abgr >> 16) & 0xff;
            return (r << 16) | (g << 8) | b;
        }
    }
    match (theme_light, active) {
        (true, true) => 0xd6d6d6,
        (true, false) => 0xe8e8e8,
        (false, true) => 0x202122,
        (false, false) => 0x2e2e2e,
    }
}

/// The icon file Runner writes next to its own data so Windows can find it
/// for toast notifications (see `ensure_windows_toast_icon`).
const TOAST_ICON_FILE_NAME: &str = "runner.ico";

/// The app's icon, embedded at compile time from `assets/icon.ico` (the same
/// file the Windows build embeds into `Runner.exe`).
const ICON_BYTES: &[u8] = include_bytes!("../../../../assets/icon.ico");

/// Registers Runner's icon for its Windows toast notifications.
///
/// GPUI only writes `DisplayName` into the AppUserModelId key, and the
/// installer only gives installed builds a Start menu shortcut to resolve the
/// icon from, so portable and dev builds show a generic placeholder. Writing
/// the icon file next to Runner's data and pointing `IconUri` at it covers
/// every build. Best effort: any failure is swallowed so startup never breaks
/// over a cosmetic registration.
#[cfg(not(test))]
pub(crate) fn ensure_windows_toast_icon(app_id: &str, app_data_dir: &Path) {
    if let Err(error) = ensure_windows_toast_icon_inner(app_id, app_data_dir) {
        eprintln!("Runner Windows toast icon registration failed: {error}");
    }
}

#[cfg(not(test))]
fn ensure_windows_toast_icon_inner(app_id: &str, app_data_dir: &Path) -> io::Result<()> {
    let icon_path = write_toast_icon(app_data_dir)?;
    ensure_registry_values(app_id, &icon_path)
}

/// Writes the icon bytes under `app_data_dir` when the file is missing or
/// stale, and returns its path.
fn write_toast_icon(app_data_dir: &Path) -> io::Result<PathBuf> {
    let icon_path = app_data_dir.join(TOAST_ICON_FILE_NAME);
    let needs_write = match std::fs::read(&icon_path) {
        Ok(existing) => existing != ICON_BYTES,
        Err(_) => true,
    };
    if needs_write {
        std::fs::create_dir_all(app_data_dir)?;
        std::fs::write(&icon_path, ICON_BYTES)?;
    }
    Ok(icon_path)
}

/// Registry key Windows consults for an unpackaged app's toast name and icon.
fn app_user_model_id_key(app_id: &str) -> String {
    format!(r"Software\Classes\AppUserModelId\{app_id}")
}

#[cfg(not(test))]
fn ensure_registry_values(app_id: &str, icon_path: &Path) -> io::Result<()> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    let icon_uri = icon_path.as_os_str();
    let (key, _) =
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(app_user_model_id_key(app_id))?;
    if key.get_value::<String, _>("DisplayName").ok().as_deref() != Some("Runner") {
        key.set_value("DisplayName", &"Runner")?;
    }
    if key.get_value::<OsString, _>("IconUri").ok().as_deref() != Some(icon_uri) {
        key.set_value("IconUri", &icon_uri)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn toast_registry_key_scopes_to_the_app_identifier() {
        assert_eq!(
            app_user_model_id_key("com.wycstudios.runner"),
            r"Software\Classes\AppUserModelId\com.wycstudios.runner"
        );
        assert_eq!(
            app_user_model_id_key("com.wycstudios.runner-dev"),
            r"Software\Classes\AppUserModelId\com.wycstudios.runner-dev"
        );
    }

    #[test]
    fn write_toast_icon_creates_missing_file_and_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("nested").join("runner-dev");

        let icon_path = write_toast_icon(&data_dir).unwrap();

        assert_eq!(icon_path, data_dir.join(TOAST_ICON_FILE_NAME));
        assert_eq!(std::fs::read(&icon_path).unwrap(), ICON_BYTES);
    }

    #[test]
    fn write_toast_icon_overwrites_stale_contents() {
        let dir = tempfile::tempdir().unwrap();
        let icon_path = dir.path().join(TOAST_ICON_FILE_NAME);
        std::fs::write(&icon_path, b"stale-icon-bytes").unwrap();

        let written = write_toast_icon(dir.path()).unwrap();

        assert_eq!(written, icon_path);
        assert_eq!(std::fs::read(&icon_path).unwrap(), ICON_BYTES);
    }

    #[test]
    fn write_toast_icon_skips_rewrite_when_bytes_match() {
        let dir = tempfile::tempdir().unwrap();
        let icon_path = write_toast_icon(dir.path()).unwrap();
        let sentinel_mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&icon_path)
            .unwrap()
            .set_modified(sentinel_mtime)
            .unwrap();
        let before = std::fs::metadata(&icon_path).unwrap().modified().unwrap();

        let written = write_toast_icon(dir.path()).unwrap();
        let after = std::fs::metadata(&written).unwrap().modified().unwrap();

        assert_eq!(written, icon_path);
        assert_eq!(after, before);
        assert_eq!(std::fs::read(&written).unwrap(), ICON_BYTES);
    }

    #[test]
    fn top_frame_border_uses_accent_when_applied_and_active() {
        // AccentColor is ABGR: 0xffd77800 is rgb(0x00, 0x78, 0xd7).
        assert_eq!(
            top_frame_border_color(Some((true, 0xffd7_7800)), false, true),
            0x0078d7
        );
        assert_eq!(
            top_frame_border_color(Some((true, 0xffd7_7800)), true, true),
            0x0078d7
        );
    }

    #[test]
    fn top_frame_border_ignores_accent_when_inactive_or_not_applied() {
        assert_eq!(
            top_frame_border_color(Some((true, 0xffd7_7800)), false, false),
            0x2e2e2e
        );
        assert_eq!(
            top_frame_border_color(Some((false, 0xffd7_7800)), false, true),
            0x202122
        );
        assert_eq!(
            top_frame_border_color(Some((false, 0xffd7_7800)), true, true),
            0xd6d6d6
        );
    }

    #[test]
    fn top_frame_border_defaults_follow_app_theme_and_activity() {
        assert_eq!(top_frame_border_color(None, true, true), 0xd6d6d6);
        assert_eq!(top_frame_border_color(None, true, false), 0xe8e8e8);
        assert_eq!(top_frame_border_color(None, false, true), 0x202122);
        assert_eq!(top_frame_border_color(None, false, false), 0x2e2e2e);
    }
}
