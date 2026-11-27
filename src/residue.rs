//! Leftovers of an uninstalled (or force-removed) program: folders, shortcuts and registry keys,
//! matched by install folder, product name and publisher.
//!
//! Three levels, only the first two pre-ticked:
//! - High: the install folder, the uninstall entry, `Software\Publisher\Product`, shortcuts pointing
//!   into the install folder.
//! - Medium: folders / keys in the usual places named like the product.
//! - Low: folders / keys named like the publisher (often shared with its other products).
//!
//! Never matched: names shorter than 4 characters, generic names (Microsoft, Common Files…), anything
//! another installed program lives in, and everything on the protection list.

use std::path::{Path, PathBuf};

use crate::exec::Action;
use crate::programs::Program;
use crate::reg::{self, Hive, Key};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    High,
    Medium,
    Low,
}

#[derive(Clone, Debug)]
pub struct Residue {
    pub label: String,
    pub level: Level,
    pub size: u64,
    pub action: Action,
    pub is_key: bool,
}

/// Lower-case, version numbers / brackets / architecture tags removed, only letters and digits kept.
/// "Notepad++ 8.6.4 (64-bit x64)" → "notepad"
pub fn norm(s: &str) -> String {
    let mut t = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = (depth as i32 - 1).max(0) as usize,
            _ if depth == 0 => t.push(c),
            _ => {}
        }
    }
    let drop = ["x64", "x86", "64bit", "32bit", "64-bit", "32-bit", "amd64", "win64", "win32", "version", "edition", "(64", "setup", "uninstall"];
    let words: Vec<String> = t
        .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
        .map(|w| w.to_lowercase())
        .filter(|w| !w.is_empty())
        .filter(|w| !drop.contains(&w.as_str()))
        // version-like: v1.2, 8.6.4 (plain integers stay: "7-Zip", "Office 2016")
        .filter(|w| {
            let d = w.strip_prefix('v').unwrap_or(w);
            let numeric = !d.is_empty() && d.chars().all(|c| c.is_ascii_digit() || c == '.');
            !(numeric && (d.contains('.') || w.starts_with('v')))
        })
        .collect();
    words.join("").chars().filter(|c| c.is_alphanumeric()).collect()
}

const GENERIC: &[&str] = &[
    "microsoft", "windows", "commonfiles", "common", "google", "intel", "nvidia", "amd", "adobe", "apple", "mozilla", "oracle", "packages", "programs", "program", "programfiles", "temp", "cache", "data", "appdata", "apps", "app", "software", "system", "shared", "users", "default", "local", "roaming", "microsoftcorporation", "corporation", "inc", "ltd", "llc", "gmbh", "company", "classes", "policies", "wow6432node", "clients", "obroom", "obcleaner",
];

fn usable(n: &str) -> bool {
    n.chars().count() >= 4 && !GENERIC.contains(&n)
}

/// Publisher names carry legal suffixes: "Mozilla Corporation" → "mozilla"
fn norm_publisher(s: &str) -> String {
    let mut t = s.to_lowercase();
    for suf in [", inc.", " inc.", " inc", " corporation", " corp.", " corp", " co., ltd.", " co.,ltd.", " co. ltd", " ltd.", " ltd", " llc", " gmbh", " s.a.", " limited", " software", " technologies", " foundation"] {
        if let Some(x) = t.strip_suffix(suf) {
            t = x.to_string();
        }
    }
    norm(&t)
}

fn env(n: &str) -> PathBuf {
    std::env::var_os(n).map(PathBuf::from).unwrap_or_default()
}

fn roots() -> Vec<PathBuf> {
    let mut v = vec![env("ProgramFiles"), env("ProgramFiles(x86)"), env("ProgramData"), env("LOCALAPPDATA"), env("APPDATA"), env("LOCALAPPDATA").join("Programs")];
    v.retain(|p| !p.as_os_str().is_empty() && p.is_dir());
    v.dedup();
    v
}

fn shortcut_dirs() -> Vec<PathBuf> {
    vec![
        env("APPDATA").join(r"Microsoft\Windows\Start Menu\Programs"),
        env("ProgramData").join(r"Microsoft\Windows\Start Menu\Programs"),
        env("USERPROFILE").join("Desktop"),
        env("PUBLIC").join("Desktop"),
    ]
}

fn lower(p: &Path) -> String {
    p.to_string_lossy().to_lowercase().trim_end_matches('\\').to_string()
}

fn inside(p: &str, dir: &str) -> bool {
    !dir.is_empty() && (p == dir || p.strip_prefix(dir).is_some_and(|r| r.starts_with('\\')))
}

/// The folder the program lives in: InstallLocation, else the uninstaller's folder when that is a
/// direct child of one of the usual roots (C:\Program Files\App\unins000.exe → C:\Program Files\App)
pub fn install_dir(p: &Program) -> Option<PathBuf> {
    if let Some(d) = p.folder() {
        return Some(d);
    }
    let exe = crate::cmdline::target(&p.uninstall).or_else(|| Some(PathBuf::from(crate::cmdline::icon_location(&p.icon).0)))?;
    let dir = exe.parent()?.to_path_buf();
    let parent = lower(dir.parent()?);
    (dir.is_dir() && roots().iter().any(|r| lower(r) == parent)).then_some(dir)
}

/// Leftovers of `p`. `others` = every other installed program (their folders are never proposed)
pub fn scan(p: &Program, others: &[Program]) -> Vec<Residue> {
    let mut out: Vec<Residue> = Vec::new();
    let name = norm(&p.name);
    let publ = norm_publisher(&p.publisher);
    let install = install_dir(p);
    let install_l = install.as_deref().map(lower).unwrap_or_default();
    let busy: Vec<String> = others.iter().filter_map(|o| o.folder()).map(|d| lower(&d)).filter(|d| !d.is_empty()).collect();
    let taken = |path: &Path| {
        let l = lower(path);
        // the folder holds another program, or another program's folder holds it
        busy.iter().any(|b| inside(b, &l) || inside(&l, b))
    };
    let other_publishers = others.iter().filter(|o| norm_publisher(&o.publisher) == publ).count();
    let add_dir = |out: &mut Vec<Residue>, path: PathBuf, level: Level| {
        if !path.is_dir() || taken(&path) || crate::protect::path_protected(&path) {
            return;
        }
        let l = lower(&path);
        if out.iter().any(|r| !r.is_key && inside(&l, &r.label.to_lowercase())) {
            return; // already inside something listed
        }
        out.retain(|r| r.is_key || !inside(&r.label.to_lowercase(), &l)); // replaces what it contains
        let size = crate::programs::dir_size(&path, &std::sync::atomic::AtomicBool::new(false));
        out.push(Residue { label: path.display().to_string(), level, size, action: Action::Delete { path, size }, is_key: false });
    };
    // install folder
    if let Some(d) = &install {
        add_dir(&mut out, d.clone(), Level::High);
    }
    // folders named like the product (or publisher\product) in the usual places
    if usable(&name) || usable(&publ) {
        for root in roots() {
            for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
                let n = norm(&e.file_name().to_string_lossy());
                if !e.path().is_dir() {
                    continue;
                }
                if usable(&name) && n == name {
                    add_dir(&mut out, e.path(), Level::Medium);
                } else if usable(&publ) && n == publ {
                    // publisher folder: look for the product inside, else the whole folder as Low
                    let mut found = false;
                    for s in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                        if usable(&name) && norm(&s.file_name().to_string_lossy()) == name && s.path().is_dir() {
                            add_dir(&mut out, s.path(), Level::Medium);
                            found = true;
                        }
                    }
                    if !found && other_publishers == 0 {
                        add_dir(&mut out, e.path(), Level::Low);
                    }
                }
            }
        }
    }
    // shortcuts pointing into the install folder
    for dir in shortcut_dirs() {
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let path = e.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let Some((target, _)) = crate::cmdline::shortcut(&path) else { continue };
                let t = target.to_lowercase();
                let hit = inside(&t, &install_l) || (usable(&name) && norm(&path.file_stem().unwrap_or_default().to_string_lossy()) == name && !Path::new(&target).exists());
                if hit && !crate::protect::path_protected(&path) {
                    out.push(Residue { label: path.display().to_string(), level: Level::High, size: 0, action: Action::Delete { path, size: 0 }, is_key: false });
                }
            }
        }
    }
    // registry
    let add_key = |out: &mut Vec<Residue>, k: Key, level: Level| {
        if reg::exists(&k) && !crate::protect::key_protected(&k) && !out.iter().any(|r| r.is_key && r.label == k.short()) {
            out.push(Residue { label: k.short(), level, size: 0, action: Action::DeleteKey(k), is_key: true });
        }
    };
    if let Some(k) = &p.key {
        add_key(&mut out, k.clone(), Level::High);
    }
    for soft in [Key::new(Hive::Cu, "Software"), Key::new(Hive::Lm, "SOFTWARE"), Key::new(Hive::Lm, r"SOFTWARE\WOW6432Node")] {
        for sub in reg::subkeys(&soft) {
            let n = norm(&sub);
            if usable(&name) && n == name {
                add_key(&mut out, soft.child(&sub), Level::Medium);
            } else if usable(&publ) && n == publ {
                let pk = soft.child(&sub);
                let mut found = false;
                for s in reg::subkeys(&pk) {
                    if usable(&name) && norm(&s) == name {
                        add_key(&mut out, pk.child(&s), Level::High);
                        found = true;
                    }
                }
                if !found && other_publishers == 0 {
                    add_key(&mut out, pk, Level::Low);
                }
            }
        }
    }
    out.sort_by(|a, b| a.level.cmp(&b.level).then(a.is_key.cmp(&b.is_key)).then(a.label.cmp(&b.label)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizing() {
        assert_eq!(norm("Notepad++ 8.6.4 (64-bit x64)"), "notepad");
        assert_eq!(norm("Notepad++"), "notepad");
        assert_eq!(norm("7-Zip 23.01 (x64)"), "7zip");
        assert_eq!(norm("Mozilla Firefox (x64 zh-CN)"), "mozillafirefox");
        assert_eq!(norm("VLC media player"), "vlcmediaplayer");
        assert_eq!(norm("微信"), "微信");
        assert_eq!(norm_publisher("Mozilla Corporation"), "mozilla");
        assert_eq!(norm_publisher("Tencent Technology (Shenzhen) Company Limited"), "tencenttechnologycompany");
        assert!(!usable("vlc"));
        assert!(!usable("microsoft"));
        assert!(usable("notepad"));
    }

    /// A fake product under %LOCALAPPDATA%\Programs: its folder and Software\<Publisher>\<Product> key
    /// are found; another program's folder never is
    #[test]
    fn finds_leftovers_but_not_others() {
        let root = env("LOCALAPPDATA").join("Programs");
        let app = root.join(format!("ObcTestProduct{}", std::process::id()));
        let other = root.join(format!("ObcOtherThing{}", std::process::id()));
        std::fs::create_dir_all(app.join("bin")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(app.join(r"bin\a.dll"), b"1234").unwrap();
        let vendor = Key::new(Hive::Cu, format!(r"Software\ObcTestVendor{}", std::process::id()));
        reg::set_string(&vendor.child(&format!("ObcTestProduct{}", std::process::id())), "x", "1").unwrap();
        let p = Program { name: format!("ObcTestProduct{} 1.2.3 (x64)", std::process::id()), publisher: format!("ObcTestVendor{} Inc.", std::process::id()), uninstall: format!(r#""{}\unins000.exe" /S"#, app.display()), ..Default::default() };
        let o = Program { name: "Other".into(), location: other.display().to_string(), ..Default::default() };
        let r = scan(&p, &[o]);
        let labels: Vec<(String, Level)> = r.iter().map(|x| (x.label.clone(), x.level)).collect();
        assert!(labels.iter().any(|(l, lv)| *l == app.display().to_string() && *lv == Level::High), "{labels:?}");
        assert!(labels.iter().any(|(l, _)| l.contains(&format!(r"ObcTestVendor{}\ObcTestProduct", std::process::id()))), "{labels:?}");
        assert!(!labels.iter().any(|(l, _)| l.contains("ObcOtherThing")));
        assert_eq!(r.iter().find(|x| !x.is_key).map(|x| x.size), Some(4));
        let _ = reg::delete_tree(&vendor);
        let _ = std::fs::remove_dir_all(&app);
        let _ = std::fs::remove_dir_all(&other);
    }
}
