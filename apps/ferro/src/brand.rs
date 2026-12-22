//! Ferro's logo, and title-bar colour, on its windows.
//!
//! The logo's source is `assets/logo.svg`; the PNGs next to it are rendered
//! from it by `scripts/render-logo.js`. Without these, the window manager and
//! the taskbar show CEF's or the desktop's default icon.

use cef::{Image, ImplImage, ImplWindow, Window, image_create};

const LOGO_16: &[u8] = include_bytes!("../assets/logo-16.png");
const LOGO_32: &[u8] = include_bytes!("../assets/logo-32.png");
const LOGO_128: &[u8] = include_bytes!("../assets/logo-128.png");
const LOGO_256: &[u8] = include_bytes!("../assets/logo-256.png");

/// An image with one PNG per scale factor, or `None` if CEF refuses one.
fn image(reps: &[(f32, &[u8])]) -> Option<Image> {
    let image = image_create()?;
    for &(scale, png) in reps {
        if image.add_png(scale, Some(png)) == 0 {
            return None;
        }
    }
    Some(image)
}

/// Give `window` the logo: the small title-bar icon and the large icon
/// for the taskbar and window switcher.
pub fn set_window_icons(window: &Window) {
    match image(&[(1.0, LOGO_16), (2.0, LOGO_32)]) {
        Some(mut small) => window.set_window_icon(Some(&mut small)),
        None => tracing::warn!("window icon not set"),
    }
    match image(&[(1.0, LOGO_128), (2.0, LOGO_256)]) {
        Some(mut large) => window.set_window_app_icon(Some(&mut large)),
        None => tracing::warn!("window app icon not set"),
    }
}

/// The sidebar's background (`--ground` in `ui/sidebar.html`), as 0xRRGGBB:
/// the title bar takes it, so the window reads as one surface.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const GROUND: u32 = 0xE9E8E4;
/// A private window's ground (`body.private`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const PRIVATE_GROUND: u32 = 0xE4E0EE;
/// The UI's text colour (`--ink`).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const INK: u32 = 0x2A2A28;

/// Give `window` the logo and a title bar in Ferro's colours.
pub fn decorate(window: &Window) {
    set_window_icons(window);
    style_title_bar(window, false);
}

/// Colour the title bar like the UI under it. Windows draws it, and in dark
/// mode draws it black over Ferro's light UI. Windows 11 takes the colours;
/// Windows 10 at least draws it light. Elsewhere the desktop draws it.
#[cfg(target_os = "windows")]
pub fn style_title_bar(window: &Window, private: bool) {
    use std::ffi::c_void;

    // Attributes from dwmapi.h.
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_CAPTION_COLOR: u32 = 35;
    const DWMWA_TEXT_COLOR: u32 = 36;

    #[link(name = "dwmapi")]
    #[allow(unsafe_code)]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    /// 0xRRGGBB to a COLORREF (0x00BBGGRR).
    const fn colorref(rgb: u32) -> u32 {
        ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF)
    }

    let hwnd = window.window_handle().0.cast::<c_void>();
    if hwnd.is_null() {
        return;
    }
    let ground = colorref(if private { PRIVATE_GROUND } else { GROUND });
    let settings: [(u32, u32); 4] = [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, 0),
        (DWMWA_CAPTION_COLOR, ground),
        (DWMWA_BORDER_COLOR, ground),
        (DWMWA_TEXT_COLOR, colorref(INK)),
    ];
    for (attribute, value) in settings {
        #[allow(unsafe_code)]
        // SAFETY: `hwnd` is this window's live top-level HWND (CEF owns it
        // for the window's lifetime, and we are on the UI thread that
        // created it). `value` points at a 4-byte BOOL/COLORREF that
        // outlives the call, and `size` says so. An attribute the system
        // does not know (Windows 10 and the colours) only fails the call.
        let result = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&raw const value).cast(),
                size_of::<u32>() as u32,
            )
        };
        if result != 0 {
            tracing::debug!(attribute, result, "title bar attribute not applied");
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn style_title_bar(_window: &Window, _private: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The title-bar colours are the sidebar's.
    #[test]
    fn title_bar_colours_match_the_sidebar() {
        let css = include_str!("ui/sidebar.html");
        for (rgb, var) in [(GROUND, "--ground"), (INK, "--ink")] {
            assert!(css.contains(&format!("{var}: #{rgb:06X};")), "{var}");
        }
        assert!(css.contains(&format!("body.private {{ --ground: #{PRIVATE_GROUND:06X};")));
    }

    /// Each PNG is a PNG of the size its name says.
    #[test]
    fn logo_pngs_have_their_sizes() {
        for (png, size) in [
            (LOGO_16, 16),
            (LOGO_32, 32),
            (LOGO_128, 128),
            (LOGO_256, 256),
        ] {
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
            assert_eq!((width, height), (size, size));
        }
    }
}
