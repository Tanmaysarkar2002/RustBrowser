//! Downloads: where a file is saved and under which name (ADR 0011).
//!
//! The name comes from the server (`Content-Disposition`) or the URL, so it
//! is untrusted: it is cut down to a plain file name that cannot leave the
//! downloads folder, hide itself, or take a name Windows reserves. A file is
//! never overwritten: a free name gets " (1)", " (2)"... before its
//! extension. Ferro never opens a downloaded file; it can only show the
//! folder.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// Longest name kept, in bytes (most filesystems allow 255).
const MAX_NAME_BYTES: usize = 200;

/// Names Windows reserves for devices, with or without an extension.
const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A file name that is safe to create in the downloads folder.
pub fn sanitize_file_name(suggested: &str) -> String {
    // Only the last path component: "../../.bashrc" becomes ".bashrc" here,
    // and loses its leading dot below.
    let base = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    let mut name: String = base
        .chars()
        .map(|c| match c {
            c if c.is_control() => '_',
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            // Bidirectional overrides can disguise an extension
            // ("photo\u{202E}gpj.exe" shows as "photoexe.jpg").
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' => '_',
            c => c,
        })
        .collect();
    // No hidden files, and no trailing dots or spaces (Windows drops them).
    name = name
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' '])
        .to_owned();
    let stem = name.split('.').next().unwrap_or("").to_ascii_lowercase();
    if RESERVED.contains(&stem.trim_end()) {
        name.insert(0, '_');
    }
    if name.len() > MAX_NAME_BYTES {
        name = shorten(&name);
    }
    if name.is_empty() {
        "download".to_owned()
    } else {
        name
    }
}

/// Cut a long name to `MAX_NAME_BYTES`, keeping a short extension.
fn shorten(name: &str) -> String {
    let (stem, ext) = split_extension(name);
    let ext = if ext.len() <= 16 { ext } else { "" };
    let mut budget = MAX_NAME_BYTES - ext.len();
    while !stem.is_char_boundary(budget.min(stem.len())) {
        budget -= 1;
    }
    format!("{}{ext}", &stem[..budget.min(stem.len())])
}

/// ("archive.tar", ".gz") style split; a leading dot is not an extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

/// The first of `name`, `stem (1).ext`, `stem (2).ext`... in `dir` for which
/// `taken` is false.
pub fn unique_path(dir: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = split_extension(name);
    (1..10_000)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !taken(p))
        .unwrap_or_else(|| dir.join(format!("{stem} ({}){ext}", std::process::id())))
}

/// The user's downloads folder: `XDG_DOWNLOAD_DIR` on Linux (from the
/// environment or `user-dirs.dirs`), otherwise `Downloads` in the home
/// folder.
pub fn download_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var_os("HOME");
    let home = home
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "linux")]
    {
        let configured = std::env::var("XDG_DOWNLOAD_DIR").ok().or_else(|| {
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config"));
            let text = std::fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
            xdg_download_dir(&text)
        });
        if let Some(dir) = configured {
            let dir = dir.replacen("$HOME", &home.to_string_lossy(), 1);
            // `$HOME/` alone means "no downloads folder": use the default.
            if Path::new(&dir).is_absolute() && Path::new(&dir) != home {
                return PathBuf::from(dir);
            }
        }
    }
    home.join("Downloads")
}

/// The `XDG_DOWNLOAD_DIR="..."` line of a `user-dirs.dirs` file.
#[cfg(any(target_os = "linux", test))]
fn xdg_download_dir(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=")?;
        Some(value.trim_matches('"').to_owned())
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadState {
    InProgress,
    Complete,
    Cancelled,
    /// Stopped by an error (network, disk full...).
    Failed,
}

/// A download as the UI shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Download {
    /// CEF's id, unique within the window's profile.
    pub id: u32,
    /// Where it is saved (the final name, not the partial file).
    pub path: PathBuf,
    /// Where it was downloaded from, to download it again.
    pub url: String,
    /// When it started, in seconds since the Unix epoch.
    pub started: u64,
    pub received: i64,
    /// `None` when the server did not say.
    pub total: Option<i64>,
    pub state: DownloadState,
    /// Paused by the user (still `InProgress`).
    pub paused: bool,
}

impl Download {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// File names say what the user downloads: logs show sizes and state only.
impl fmt::Debug for Download {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Download")
            .field("id", &self.id)
            .field("received", &self.received)
            .field("total", &self.total)
            .field("state", &self.state)
            .field("paused", &self.paused)
            .finish()
    }
}

/// A window's downloads, newest last.
#[derive(Debug, Default)]
pub struct DownloadList {
    pub items: Vec<Download>,
    /// Paths handed out but maybe not on disk yet (Chromium writes a partial
    /// file first), so two downloads never get the same name.
    reserved: HashSet<PathBuf>,
}

impl DownloadList {
    /// Pick the path for a new download and remember it.
    pub fn reserve(&mut self, dir: &Path, suggested: &str) -> PathBuf {
        let name = sanitize_file_name(suggested);
        let path = unique_path(dir, &name, |p| {
            self.reserved.contains(p) || p.exists() || partial(p).exists()
        });
        self.reserved.insert(path.clone());
        path
    }

    /// Record progress. Returns true if anything changed.
    pub fn update(&mut self, d: Download) -> bool {
        match self.items.iter_mut().find(|i| i.id == d.id) {
            Some(item) => {
                // Complete and cancelled are final. A failed download can
                // be resumed, and is in progress again. Where it is saved,
                // where it came from and when it started are set once.
                if !matches!(
                    item.state,
                    DownloadState::InProgress | DownloadState::Failed
                ) {
                    return false;
                }
                let merged = Download {
                    path: item.path.clone(),
                    url: item.url.clone(),
                    started: item.started,
                    ..d
                };
                let changed = *item != merged;
                *item = merged;
                changed
            }
            None => {
                self.items.push(d);
                true
            }
        }
    }

    pub fn path_of(&self, id: u32) -> Option<&Path> {
        self.items
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.path.as_path())
    }

    /// Forget finished downloads (the files stay).
    pub fn clear_finished(&mut self) {
        self.items.retain(|d| d.state == DownloadState::InProgress);
    }

    /// Forget one finished download (the file stays).
    pub fn remove(&mut self, id: u32) -> bool {
        let before = self.items.len();
        self.items
            .retain(|d| d.id != id || d.state == DownloadState::InProgress);
        self.items.len() != before
    }

    /// Change where a download is saved (after its partial file is renamed,
    /// or the user picked a place).
    pub fn set_path(&mut self, id: u32, path: PathBuf) {
        if let Some(d) = self.items.iter_mut().find(|d| d.id == id) {
            self.reserved.insert(path.clone());
            d.path = path;
        }
    }

    /// Whether `path` is free for a finished download to be renamed to.
    pub fn is_free(&self, path: &Path, own: u32) -> bool {
        !path.exists()
            && !self
                .items
                .iter()
                .any(|d| d.id != own && d.path == path && d.state != DownloadState::Cancelled)
    }
}

/// Where a download is written until it is complete: the final name plus
/// `.crdownload`, as in Chrome. If Ferro or the system crashes mid-way, what
/// is left is plainly a partial file, never a truncated file under the
/// final name.
pub fn partial(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".crdownload");
    PathBuf::from(p)
}

/// The complete file at `partial` takes its final name: `wanted`, or the
/// next free name if something took `wanted` meanwhile. Returns where it is.
pub fn finish(
    partial: &Path,
    wanted: &Path,
    free: impl Fn(&Path) -> bool,
) -> std::io::Result<PathBuf> {
    let dir = wanted.parent().unwrap_or(Path::new("."));
    let name = wanted
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = unique_path(dir, &name, |p| !free(p));
    std::fs::rename(partial, &target)?;
    Ok(target)
}

/// Mark a finished download as coming from the internet, so the system
/// warns before it is run (Windows SmartScreen and Office's Protected View,
/// macOS Gatekeeper). The mark names no site or address: only that the
/// file was downloaded, and by Ferro. Linux has no such convention.
pub fn mark_downloaded(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        // An NTFS alternate data stream; zone 3 is "Internet".
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        std::fs::write(PathBuf::from(stream), "[ZoneTransfer]\r\nZoneId=3\r\n")?;
    }
    #[cfg(target_os = "macos")]
    {
        // flags;hex time;agent;event id. 0081 = downloaded, not yet opened.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let value = format!("0081;{now:x};Ferro;");
        xattr::set(path, "com.apple.quarantine", value.as_bytes())?;
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape_or_hide() {
        assert_eq!(sanitize_file_name("../../.bashrc"), "bashrc");
        assert_eq!(sanitize_file_name("..\\..\\evil.bat"), "evil.bat");
        assert_eq!(sanitize_file_name("/etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(sanitize_file_name("report.pdf. . "), "report.pdf");
        assert_eq!(sanitize_file_name("tab\there\n.txt"), "tab_here_.txt");
        assert_eq!(sanitize_file_name(""), "download");
        assert_eq!(sanitize_file_name("..."), "download");
        assert_eq!(sanitize_file_name("dir/"), "download");
    }

    #[test]
    fn disguised_and_reserved_names() {
        assert_eq!(sanitize_file_name("photo\u{202E}gpj.exe"), "photo_gpj.exe");
        assert_eq!(sanitize_file_name("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_file_name("lpt1"), "_lpt1");
        assert_eq!(sanitize_file_name("console.txt"), "console.txt");
    }

    #[test]
    fn long_names_keep_their_extension() {
        let name = sanitize_file_name(&format!("{}.pdf", "é".repeat(300)));
        assert!(name.len() <= MAX_NAME_BYTES && name.ends_with(".pdf"));
    }

    #[test]
    fn never_overwrites() {
        let dir = Path::new("/d");
        let taken = [
            PathBuf::from("/d/a.tar.gz"),
            PathBuf::from("/d/a.tar (1).gz"),
        ];
        let p = unique_path(dir, "a.tar.gz", |p| taken.iter().any(|t| t == p));
        assert_eq!(p, PathBuf::from("/d/a.tar (2).gz"));
        assert_eq!(
            unique_path(dir, "new.txt", |_| false),
            PathBuf::from("/d/new.txt")
        );
    }

    #[test]
    fn reserved_names_are_not_handed_out_twice() {
        let dir = std::env::temp_dir().join(format!("rb-dl-{}", std::process::id()));
        let mut list = DownloadList::default();
        let a = list.reserve(&dir, "f.txt");
        let b = list.reserve(&dir, "f.txt");
        assert_ne!(a, b);
        assert_eq!(b.file_name().unwrap(), "f (1).txt");
    }

    #[test]
    fn finished_downloads_keep_their_state() {
        let mut list = DownloadList::default();
        let d = |state, received| Download {
            id: 1,
            path: PathBuf::from("/d/f"),
            url: "https://secret.example/f".into(),
            started: 1,
            received,
            total: Some(10),
            state,
            paused: false,
        };
        assert!(list.update(d(DownloadState::InProgress, 1)));
        assert!(!list.update(d(DownloadState::InProgress, 1)));
        assert!(list.update(d(DownloadState::Cancelled, 1)));
        list.update(d(DownloadState::InProgress, 5));
        assert_eq!(list.items[0].state, DownloadState::Cancelled);
        list.clear_finished();
        assert!(list.items.is_empty());
        let shown = format!("{:?}", d(DownloadState::Complete, 1));
        assert!(!shown.contains("/d/f") && !shown.contains("secret"));
        // A failed download can be resumed; removing one leaves running ones.
        list.update(d(DownloadState::Failed, 3));
        assert!(list.update(d(DownloadState::InProgress, 4)));
        assert_eq!(list.items[0].state, DownloadState::InProgress);
        assert!(!list.remove(1));
        list.update(d(DownloadState::Complete, 10));
        assert!(list.remove(1) && list.items.is_empty());
    }

    #[test]
    fn partial_files_take_a_free_name() {
        let dir = std::env::temp_dir().join(format!("rb-fin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wanted = dir.join("a.txt");
        let part = partial(&wanted);
        assert_eq!(part.file_name().unwrap(), "a.txt.crdownload");
        std::fs::write(&part, "new").unwrap();
        // Something else created a.txt while it downloaded.
        std::fs::write(&wanted, "old").unwrap();
        let done = finish(&part, &wanted, |p| !p.exists()).unwrap();
        assert_eq!(done.file_name().unwrap(), "a (1).txt");
        assert_eq!(std::fs::read_to_string(&wanted).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&done).unwrap(), "new");
        assert!(!part.exists());
        mark_downloaded(&done).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_user_dirs() {
        let text = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n";
        assert_eq!(
            xdg_download_dir(text).as_deref(),
            Some("$HOME/Téléchargements")
        );
        assert_eq!(xdg_download_dir("XDG_MUSIC_DIR=\"x\""), None);
    }
}
