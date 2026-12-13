//! Ferro's logo on its windows.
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

#[cfg(test)]
mod tests {
    use super::*;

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
