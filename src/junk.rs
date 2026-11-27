//! System junk: temp folders, Prefetch, Recycle Bin, logs, event logs, error reports, dumps, the Windows
//! Update download cache, thumbnail and shader caches. Browser data comes from browser.rs as more
//! categories of the same shape.
//!
//! Scanning never follows junctions / symlinks (they are skipped outright), and a sub-folder whose whole
//! content qualifies is listed as one entry (one delete instead of thousands).

use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::exec::Action;

const REPARSE: u32 = 0x400; // FILE_ATTRIBUTE_REPARSE_POINT
const HOUR: u64 = 36_000_000_000; // FILETIME ticks

/// Where a category's entries come from
#[derive(Clone, Debug)]
pub enum Source {
    /// Files under `root`. pattern = file-name glob (`*.pf`), only in `root` itself;
    /// without a pattern everything below `root` counts (root itself is kept).
    /// min_age_h = skip files changed within that many hours (installers still running from Temp)
    Files { root: PathBuf, pattern: Option<String>, min_age_h: u64 },
    RecycleBin,
    EventLogs,
    /// Records in a browser database: count query + delete statements
    Sql { db: PathBuf, count: String, statements: Vec<String>, what: String },
    /// The Chromium caches of other programs (Electron and WebView2 apps), found when scanning
    AppCaches,
    /// Internet Explorer data cleared by Windows itself ([`Action::ClearInet`]); `dir` is where it shows
    /// (offered only when that folder holds something)
    Inet { flags: u32, dir: PathBuf, what: String },
}

/// The headings of the category list, in display order
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    System,
    Browser,
    Apps,
    Privacy,
}

pub const GROUPS: [Group; 4] = [Group::System, Group::Browser, Group::Apps, Group::Privacy];

#[derive(Clone, Debug)]
pub struct Category {
    /// Stable id (config): "temp", "browser.cache"…
    pub id: String,
    pub group: Group,
    /// Middle level of the tree within the group (the browser), empty when the category sits right under it
    pub sub: String,
    pub name: String,
    pub desc: String,
    /// Recommended: ticked by default and by "Recommended"
    pub default_on: bool,
    /// What cleaning it costs, for the risky ones (shown in a warning colour, said again before they go);
    /// empty for the rest
    pub risk: String,
    pub sources: Vec<Source>,
    /// Browser process names; when one runs, its files may be locked
    pub procs: Vec<&'static str>,
    /// Services that hold these files: stopped for the clean, started again afterwards if they were running
    pub services: Vec<&'static str>,
}

impl Category {
    /// The name where the tree isn't there to say whose it is: "Google Chrome · History"
    pub fn title(&self) -> String {
        if self.sub.is_empty() { self.name.clone() } else { format!("{} · {}", self.sub, self.name) }
    }
}

/// One line in the details list
#[derive(Clone, Debug)]
pub struct Entry {
    pub label: String,
    pub size: u64,
    /// FILETIME of last change (0 = n/a)
    pub time: u64,
    /// Number of records (browser databases), else 0
    pub records: u64,
    pub action: Action,
}

fn env(name: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_default()
}

fn files(root: PathBuf, pattern: Option<&str>, min_age_h: u64) -> Source {
    Source::Files { root, pattern: pattern.map(String::from), min_age_h }
}

/// How a category is offered
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Ticked by default: nothing anyone misses, rebuilt by itself
    Recommended,
    /// Off by default: costs a convenience (a history, a re-download), said in its note
    Optional,
    /// Off, in a warning colour, spelled out again before it goes (`junk.risk.<id>`)
    Risky,
}

/// The categories that aren't browsers (those come from browser.rs), with their group
pub fn system_categories() -> Vec<Category> {
    use crate::i18n::ts;
    let win = env("SystemRoot");
    let local = env("LOCALAPPDATA");
    let pdata = env("ProgramData");
    let home = env("USERPROFILE");
    let recent = env("APPDATA").join(r"Microsoft\Windows\Recent");
    let cat = |group: Group, id: &str, kind: Kind, sources: Vec<Source>| Category {
        id: id.to_string(),
        group,
        sub: String::new(),
        name: ts(&format!("junk.cat.{id}")),
        desc: ts(&format!("junk.note.{id}")),
        default_on: kind == Kind::Recommended,
        risk: if kind == Kind::Risky { ts(&format!("junk.risk.{id}")) } else { String::new() },
        sources,
        procs: Vec::new(),
        services: Vec::new(),
    };
    use {Group::*, Kind::*};
    vec![
        // files changed in the last day are left alone: installers still running from there
        cat(System, "temp", Recommended, vec![files(win.join("Temp"), None, 24), files(std::env::temp_dir(), None, 24), files(win.join("SystemTemp"), None, 24)]),
        cat(System, "logs", Recommended, vec![files(win.join("Logs"), None, 0), files(win.clone(), Some("*.log"), 0), files(win.join("Debug"), Some("*.log"), 0)]),
        cat(
            System,
            "reports",
            Recommended,
            vec![
                files(pdata.join(r"Microsoft\Windows\WER\ReportArchive"), None, 0),
                files(pdata.join(r"Microsoft\Windows\WER\ReportQueue"), None, 0),
                files(pdata.join(r"Microsoft\Windows\WER\Temp"), None, 0),
                files(local.join(r"Microsoft\Windows\WER"), None, 0),
                files(local.join("CrashDumps"), None, 0),
                files(win.join("Minidump"), None, 0),
                files(win.clone(), Some("MEMORY.DMP"), 0),
                files(win.join("LiveKernelReports"), None, 0),
            ],
        ),
        // Windows Update keeps its downloads open: paused while they go (what CCleaner does too)
        Category { services: vec!["wuauserv"], ..cat(System, "update_cache", Recommended, vec![files(win.join(r"SoftwareDistribution\Download"), None, 0)]) },
        cat(
            System,
            "caches",
            Recommended,
            vec![
                files(local.join(r"Microsoft\Windows\Explorer"), Some("thumbcache_*.db"), 0),
                files(local.join("D3DSCache"), None, 0),
                files(local.join(r"NVIDIA\DXCache"), None, 0),
                files(local.join(r"NVIDIA\GLCache"), None, 0),
                files(local.join(r"AMD\DxCache"), None, 0),
                files(local.join(r"AMD\DxcCache"), None, 0),
                files(local.join(r"AMD\VkCache"), None, 0),
                files(local.join(r"Intel\ShaderCache"), None, 0),
                files(home.join(r"AppData\LocalLow\NVIDIA\PerDriverVersion\DXCache"), None, 0),
            ],
        ),
        // what is in the bin is gone for good afterwards: the user's call, not a default
        cat(System, "recycle", Risky, vec![Source::RecycleBin]),
        cat(System, "prefetch", Risky, vec![files(win.join("Prefetch"), Some("*.pf"), 0)]),
        cat(System, "event_logs", Risky, vec![Source::EventLogs]),
        cat(Apps, "app_cache", Recommended, vec![Source::AppCaches]),
        // download caches of developer tools: safe, but the next build downloads it all again
        cat(
            Apps,
            "dev_cache",
            Optional,
            vec![
                files(local.join("pnpm-cache"), None, 0),
                files(local.join("npm-cache"), None, 0),
                files(local.join(r"pip\cache"), None, 0),
                files(local.join(r"NuGet\v3-cache"), None, 0),
                files(local.join(r"Yarn\Cache"), None, 0),
                files(local.join("go-build"), None, 0),
                files(home.join(r".cargo\registry\cache"), None, 0),
                files(home.join(r".gradle\caches"), None, 0),
            ],
        ),
        cat(Privacy, "recent", Optional, vec![files(recent.clone(), Some("*.lnk"), 0)]),
        // jump lists hold the items pinned to them as well
        cat(Privacy, "jumplists", Risky, vec![files(recent.join("AutomaticDestinations"), None, 0), files(recent.join("CustomDestinations"), None, 0)]),
    ]
}

/// Chromium caches inside other programs: folders holding "Local State" or "Preferences" (what Chromium keeps
/// in a user-data / profile folder) next to cache folders. Searched below %APPDATA% and %LOCALAPPDATA% (Electron,
/// WebView2 apps) and inside Store app packages (`Packages\<app>\LocalCache|LocalState`, up to five levels:
/// `…\LocalCache\Roaming\Codex\web\Codex\Default`). Only those cache folders are offered, never the app's
/// data; the browsers have their own categories.
pub fn app_cache_dirs() -> Vec<PathBuf> {
    let local = env("LOCALAPPDATA");
    let mut starts = vec![(env("APPDATA"), 4), (local.clone(), 4)];
    for e in std::fs::read_dir(local.join("Packages")).into_iter().flatten().flatten() {
        starts.extend(["LocalCache", "LocalState"].map(|s| (e.path().join(s), 5)));
    }
    let browsers = crate::browser::roots();
    let mut out = Vec::new();
    for (root, max) in starts {
        find_app_caches(root, max, &browsers, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn find_app_caches(root: PathBuf, max: usize, browsers: &[PathBuf], out: &mut Vec<PathBuf>) {
    // top level: big trees that never hold an app's Chromium (Packages is searched on its own)
    const SKIP_TOP: &[&str] = &["packages", "temp", "pnpm-cache", "npm-cache", "go-build", "pip", "nuget", "yarn", "crashdumps", "d3dscache", "nvidia", "programs"];
    // anywhere: Chromium's own big folders, and the caches themselves; no user-data folder lives inside them
    const SKIP_ANY: &[&str] = &["cache", "code cache", "gpucache", "service worker", "indexeddb", "blob_storage", "local storage", "session storage", "node_modules", "shadercache", "grshadercache"];
    let mut stack = vec![(root, 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if browsers.iter().any(|b| dir.starts_with(b)) {
            continue;
        }
        // a user-data root carries caches of its own and its profiles ("Default") theirs: both are taken
        let chromium = dir.join("Local State").is_file() || dir.join("Preferences").is_file();
        if chromium && APP_CACHES.iter().any(|c| dir.join(c).is_dir()) {
            out.push(dir.clone());
        }
        if depth >= max {
            continue;
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(md) = e.metadata() else { continue };
            let name = e.file_name().to_string_lossy().to_lowercase();
            if md.is_dir() && md.file_attributes() & REPARSE == 0 && !SKIP_ANY.contains(&name.as_str()) && !(depth == 0 && SKIP_TOP.contains(&name.as_str())) {
                stack.push((e.path(), depth + 1));
            }
        }
    }
}

/// The cache folders of a Chromium user-data / profile folder (what "cached images and files" means there)
pub const APP_CACHES: &[&str] = &[r"Cache\Cache_Data", "Code Cache", "GPUCache", "DawnCache", "DawnGraphiteCache", "GrShaderCache"];

/// A local hard disk: root ("C:\"), volume label, size and free space in bytes
#[derive(Clone, Debug)]
pub struct Drive {
    pub root: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
}

/// The fixed drives (no USB sticks, network or optical drives)
pub fn drives() -> Vec<Drive> {
    use windows::Win32::Storage::FileSystem::*;
    const DRIVE_FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let root = format!("{}:\\", (b'A' + i) as char);
            let w = obui::win::wide(&root);
            let p = windows::core::PCWSTR(w.as_ptr());
            if unsafe { GetDriveTypeW(p) } != DRIVE_FIXED {
                return None;
            }
            let (mut total, mut free) = (0u64, 0u64);
            unsafe { GetDiskFreeSpaceExW(p, None, Some(&mut total), Some(&mut free)) }.ok()?;
            let mut name = [0u16; 261];
            let _ = unsafe { GetVolumeInformationW(p, Some(&mut name), None, None, None, None) };
            let n = name.iter().position(|&c| c == 0).unwrap_or(0);
            Some(Drive { root, label: String::from_utf16_lossy(&name[..n]), total, free })
        })
        .collect()
}

/// Which drive ("C:\") an entry frees space on
pub fn drive_of(a: &Action) -> Option<String> {
    let s = match a {
        Action::Delete { path, .. } => path.to_string_lossy().into_owned(),
        Action::EmptyRecycleBin { root, .. } => root.clone(),
        Action::Sql { db, .. } => db.to_string_lossy().into_owned(),
        Action::ClearEventLog { .. } => std::env::var("SystemDrive").unwrap_or_default(),
        _ => return None,
    };
    (s.len() >= 2 && s.as_bytes()[1] == b':').then(|| format!("{}\\", s[..2].to_uppercase()))
}

/// Simple glob: `*` = any run of characters, case-insensitive
pub fn glob(pat: &str, name: &str) -> bool {
    fn m(p: &[u8], n: &[u8]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some((b'*', rest)) => (0..=n.len()).any(|i| m(rest, &n[i..])),
            Some((c, rest)) => n.first().is_some_and(|x| x.eq_ignore_ascii_case(c)) && m(rest, &n[1..]),
        }
    }
    m(pat.as_bytes(), name.as_bytes())
}

fn now_ft() -> u64 {
    let ft = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
    (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64
}

/// Scan one category
pub fn scan(c: &Category, cancel: &AtomicBool) -> Vec<Entry> {
    let mut out = Vec::new();
    for s in &c.sources {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match s {
            Source::Files { root, pattern, min_age_h } => {
                let cutoff = if *min_age_h > 0 { now_ft().saturating_sub(min_age_h * HOUR) } else { u64::MAX };
                scan_files(root, pattern.as_deref(), cutoff, cancel, &mut out);
            }
            Source::AppCaches => {
                // one line per cache folder (the app makes it again), not thousands of cache files
                for d in app_cache_dirs() {
                    for c in APP_CACHES {
                        let dir = d.join(c);
                        let mut inner = Vec::new();
                        match walk(&dir, u64::MAX, cancel, &mut inner) {
                            (true, size, time) if size > 0 => out.push(Entry { label: dir.display().to_string(), size, time, records: 0, action: Action::Delete { path: dir, size } }),
                            (true, ..) => {}
                            _ => out.extend(inner),
                        }
                    }
                }
            }
            Source::Inet { flags, dir, what } => {
                let (_, size, time) = walk(dir, u64::MAX, cancel, &mut Vec::new());
                if size > 0 {
                    out.push(Entry { label: what.clone(), size, time, records: 0, action: Action::ClearInet { flags: *flags, what: what.clone() } });
                }
            }
            Source::RecycleBin => out.extend(recycle_bins()),
            Source::EventLogs => out.extend(event_logs(cancel)),
            Source::Sql { db, count, statements, what } => {
                if let Some(n) = crate::browser::count(db, count)
                    && n > 0
                {
                    out.push(Entry { label: what.clone(), size: 0, time: 0, records: n, action: Action::Sql { db: db.clone(), statements: statements.clone(), what: what.clone() } });
                }
            }
        }
    }
    out
}

fn scan_files(root: &Path, pattern: Option<&str>, cutoff: u64, cancel: &AtomicBool, out: &mut Vec<Entry>) {
    let Ok(md) = std::fs::symlink_metadata(root) else { return };
    if md.file_attributes() & REPARSE != 0 || !md.is_dir() {
        return;
    }
    match pattern {
        Some(p) => {
            for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
                let Ok(md) = e.metadata() else { continue };
                if md.is_file() && md.file_attributes() & REPARSE == 0 && glob(p, &e.file_name().to_string_lossy()) && md.last_write_time() < cutoff {
                    let path = e.path();
                    out.push(Entry { label: path.display().to_string(), size: md.len(), time: md.last_write_time(), records: 0, action: Action::Delete { path, size: md.len() } });
                }
            }
        }
        None => {
            walk(root, cutoff, cancel, out);
        }
    }
}

/// Entries for everything below `dir`; returns (whole dir qualifies, total size, newest time)
fn walk(dir: &Path, cutoff: u64, cancel: &AtomicBool, out: &mut Vec<Entry>) -> (bool, u64, u64) {
    let mut all = true;
    let (mut total, mut newest) = (0u64, 0u64);
    let Ok(rd) = std::fs::read_dir(dir) else { return (false, 0, 0) };
    for e in rd.flatten() {
        if cancel.load(Ordering::Relaxed) {
            return (false, total, newest);
        }
        let Ok(md) = e.metadata() else {
            all = false;
            continue;
        };
        let path = e.path();
        if md.file_attributes() & REPARSE != 0 {
            all = false; // never follow, never delete what a link points to
            continue;
        }
        if md.is_dir() {
            let mark = out.len();
            let (sub_all, sub_total, sub_new) = walk(&path, cutoff, cancel, out);
            if sub_all {
                out.truncate(mark); // collapse: delete the folder as a whole
                out.push(Entry { label: path.display().to_string(), size: sub_total, time: sub_new, records: 0, action: Action::Delete { path, size: sub_total } });
            } else {
                all = false;
            }
            total += sub_total;
            newest = newest.max(sub_new);
        } else if md.last_write_time() < cutoff {
            out.push(Entry { label: path.display().to_string(), size: md.len(), time: md.last_write_time(), records: 0, action: Action::Delete { path, size: md.len() } });
            total += md.len();
            newest = newest.max(md.last_write_time());
        } else {
            all = false; // too young
        }
    }
    (all, total, newest)
}

/// One entry per drive whose Recycle Bin is not empty
fn recycle_bins() -> Vec<Entry> {
    use windows::Win32::UI::Shell::*;
    let mut out = Vec::new();
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = format!("{}:\\", (b'A' + i as u8) as char);
        let w = obui::win::wide(&root);
        if unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(w.as_ptr())) } != 3 {
            continue; // fixed disks only
        }
        let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        if unsafe { SHQueryRecycleBinW(windows::core::PCWSTR(w.as_ptr()), &mut info) }.is_ok() && info.i64NumItems > 0 {
            let size = info.i64Size.max(0) as u64;
            let label = crate::i18n::fill(crate::i18n::t("junk.recycle_on"), &[("drive", &root), ("n", &info.i64NumItems.to_string())]);
            out.push(Entry { label, size, time: 0, records: info.i64NumItems as u64, action: Action::EmptyRecycleBin { root, size } });
        }
    }
    out
}

/// Event log channels that hold records
fn event_logs(cancel: &AtomicBool) -> Vec<Entry> {
    use windows::Win32::System::EventLog::*;
    let mut out = Vec::new();
    unsafe {
        let Ok(en) = EvtOpenChannelEnum(None, 0) else { return out };
        let mut buf = vec![0u16; 512];
        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let mut used = 0u32;
            if EvtNextChannelPath(en, Some(&mut buf), &mut used).is_err() {
                break;
            }
            let name = String::from_utf16_lossy(&buf[..used.saturating_sub(1) as usize]);
            let w = obui::win::wide(&name);
            let Ok(log) = EvtOpenLog(None, windows::core::PCWSTR(w.as_ptr()), EvtOpenChannelPath.0) else { continue };
            let num = |prop: EVT_LOG_PROPERTY_ID| -> u64 {
                let mut v = EVT_VARIANT::default();
                let mut used = 0u32;
                if EvtGetLogInfo(log, prop, std::mem::size_of::<EVT_VARIANT>() as u32, Some(&mut v), &mut used).is_ok() { v.Anonymous.UInt64Val } else { 0 }
            };
            let records = num(EvtLogNumberOfLogRecords);
            let size = num(EvtLogFileSize);
            let _ = EvtClose(log);
            if records > 0 {
                out.push(Entry { label: name.clone(), size, time: 0, records, action: Action::ClearEventLog { channel: name, size } });
            }
        }
        let _ = EvtClose(en);
    }
    out
}

pub fn clear_event_log(channel: &str) -> Result<(), String> {
    let w = obui::win::wide(channel);
    unsafe { windows::Win32::System::EventLog::EvtClearLog(None, windows::core::PCWSTR(w.as_ptr()), None, 0) }.map_err(|e| e.message())
}

/// Human size: 1.2 GB / 356 MB / 12 KB
pub fn size_text(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{n} B") } else if v < 10.0 { format!("{v:.1} {}", U[i]) } else { format!("{v:.0} {}", U[i]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app-cache search on the real profile: quick, and never inside a browser
    #[test]
    fn app_caches_found() {
        let t = std::time::Instant::now();
        let dirs = app_cache_dirs();
        eprintln!("{} app cache folders in {:?}", dirs.len(), t.elapsed());
        let browsers = crate::browser::roots();
        assert!(dirs.iter().all(|d| !browsers.iter().any(|b| d.starts_with(b))));
        assert!(dirs.iter().all(|d| APP_CACHES.iter().any(|c| d.join(c).is_dir())));
        assert!(t.elapsed().as_secs() < 10);
    }

    #[test]
    fn drives_and_their_entries() {
        let sys = std::env::var("SystemDrive").unwrap() + "\\";
        let d = drives().into_iter().find(|d| d.root.eq_ignore_ascii_case(&sys)).expect("system drive listed");
        assert!(d.total > 0 && d.free <= d.total);
        assert_eq!(drive_of(&Action::Delete { path: PathBuf::from(r"d:\x\y.tmp"), size: 1 }).as_deref(), Some(r"D:\"));
        assert_eq!(drive_of(&Action::EmptyRecycleBin { root: r"E:\".into(), size: 1 }).as_deref(), Some(r"E:\"));
        assert_eq!(drive_of(&Action::Delete { path: PathBuf::from(r"\\server\share\x"), size: 1 }), None);
    }

    #[test]
    fn globbing() {
        assert!(glob("*.pf", "CHROME.EXE-1234.pf"));
        assert!(glob("thumbcache_*.db", "thumbcache_256.db"));
        assert!(!glob("thumbcache_*.db", "iconcache_256.db"));
        assert!(glob("MEMORY.DMP", "memory.dmp"));
        assert!(!glob("*.log", "a.log.old"));
    }

    #[test]
    fn sizes() {
        assert_eq!(size_text(0), "0 B");
        assert_eq!(size_text(1536), "1.5 KB");
        assert_eq!(size_text(356 * 1024 * 1024), "356 MB");
    }

    /// Whole sub-folders collapse to one entry, young files are kept, links are never entered
    #[test]
    fn walk_collapses_and_skips_links() {
        let root = std::env::temp_dir().join(format!("obc-junk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(r"old\deep")).unwrap();
        std::fs::create_dir_all(root.join("mixed")).unwrap();
        std::fs::write(root.join(r"old\deep\a.tmp"), b"12345").unwrap();
        std::fs::write(root.join(r"old\b.tmp"), b"1").unwrap();
        std::fs::write(root.join(r"mixed\c.tmp"), b"12").unwrap();
        std::fs::write(root.join("top.tmp"), b"123").unwrap();
        // a junction pointing at Windows: must not be entered or listed
        let link = root.join("win");
        let _ = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(env("SystemRoot")).output();
        // everything counts as old (cutoff in the future)
        let mut out = Vec::new();
        scan_files(&root, None, u64::MAX, &AtomicBool::new(false), &mut out);
        let labels: Vec<String> = out.iter().map(|e| e.label.clone()).collect();
        assert!(labels.contains(&root.join("old").display().to_string()), "{labels:?}");
        assert!(labels.contains(&root.join("mixed").display().to_string()));
        assert!(labels.contains(&root.join("top.tmp").display().to_string()));
        assert!(!labels.iter().any(|l| l.contains("win")), "{labels:?}");
        assert_eq!(out.iter().map(|e| e.size).sum::<u64>(), 11);
        // nothing counts as old: the "young" files stay out
        let mut young = Vec::new();
        scan_files(&root, None, 0, &AtomicBool::new(false), &mut young);
        assert!(young.is_empty(), "{young:?}");
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&root);
    }
}
