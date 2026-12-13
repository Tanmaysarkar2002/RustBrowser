//! Brands CEF's sandbox host executable as Ferro.
//!
//! On Windows `ferro.exe` is CEF's `bootstrap.exe` renamed (ADR 0013). This
//! tool replaces its icons with Ferro's logo and its version strings with
//! Ferro's name, so Explorer, the taskbar and Task Manager show Ferro rather
//! than CEF or Chromium. It only edits resources: the host's code, and so the
//! sandbox it sets up, are unchanged.
//!
//! Usage: `ferro-brand <exe> <ico>` (the executable is edited in place).
//! It runs on any platform, so the bundle can be branded where it is built.

use editpe::constants::{RT_GROUP_ICON, RT_ICON};
use editpe::{
    Image, ResourceDirectory, ResourceEntry, ResourceEntryName, VersionInfo, VersionStringTable,
};
use std::process::ExitCode;

/// What Ferro calls itself in the version resource.
const NAME: &str = "Ferro";
/// Version strings set (or replaced) in every string table.
const STRINGS: [(&str, &str); 5] = [
    ("FileDescription", NAME),
    ("ProductName", NAME),
    ("InternalName", "ferro"),
    ("OriginalFilename", "ferro.exe"),
    ("ProductVersion", env!("CARGO_PKG_VERSION")),
];
/// US English, Unicode: the table used when the host has none.
const DEFAULT_TABLE: &str = "040904B0";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [exe, ico] = args.as_slice() else {
        eprintln!("usage: ferro-brand <exe> <ico>");
        return ExitCode::FAILURE;
    };
    match brand_file(exe, ico) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ferro-brand: {e}");
            ExitCode::FAILURE
        }
    }
}

fn brand_file(exe: &str, ico: &str) -> Result<(), String> {
    let bytes = std::fs::read(exe).map_err(|e| format!("reading {exe}: {e}"))?;
    let icon = std::fs::read(ico).map_err(|e| format!("reading {ico}: {e}"))?;
    let branded = brand(&bytes, &icon)?;
    std::fs::write(exe, branded).map_err(|e| format!("writing {exe}: {e}"))
}

/// The executable `exe` with Ferro's icon (`ico`, an .ico file) and name.
fn brand(exe: &[u8], ico: &[u8]) -> Result<Vec<u8>, String> {
    let mut image = Image::parse(exe).map_err(|e| format!("not a PE image: {e}"))?;
    let mut resources = image.resource_directory().cloned().unwrap_or_default();
    set_icon(&mut resources, ico)?;
    set_version(&mut resources)?;
    image
        .set_resource_directory(resources)
        .map_err(|e| format!("rebuilding resources: {e}"))?;
    let mut out = Vec::with_capacity(exe.len() + ico.len());
    image
        .write_writer(&mut out)
        .map_err(|e| format!("writing image: {e}"))?;
    Ok(out)
}

/// The resource ID of the host's icon group (`IDI_APPLICATION`'s value).
/// Ferro's icon keeps it, so code that loads the icon by ID finds Ferro's.
const ICON_GROUP_ID: u32 = 32512;

/// Replace every icon with `ico`, so no CEF icon is left for Windows to pick.
fn set_icon(resources: &mut ResourceDirectory, ico: &[u8]) -> Result<(), String> {
    let groups = ResourceEntryName::ID(u32::from(RT_GROUP_ICON));
    let root = resources.root_mut();
    root.remove(&groups);
    root.remove(ResourceEntryName::ID(u32::from(RT_ICON)));
    resources
        .set_main_icon(ico)
        .map_err(|e| format!("setting the icon: {e}"))?;
    // editpe names the group MAINICON; give it the host's ID instead.
    let Some(ResourceEntry::Table(table)) = resources.root_mut().get_mut(&groups) else {
        return Err("icon group table missing".to_owned());
    };
    let group = table
        .remove(ResourceEntryName::from_string("MAINICON"))
        .ok_or("icon group missing")?;
    table.insert(ResourceEntryName::ID(ICON_GROUP_ID), group);
    Ok(())
}

/// Put Ferro's name in the version strings, keeping the rest (such as the
/// copyright notice of the code the host is built from).
fn set_version(resources: &mut ResourceDirectory) -> Result<(), String> {
    let found = resources
        .get_version_info()
        .map_err(|e| format!("reading version info: {e}"))?;
    let mut info = found.unwrap_or_else(VersionInfo::default);
    if info.strings.is_empty() {
        info.strings.push(VersionStringTable {
            key: DEFAULT_TABLE.to_owned(),
            ..VersionStringTable::default()
        });
    }
    for table in &mut info.strings {
        for (key, value) in STRINGS {
            table.strings.insert(key.to_owned(), value.to_owned());
        }
    }
    resources
        .set_version_info(&info)
        .map_err(|e| format!("setting version info: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ICO: &[u8] = include_bytes!("../../ferro/assets/ferro.ico");

    /// A host executable to brand: `FERRO_BRAND_TEST_EXE`, or skip.
    fn host() -> Option<Vec<u8>> {
        let path = std::env::var_os("FERRO_BRAND_TEST_EXE")?;
        Some(std::fs::read(path).expect("FERRO_BRAND_TEST_EXE is readable"))
    }

    #[test]
    fn rejects_what_is_not_an_executable() {
        assert!(brand(b"not a PE file", ICO).is_err());
    }

    /// Run with `FERRO_BRAND_TEST_EXE=path\to\bootstrap.exe`.
    #[test]
    fn brands_a_host() {
        let Some(exe) = host() else {
            eprintln!("FERRO_BRAND_TEST_EXE not set: skipped");
            return;
        };
        let branded = brand(&exe, ICO).expect("branded");
        let image = Image::parse(branded.as_slice()).expect("still a PE image");
        let resources = image.resource_directory().expect("has resources");

        let icon = resources
            .get_main_icon()
            .expect("icon readable")
            .expect("has an icon");
        let mut want = ResourceDirectory::default();
        want.set_main_icon(ICO).expect("icon");
        assert_eq!(
            Some(icon),
            want.get_main_icon().unwrap(),
            "the icon is Ferro's"
        );
        let names = match resources
            .root()
            .get(ResourceEntryName::ID(u32::from(RT_GROUP_ICON)))
        {
            Some(ResourceEntry::Table(t)) => t.entries().into_iter().cloned().collect(),
            _ => Vec::new(),
        };
        assert_eq!(
            names,
            [ResourceEntryName::ID(ICON_GROUP_ID)],
            "only Ferro's icon, under the host's ID"
        );

        let info = resources.get_version_info().unwrap().expect("version info");
        for table in &info.strings {
            assert_eq!(
                table.strings.get("FileDescription").map(String::as_str),
                Some(NAME)
            );
            assert_eq!(
                table.strings.get("ProductName").map(String::as_str),
                Some(NAME)
            );
        }
        // Branding twice gives the same file.
        assert_eq!(brand(&branded, ICO).unwrap(), branded);
    }
}
