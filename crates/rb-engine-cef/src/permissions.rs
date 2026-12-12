//! Site permissions: which requests Ferro asks the user about, which it
//! refuses outright, and what the prompt says (ADR 0011). Pure: no CEF
//! types, so the rules are unit-tested.
//!
//! - A request is shown only if every permission in it is one Ferro can ask
//!   about. Anything else in it (VR, protocol handlers, app install, local
//!   network access...) refuses the whole request without a prompt.
//! - Decisions last until the window closes, per origin and permission.
//!   Nothing is written to disk.

use std::collections::HashMap;

/// A permission the user can be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Camera,
    Microphone,
    Location,
    Clipboard,
    MidiSysex,
    WindowManagement,
    LocalFonts,
    IdleDetection,
    StorageAccess,
    MultipleDownloads,
    Sensors,
    PointerLock,
    KeyboardLock,
}

impl Kind {
    /// How the prompt names it: "… wants to use your camera".
    pub fn phrase(self) -> &'static str {
        match self {
            Kind::Camera => "use your camera",
            Kind::Microphone => "use your microphone",
            Kind::Location => "know your location",
            Kind::Clipboard => "see text and images copied to the clipboard",
            Kind::MidiSysex => "control your MIDI devices",
            Kind::WindowManagement => "manage windows on all your displays",
            Kind::LocalFonts => "use the fonts on your computer",
            Kind::IdleDetection => "know when you are actively using this device",
            Kind::StorageAccess => "use cookies and site data while embedded in another site",
            Kind::MultipleDownloads => "download multiple files",
            Kind::Sensors => "use motion and light sensors",
            Kind::PointerLock => "lock and hide your mouse pointer",
            Kind::KeyboardLock => "capture your keyboard",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Kind::Camera => "camera",
            Kind::Microphone => "microphone",
            Kind::Location => "location",
            Kind::Clipboard => "clipboard",
            Kind::MidiSysex => "midi",
            Kind::WindowManagement => "windows",
            Kind::LocalFonts => "fonts",
            Kind::IdleDetection => "idle",
            Kind::StorageAccess => "storage",
            Kind::MultipleDownloads => "downloads",
            Kind::Sensors => "sensors",
            Kind::PointerLock => "pointer",
            Kind::KeyboardLock => "keyboard",
        }
    }
}

// cef_permission_request_types_t
const CAMERA_PAN_TILT_ZOOM: u32 = 1 << 1;
const CAMERA_STREAM: u32 = 1 << 2;
const CLIPBOARD: u32 = 1 << 4;
const TOP_LEVEL_STORAGE_ACCESS: u32 = 1 << 5;
const LOCAL_FONTS: u32 = 1 << 7;
const GEOLOCATION: u32 = 1 << 8;
const IDLE_DETECTION: u32 = 1 << 11;
const MIC_STREAM: u32 = 1 << 12;
const MIDI_SYSEX: u32 = 1 << 13;
const MULTIPLE_DOWNLOADS: u32 = 1 << 14;
const KEYBOARD_LOCK: u32 = 1 << 16;
const POINTER_LOCK: u32 = 1 << 17;
const STORAGE_ACCESS: u32 = 1 << 20;
const WINDOW_MANAGEMENT: u32 = 1 << 23;
const SENSORS: u32 = 1 << 28;

// cef_media_access_permission_types_t
pub const MEDIA_DEVICE_AUDIO: u32 = 1;
pub const MEDIA_DEVICE_VIDEO: u32 = 2;
const MEDIA_DESKTOP_AUDIO: u32 = 4;
const MEDIA_DESKTOP_VIDEO: u32 = 8;

/// The permissions in a prompt request (`OnShowPermissionPrompt`), or `None`
/// if it holds one Ferro does not ask about: then it is refused.
pub fn prompt_kinds(mask: u32) -> Option<Vec<Kind>> {
    let table = [
        (CAMERA_STREAM | CAMERA_PAN_TILT_ZOOM, Kind::Camera),
        (MIC_STREAM, Kind::Microphone),
        (GEOLOCATION, Kind::Location),
        (CLIPBOARD, Kind::Clipboard),
        (MIDI_SYSEX, Kind::MidiSysex),
        (WINDOW_MANAGEMENT, Kind::WindowManagement),
        (LOCAL_FONTS, Kind::LocalFonts),
        (IDLE_DETECTION, Kind::IdleDetection),
        (
            STORAGE_ACCESS | TOP_LEVEL_STORAGE_ACCESS,
            Kind::StorageAccess,
        ),
        (MULTIPLE_DOWNLOADS, Kind::MultipleDownloads),
        (SENSORS, Kind::Sensors),
        (POINTER_LOCK, Kind::PointerLock),
        (KEYBOARD_LOCK, Kind::KeyboardLock),
    ];
    let known: u32 = table.iter().map(|(bits, _)| bits).fold(0, |a, b| a | b);
    if mask == 0 || mask & !known != 0 {
        return None;
    }
    let mut kinds: Vec<Kind> = table
        .iter()
        .filter(|(bits, _)| mask & bits != 0)
        .map(|(_, k)| *k)
        .collect();
    kinds.dedup();
    Some(kinds)
}

/// The permissions in a media request (`getUserMedia`), or `None` for screen
/// capture, which needs a picker Ferro does not have yet: refused.
pub fn media_kinds(mask: u32) -> Option<Vec<Kind>> {
    if mask == 0 || mask & (MEDIA_DESKTOP_AUDIO | MEDIA_DESKTOP_VIDEO) != 0 {
        return None;
    }
    if mask & !(MEDIA_DEVICE_AUDIO | MEDIA_DEVICE_VIDEO) != 0 {
        return None;
    }
    let mut kinds = Vec::new();
    if mask & MEDIA_DEVICE_VIDEO != 0 {
        kinds.push(Kind::Camera);
    }
    if mask & MEDIA_DEVICE_AUDIO != 0 {
        kinds.push(Kind::Microphone);
    }
    Some(kinds)
}

/// "use your camera and microphone", "use your camera, know your location
/// and …".
pub fn describe(kinds: &[Kind]) -> String {
    let both = kinds.contains(&Kind::Camera) && kinds.contains(&Kind::Microphone);
    let mut parts: Vec<&str> = Vec::new();
    for k in kinds {
        match k {
            Kind::Camera if both => parts.push("use your camera and microphone"),
            Kind::Microphone if both => {}
            k => parts.push(k.phrase()),
        }
    }
    match parts.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The host to show for an origin: "https://meet.example:8443" →
/// "meet.example:8443"; a non-https origin keeps its scheme, so it stands
/// out ("http://192.168.1.4").
pub fn display_origin(origin: &str) -> String {
    let origin = origin.trim_end_matches('/');
    match origin.strip_prefix("https://") {
        Some(host) => host.to_owned(),
        None => origin.to_owned(),
    }
}

/// What the user decided, per origin and permission, for this window.
#[derive(Debug, Default)]
pub struct Decisions {
    map: HashMap<(String, Kind), bool>,
}

impl Decisions {
    /// `Some(false)` if any of `kinds` was refused, `Some(true)` if all were
    /// allowed, `None` if one is still undecided (ask the user).
    pub fn lookup(&self, origin: &str, kinds: &[Kind]) -> Option<bool> {
        let mut all = true;
        for k in kinds {
            match self.map.get(&(origin.to_owned(), *k)) {
                Some(false) => return Some(false),
                Some(true) => {}
                None => all = false,
            }
        }
        all.then_some(true)
    }

    pub fn record(&mut self, origin: &str, kinds: &[Kind], allowed: bool) {
        for k in kinds {
            self.map.insert((origin.to_owned(), *k), allowed);
        }
    }

    /// Forget every decision for sites whose origin has this host.
    pub fn forget_host(&mut self, host: &str) -> usize {
        let before = self.map.len();
        self.map
            .retain(|(origin, _), _| origin_host(origin) != host);
        before - self.map.len()
    }
}

/// "https://a.example:8443/" → "a.example".
pub fn origin_host(origin: &str) -> &str {
    let rest = origin.split_once("://").map_or(origin, |(_, r)| r);
    let rest = rest.split('/').next().unwrap_or(rest);
    if rest.starts_with('[') {
        return rest.split(']').next().map_or(rest, |h| &h[1..]);
    }
    rest.split(':').next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_only_for_known_permissions() {
        assert_eq!(
            prompt_kinds(CAMERA_STREAM | MIC_STREAM),
            Some(vec![Kind::Camera, Kind::Microphone])
        );
        assert_eq!(
            prompt_kinds(CAMERA_STREAM | CAMERA_PAN_TILT_ZOOM),
            Some(vec![Kind::Camera])
        );
        assert_eq!(prompt_kinds(GEOLOCATION), Some(vec![Kind::Location]));
        // Notifications (Ferro cannot show them yet), VR, app install: refused.
        assert_eq!(prompt_kinds(1 << 15), None);
        assert_eq!(prompt_kinds(GEOLOCATION | (1 << 21)), None);
        assert_eq!(prompt_kinds(1 << 22), None);
        assert_eq!(prompt_kinds(0), None);
        assert_eq!(prompt_kinds(1 << 31), None);
    }

    #[test]
    fn screen_capture_is_refused() {
        assert_eq!(
            media_kinds(MEDIA_DEVICE_AUDIO | MEDIA_DEVICE_VIDEO),
            Some(vec![Kind::Camera, Kind::Microphone])
        );
        assert_eq!(media_kinds(MEDIA_DESKTOP_VIDEO), None);
        assert_eq!(media_kinds(MEDIA_DEVICE_AUDIO | MEDIA_DESKTOP_AUDIO), None);
        assert_eq!(media_kinds(0), None);
    }

    #[test]
    fn prompt_text() {
        assert_eq!(
            describe(&[Kind::Camera, Kind::Microphone]),
            "use your camera and microphone"
        );
        assert_eq!(describe(&[Kind::Microphone]), "use your microphone");
        assert_eq!(
            describe(&[Kind::Camera, Kind::Microphone, Kind::Location]),
            "use your camera and microphone and know your location"
        );
        assert_eq!(
            describe(&[Kind::Location, Kind::Clipboard, Kind::Sensors]),
            "know your location, see text and images copied to the clipboard and use motion and light sensors"
        );
        assert_eq!(display_origin("https://meet.example/"), "meet.example");
        assert_eq!(
            display_origin("http://10.0.0.2:8080"),
            "http://10.0.0.2:8080"
        );
    }

    #[test]
    fn decisions_per_origin_and_permission() {
        let mut d = Decisions::default();
        let site = "https://meet.example";
        assert_eq!(d.lookup(site, &[Kind::Camera]), None);
        d.record(site, &[Kind::Camera], true);
        assert_eq!(d.lookup(site, &[Kind::Camera]), Some(true));
        assert_eq!(d.lookup(site, &[Kind::Camera, Kind::Microphone]), None);
        d.record(site, &[Kind::Microphone], false);
        assert_eq!(
            d.lookup(site, &[Kind::Camera, Kind::Microphone]),
            Some(false)
        );
        assert_eq!(d.lookup("https://other.example", &[Kind::Camera]), None);
        assert_eq!(d.forget_host("meet.example"), 2);
        assert_eq!(d.lookup(site, &[Kind::Camera]), None);
    }

    #[test]
    fn hosts_of_origins() {
        assert_eq!(origin_host("https://a.example:8443/"), "a.example");
        assert_eq!(origin_host("http://[::1]:80"), "::1");
        assert_eq!(origin_host("https://b.example"), "b.example");
    }
}
