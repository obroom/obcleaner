//! Every product name, URL, window class and file name in one place. build.rs reads DISPLAY / VENDOR
//! from here for VERSIONINFO, so renaming only touches this file.

use std::io::Write;
use std::path::PathBuf;

use windows::core::{PCWSTR, w};

pub const DISPLAY: &str = "ObCleaner";
#[allow(dead_code)] // read by build.rs (VERSIONINFO), not by the program
pub const VENDOR: &str = "Obroom";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const REPO_URL: &str = "https://github.com/obroom/obcleaner";
/// Update check: GitHub's "latest release" API, so the check works without our own website
pub const RELEASES_API: &str = "https://api.github.com/repos/obroom/obcleaner/releases/latest";
/// Where a newer version is downloaded from
pub const RELEASES_URL: &str = "https://github.com/obroom/obcleaner/releases/latest";

/// Our other programs, shown under Settings > About: (name, website, i18n key of the tagline)
pub const SIBLINGS: [(&str, &str, &str); 3] = [
    ("HotKit", "https://hotkit.app", "settings.hotkit_desc"),
    ("ObCommander", "https://obcommander.com", "settings.obcmd_desc"),
    ("ObEdit", "https://obedit.obroom.com", "settings.obedit_desc"),
];

pub const CLS_MAIN: PCWSTR = w!("ObCleanerMain");
/// WM_COPYDATA tag for forwarded command lines
pub const COPYDATA_ARGS: usize = 0x4F42_4341; // "OBCA"

/// Test hook: skip the elevation relaunch (sandbox / tests run unelevated)
pub const ENV_NO_ELEVATE: &str = "OBCLEANER_NO_ELEVATE";
/// Write obcleaner.log in release builds too
pub const ENV_LOG: &str = "OBCLEANER_LOG";

pub const CONFIG_FILE: &str = "config.toml";
/// One line per change made to the system (what was deleted / renamed / killed), so "what did you delete?" has an answer
pub const ACTIONS_LOG: &str = "obcleaner-actions.log";
pub const LOG_FILE: &str = "obcleaner.log";

/// Portable: config, backups and logs live next to the exe
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(|| PathBuf::from("."))
}

/// Where automatic .reg backups go
pub fn backup_dir() -> PathBuf {
    exe_dir().join("backup").join("reg")
}

/// Local time as "yyyy-MM-dd HH:mm:ss"
pub fn now_text() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Local time for file names: "yyyyMMdd-HHmmss"
pub fn stamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

struct FileLog;

impl log::Log for FileLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        log_line(&format!("[{}] {}", r.level(), r.args()));
    }
    fn flush(&self) {}
}

fn logging() -> bool {
    cfg!(debug_assertions) || std::env::var_os(ENV_LOG).is_some()
}

/// Append a line to obcleaner.log (debug builds always, release only with OBCLEANER_LOG set)
pub fn log_line(s: &str) {
    if !logging() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(exe_dir().join(LOG_FILE)) {
        let _ = writeln!(f, "{} {s}", now_text());
    }
}

/// Route the `log` facade (obunlock logs through it) into obcleaner.log
pub fn install_logger() {
    static L: FileLog = FileLog;
    if log::set_logger(&L).is_ok() {
        log::set_max_level(if logging() { log::LevelFilter::Info } else { log::LevelFilter::Off });
    }
}
