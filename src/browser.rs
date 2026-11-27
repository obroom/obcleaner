//! Browser data as junk categories: cache, cookies, history, downloads list, form autofill.
//! Chromium browsers (Chrome, Edge, Brave, Vivaldi, Opera, the Store-packaged DuckDuckGo and Arc, the
//! common Chinese ones) from a table, every profile of each; Firefox and its forks from profiles.ini.
//! A browser that isn't installed has no profile folder and simply doesn't show up.
//!
//! History, downloads and autofill are rows in SQLite files: they are removed with SQL in one
//! transaction (rolled back on any error, e.g. a schema we don't know) and the file is vacuumed.
//! Firefox keeps bookmarks in the same places.sqlite as history, so that file is never deleted whole.
//! Passwords, bookmarks and extensions are never touched.

use std::path::{Path, PathBuf};

use crate::junk::{Category, Source};

/// Where a Chromium browser keeps its User Data folder
enum Base {
    /// Below %LOCALAPPDATA%
    Local,
    /// Below %APPDATA%, with the cache under the same path in %LOCALAPPDATA% (Opera)
    Roaming,
    /// Below the Store package folder `%LOCALAPPDATA%\Packages\<family name>_<publisher hash>`
    Package(&'static str),
}

struct Chromium {
    id: &'static str,
    name: &'static str,
    /// User Data folder (or the single profile, for Opera) below its base
    dir: &'static str,
    base: Base,
    proc_name: &'static str,
}

const CHROMIUM: &[Chromium] = &[
    Chromium { id: "chrome", name: "Google Chrome", dir: r"Google\Chrome\User Data", base: Base::Local, proc_name: "chrome.exe" },
    Chromium { id: "edge", name: "Microsoft Edge", dir: r"Microsoft\Edge\User Data", base: Base::Local, proc_name: "msedge.exe" },
    Chromium { id: "brave", name: "Brave", dir: r"BraveSoftware\Brave-Browser\User Data", base: Base::Local, proc_name: "brave.exe" },
    Chromium { id: "vivaldi", name: "Vivaldi", dir: r"Vivaldi\User Data", base: Base::Local, proc_name: "vivaldi.exe" },
    Chromium { id: "opera", name: "Opera", dir: r"Opera Software\Opera Stable", base: Base::Roaming, proc_name: "opera.exe" },
    Chromium { id: "opera_gx", name: "Opera GX", dir: r"Opera Software\Opera GX Stable", base: Base::Roaming, proc_name: "opera.exe" },
    // WebView2 inside a Store package (checked on a real install)
    Chromium { id: "duckduckgo", name: "DuckDuckGo", dir: r"LocalState\DDGWebView", base: Base::Package("DuckDuckGo.DesktopBrowser_"), proc_name: "duckduckgo.exe" },
    Chromium { id: "arc", name: "Arc", dir: r"LocalCache\Local\Arc\User Data", base: Base::Package("TheBrowserCompany.Arc_"), proc_name: "arc.exe" },
    Chromium { id: "360chrome", name: "360 Speed Browser", dir: r"360Chrome\Chrome\User Data", base: Base::Local, proc_name: "360chrome.exe" },
    Chromium { id: "qqbrowser", name: "QQ Browser", dir: r"Tencent\QQBrowser\User Data", base: Base::Local, proc_name: "qqbrowser.exe" },
];

/// A browser's name in the current language (`browser.name_<id>`), else its own
fn display_name(id: &str, name: &str) -> String {
    let key = format!("browser.name_{id}");
    let s = crate::i18n::ts(&key);
    if s == key { name.to_string() } else { s }
}

impl Chromium {
    fn root(&self) -> Option<PathBuf> {
        match self.base {
            Base::Local => Some(env("LOCALAPPDATA").join(self.dir)),
            Base::Roaming => Some(env("APPDATA").join(self.dir)),
            Base::Package(family) => std::fs::read_dir(env("LOCALAPPDATA").join("Packages")).ok()?.flatten().find(|e| e.file_name().to_string_lossy().starts_with(family)).map(|e| e.path().join(self.dir)),
        }
    }
}

/// Firefox and its forks: (id, name, folder below %APPDATA% and %LOCALAPPDATA%, process)
const GECKO: &[(&str, &str, &str, &str)] = &[
    ("firefox", "Firefox", r"Mozilla\Firefox", "firefox.exe"),
    ("librewolf", "LibreWolf", "librewolf", "librewolf.exe"),
    ("waterfox", "Waterfox", "Waterfox", "waterfox.exe"),
    ("floorp", "Floorp", "Floorp", "floorp.exe"),
    ("zen", "Zen", "zen", "zen.exe"),
];

/// The five things that can be cleaned, in display order; none is on by default (the cache only comes back
/// as every site loads it again; history and autofill are things people want to keep; cookies sign them out
/// of every site: the risky one)
pub const ITEMS: &[(&str, bool)] = &[("cache", false), ("history", false), ("downloads", false), ("autofill", false), ("cookies", false)];

fn env(name: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_default()
}

/// Profiles of a Chromium browser: folders holding a Preferences file ("Default", "Profile 1"…);
/// Opera keeps a single profile in its root folder
fn chromium_profiles(root: &Path) -> Vec<PathBuf> {
    if root.join("Preferences").is_file() {
        return vec![root.to_path_buf()];
    }
    let mut v: Vec<PathBuf> = std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.join("Preferences").is_file()).collect();
    v.sort();
    v
}

/// Profile folders of a Firefox-family browser from its profiles.ini: (roaming folder, local folder with the cache)
fn firefox_profiles(dir: &str) -> Vec<(PathBuf, PathBuf)> {
    let base = env("APPDATA").join(dir);
    let Ok(ini) = std::fs::read_to_string(base.join("profiles.ini")) else { return Vec::new() };
    let mut out = Vec::new();
    let (mut path, mut relative) = (None::<String>, true);
    let mut flush = |path: &mut Option<String>, relative: bool| {
        if let Some(p) = path.take() {
            let p = p.replace('/', "\\");
            let roam = if relative { base.join(&p) } else { PathBuf::from(&p) };
            // the cache lives under %LOCALAPPDATA% with the same relative path
            let local = if relative { env("LOCALAPPDATA").join(dir).join(&p) } else { roam.clone() };
            if roam.is_dir() {
                out.push((roam, local));
            }
        }
    };
    for line in ini.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            flush(&mut path, relative);
            relative = true;
        } else if let Some(v) = l.strip_prefix("Path=") {
            path = Some(v.to_string());
        } else if let Some(v) = l.strip_prefix("IsRelative=") {
            relative = v.trim() != "0";
        }
    }
    flush(&mut path, relative);
    out.sort();
    out.dedup();
    out
}

fn file_source(p: PathBuf) -> Option<Source> {
    // a single file: list it through its folder with an exact-name pattern
    let name = p.file_name()?.to_string_lossy().into_owned();
    Some(Source::Files { root: p.parent()?.to_path_buf(), pattern: Some(name), min_age_h: 0 })
}

fn sql(db: PathBuf, count: &str, statements: &[&str], what: String) -> Option<Source> {
    db.is_file().then(|| Source::Sql { db, count: count.into(), statements: statements.iter().map(|s| s.to_string()).collect(), what })
}

/// A profile folder of an installed browser (for the extension list, extensions.rs)
pub struct Profile {
    pub browser: &'static str,
    /// Chromium: the folder holding Preferences; Firefox: the roaming profile folder
    pub dir: PathBuf,
    pub chromium: bool,
}

/// Every profile of every installed browser
pub fn profiles() -> Vec<Profile> {
    let mut out = Vec::new();
    for b in CHROMIUM {
        for dir in b.root().map(|r| chromium_profiles(&r)).unwrap_or_default() {
            out.push(Profile { browser: b.id, dir, chromium: true });
        }
    }
    for &(id, _, dir, _) in GECKO {
        for (roam, _) in firefox_profiles(dir) {
            out.push(Profile { browser: id, dir: roam, chromium: false });
        }
    }
    out
}

/// A browser by id ("chrome", "firefox"…): its name in the current language, process name, Chromium or not
pub fn browser(id: &str) -> Option<(String, &'static str, bool)> {
    CHROMIUM.iter().find(|b| b.id == id).map(|b| (display_name(b.id, b.name), b.proc_name, true)).or_else(|| GECKO.iter().find(|g| g.0 == id).map(|g| (display_name(g.0, g.1), g.3, false)))
}

/// User Data folders of the installed Chromium browsers (the app-cache search leaves them to their categories)
pub fn roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = CHROMIUM.iter().filter_map(Chromium::root).collect();
    // Opera's cache half under %LOCALAPPDATA%
    v.extend(CHROMIUM.iter().filter(|b| matches!(b.base, Base::Roaming)).map(|b| env("LOCALAPPDATA").join(b.dir)));
    v.retain(|r| r.is_dir());
    v
}

/// The five categories of one browser (cache, history…) that have something to look at, covering all
/// its profiles; `sub` = the browser, the middle level of the category tree
fn browser_categories(bid: &str, bname: &str, proc_name: &'static str, src: Vec<Vec<Source>>) -> impl Iterator<Item = Category> {
    use crate::i18n::{t, ts};
    let (bid, bname) = (bid.to_string(), bname.to_string());
    ITEMS.iter().zip(src).filter(|(_, s)| !s.is_empty()).map(move |(&(item, on), sources)| Category {
        id: format!("{bid}.{item}"),
        group: crate::junk::Group::Browser,
        sub: bname.clone(),
        name: ts(&format!("browser.{item}")),
        desc: ts(&format!("browser.desc_{item}")),
        default_on: on,
        risk: if item == "cookies" { t("browser.risk_cookies").to_string() } else { String::new() },
        sources,
        procs: vec![proc_name],
        services: Vec::new(),
    })
}

/// Every installed browser's categories, every profile of each (the details list says which profile)
pub fn categories() -> Vec<Category> {
    use crate::i18n::{fill, t, ts};
    let mut out = Vec::new();
    let pname = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    for b in CHROMIUM {
        let Some(root) = b.root() else { continue };
        let profiles = chromium_profiles(&root);
        if profiles.is_empty() {
            continue;
        }
        let bname = display_name(b.id, b.name);
        let mut src: Vec<Vec<Source>> = ITEMS.iter().map(|_| Vec::new()).collect();
        for (k, &(item, _)) in ITEMS.iter().enumerate() {
            let src = &mut src[k];
            for p in &profiles {
                let what = fill(t("browser.in_profile"), &[("browser", &bname), ("item", &ts(&format!("browser.{item}"))), ("profile", &pname(p))]);
                match item {
                    "cache" => {
                        // Opera keeps its cache under %LOCALAPPDATA%
                        let cache_root = if matches!(b.base, Base::Roaming) { env("LOCALAPPDATA").join(b.dir) } else { p.clone() };
                        // what Chrome itself calls "cached images and files"; Service Worker storage is
                        // site data (offline web apps), not cache
                        for d in [r"Cache\Cache_Data", "Code Cache", "GPUCache"] {
                            src.push(Source::Files { root: cache_root.join(d), pattern: None, min_age_h: 0 });
                        }
                    }
                    "cookies" => {
                        for f in [r"Network\Cookies", r"Network\Cookies-journal", "Cookies", "Cookies-journal"] {
                            src.extend(file_source(p.join(f)).filter(|_| p.join(f).is_file()));
                        }
                    }
                    "history" => src.extend(sql(
                        p.join("History"),
                        "SELECT count(*) FROM urls",
                        &["DELETE FROM visits", "DELETE FROM urls", "DELETE FROM keyword_search_terms", "DELETE FROM segment_usage", "DELETE FROM segments"],
                        what,
                    )),
                    "downloads" => src.extend(sql(p.join("History"), "SELECT count(*) FROM downloads", &["DELETE FROM downloads_url_chains", "DELETE FROM downloads"], what)),
                    _ => src.extend(sql(p.join("Web Data"), "SELECT count(*) FROM autofill", &["DELETE FROM autofill"], what)),
                }
            }
        }
        out.extend(browser_categories(b.id, &bname, b.proc_name, src));
    }
    for &(gid, gname, gdir, gproc) in GECKO {
        let ff = firefox_profiles(gdir);
        if ff.is_empty() {
            continue;
        }
        let bname = display_name(gid, gname);
        let mut src: Vec<Vec<Source>> = ITEMS.iter().map(|_| Vec::new()).collect();
        for (k, &(item, _)) in ITEMS.iter().enumerate() {
            let src = &mut src[k];
            for (roam, local) in &ff {
                let what = fill(t("browser.in_profile"), &[("browser", &bname), ("item", &ts(&format!("browser.{item}"))), ("profile", &pname(roam))]);
                match item {
                    "cache" => src.push(Source::Files { root: local.join("cache2"), pattern: None, min_age_h: 0 }),
                    "cookies" => {
                        for f in ["cookies.sqlite", "cookies.sqlite-wal", "cookies.sqlite-shm"] {
                            src.extend(file_source(roam.join(f)).filter(|_| roam.join(f).is_file()));
                        }
                    }
                    // visits only: moz_places rows are shared with bookmarks and guarded by Firefox's own SQL functions
                    "history" => src.extend(sql(roam.join("places.sqlite"), "SELECT count(*) FROM moz_historyvisits", &["DELETE FROM moz_historyvisits"], what)),
                    "downloads" => src.extend(sql(
                        roam.join("places.sqlite"),
                        "SELECT count(*) FROM moz_annos WHERE anno_attribute_id IN (SELECT id FROM moz_anno_attributes WHERE name LIKE 'downloads/%')",
                        &["DELETE FROM moz_annos WHERE anno_attribute_id IN (SELECT id FROM moz_anno_attributes WHERE name LIKE 'downloads/%')"],
                        what,
                    )),
                    _ => src.extend(sql(roam.join("formhistory.sqlite"), "SELECT count(*) FROM moz_formhistory", &["DELETE FROM moz_formhistory"], what)),
                }
            }
        }
        out.extend(browser_categories(gid, &bname, gproc, src));
    }
    out.extend(internet_explorer());
    out
}

/// Internet Explorer (and everything else on WinINet: IE mode, old WebBrowser controls): the cache is plain
/// files; history, cookies and form data live in a database Windows keeps open, so Windows clears those
fn internet_explorer() -> Vec<Category> {
    use crate::i18n::ts;
    if !env("SystemRoot").join(r"System32\inetcpl.cpl").is_file() {
        return Vec::new();
    }
    let win = env("LOCALAPPDATA").join(r"Microsoft\Windows");
    let inet = |flags: u32, dir: &str, item: &str| vec![Source::Inet { flags, dir: win.join(dir), what: format!("Internet Explorer · {}", ts(&format!("browser.{item}"))) }];
    let src: Vec<Vec<Source>> = ITEMS
        .iter()
        .map(|&(item, _)| match item {
            "cache" => vec![Source::Files { root: win.join("INetCache"), pattern: None, min_age_h: 0 }],
            "history" => inet(1, "History", item),
            "cookies" => inet(2, "INetCookies", item),
            // the downloads list and form data have no folder of their own to show
            _ => Vec::new(),
        })
        .collect();
    browser_categories("ie", "Internet Explorer", "iexplore.exe", src).collect()
}

/// Row count of a query; None when the file or table is not what we expect (the item is then not offered)
pub fn count(db: &Path, query: &str) -> Option<u64> {
    // read-only, and never wait on a browser holding a write lock
    let c = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = c.busy_timeout(std::time::Duration::from_millis(300));
    c.query_row(query, [], |r| r.get::<_, i64>(0)).ok().map(|n| n.max(0) as u64)
}

/// Process ids of running programs with these exe names (lower-case)
pub fn running(names: &[&str]) -> Vec<(u32, String)> {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut pe).is_ok();
        while ok {
            let n = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
            let name = String::from_utf16_lossy(&pe.szExeFile[..n]).to_lowercase();
            if names.contains(&name.as_str()) {
                out.push((pe.th32ProcessID, name));
            }
            ok = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

/// Ask a running browser to close: WM_CLOSE to its visible top-level windows, then wait up to 5 s.
/// Returns true when none of its processes is left.
pub fn close(names: &[&str]) -> bool {
    use windows::Win32::Foundation::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    let pids: Vec<u32> = running(names).into_iter().map(|(p, _)| p).collect();
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let pids = unsafe { &*(lp.0 as *const Vec<u32>) };
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pids.contains(&pid) && IsWindowVisible(h).as_bool() {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&pids as *const _ as isize));
    }
    for _ in 0..50 {
        if running(names).is_empty() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    running(names).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Chromium statements run against a database with that schema (made here), and a wrong schema
    /// is reported by count() as "not offered" instead of failing later
    #[test]
    fn chromium_sql_matches_schema() {
        let d = std::env::temp_dir().join(format!("obc-br-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let db = d.join("History");
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute_batch(
                "CREATE TABLE urls(id INTEGER PRIMARY KEY, url TEXT);
                 CREATE TABLE visits(id INTEGER PRIMARY KEY, url INTEGER);
                 CREATE TABLE keyword_search_terms(term TEXT);
                 CREATE TABLE segments(id INTEGER);
                 CREATE TABLE segment_usage(id INTEGER);
                 CREATE TABLE downloads(id INTEGER);
                 CREATE TABLE downloads_url_chains(id INTEGER);
                 INSERT INTO urls VALUES (1,'a'),(2,'b'); INSERT INTO visits VALUES (1,1); INSERT INTO downloads VALUES (1);",
            )
            .unwrap();
        }
        assert_eq!(count(&db, "SELECT count(*) FROM urls"), Some(2));
        assert_eq!(count(&db, "SELECT count(*) FROM nope"), None);
        let rep = crate::exec::run(
            &[crate::exec::Action::Sql {
                db: db.clone(),
                statements: ["DELETE FROM visits", "DELETE FROM urls", "DELETE FROM keyword_search_terms", "DELETE FROM segment_usage", "DELETE FROM segments"].map(String::from).to_vec(),
                what: "history".into(),
            }],
            crate::exec::DeleteMode::Permanent,
            false,
            "test",
        );
        assert_eq!(rep.count(crate::exec::Status::Done), 1, "{:?}", rep.outcomes);
        assert_eq!(count(&db, "SELECT count(*) FROM urls"), Some(0));
        // downloads untouched by the history statements
        assert_eq!(count(&db, "SELECT count(*) FROM downloads"), Some(1));
        let _ = std::fs::remove_dir_all(&d);
    }
}
