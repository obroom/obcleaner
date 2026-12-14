//! Registry leftovers that point at things that are gone:
//! uninstall entries whose program and folder are missing, SharedDLLs entries for missing files,
//! file types whose ProgID or open command is gone, folder / drive default actions (a moved file manager), Run entries for missing programs, and Start menu /
//! desktop shortcuts with a missing target (files, but asked for here).
//!
//! Only what is surely missing is offered ([`Check::Missing`]): network shares, removable or absent
//! drives and commands we can't parse count as "can't tell" and are left alone.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::cmdline::{Check, check_command, check_path};
use crate::exec::Action;
use crate::reg::{self, Hive, Key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Uninstall,
    SharedDll,
    FileType,
    Run,
    Shortcut,
    /// App Paths (what Win+R finds by name)
    AppPath,
    /// Classes\Applications (the "Open with" list)
    Application,
    Font,
    MuiCache,
    Sound,
    Help,
}

/// Each kind looks for one thing that points at a file: only "surely gone" ([`Check::Missing`]) is offered.
/// Left out on purpose, however CCleaner does them: COM class ids, type libraries, Windows Installer folders
/// and services (a wrong "missing" there breaks programs or Windows itself), and the Start menu order
/// (nothing to gain)
pub const KINDS: &[Kind] = &[Kind::Uninstall, Kind::SharedDll, Kind::FileType, Kind::Run, Kind::Shortcut, Kind::AppPath, Kind::Application, Kind::Font, Kind::MuiCache, Kind::Sound, Kind::Help];

impl Kind {
    pub fn id(self) -> &'static str {
        match self {
            Kind::Uninstall => "uninstall",
            Kind::SharedDll => "shared_dll",
            Kind::FileType => "file_type",
            Kind::Run => "run",
            Kind::Shortcut => "shortcut",
            Kind::AppPath => "app_path",
            Kind::Application => "application",
            Kind::Font => "font",
            Kind::MuiCache => "mui_cache",
            Kind::Sound => "sound",
            Kind::Help => "help",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Problem {
    /// The key / value / file
    pub label: String,
    /// What it points at
    pub detail: String,
    pub action: Action,
}

fn uninstall_entries(out: &mut Vec<Problem>) {
    for root in crate::programs::uninstall_roots() {
        for sub in reg::subkeys(&root) {
            let k = root.child(&sub);
            let Some(name) = reg::string(&k, "DisplayName") else { continue };
            let Some(cmd) = reg::string(&k, "UninstallString") else { continue };
            // MsiExec entries never get past this (msiexec is always there), on purpose: an MSI product is
            // registered under Installer\Products / UserData too, so deleting only this key hides it while its
            // components still trigger self-repair. Those show as "No folder" on the Uninstall page instead.
            if check_command(&cmd) != Check::Missing {
                continue;
            }
            // the folder must be gone too (an uninstaller can be missing while the program is there)
            let loc = reg::string(&k, "InstallLocation").unwrap_or_default();
            let loc = crate::cmdline::expand(loc.trim().trim_matches('"'));
            if !loc.is_empty() && check_path(Path::new(&loc)) != Check::Missing {
                continue;
            }
            out.push(Problem { label: format!("{name} ({})", k.short()), detail: cmd, action: Action::DeleteKey(k) });
        }
    }
}

fn shared_dlls(out: &mut Vec<Problem>) {
    for k in [Key::new(Hive::Lm, r"SOFTWARE\Microsoft\Windows\CurrentVersion\SharedDLLs"), Key::new(Hive::Lm, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\SharedDLLs")] {
        for v in reg::values(&k) {
            let p = crate::cmdline::expand(&v.name);
            if check_path(Path::new(&p)) == Check::Missing {
                out.push(Problem { label: format!("{} : {}", k.short(), v.name), detail: p, action: Action::DeleteValue(k.clone(), v.name) });
            }
        }
    }
}

fn file_types(out: &mut Vec<Problem>, cancel: &AtomicBool) {
    let roots = crate::shellnew::class_roots();
    let exists_any = |rel: &str| roots.iter().any(|r| reg::exists(&r.child(rel)));
    for root in &roots {
        for sub in reg::subkeys(root) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let k = root.child(&sub);
            if sub.starts_with('.') {
                // .ext → ProgID that no longer exists anywhere
                if let Some(prog) = reg::string(&k, "")
                    && !prog.contains(['\\', '/'])
                    && !exists_any(&prog)
                {
                    out.push(Problem { label: format!("{} : (default)", k.short()), detail: prog, action: Action::DeleteValue(k, String::new()) });
                }
            } else if let Some(cmd) = reg::string(&k.child(r"shell\open\command"), "") {
                // ProgID whose "open" runs a program that is gone
                if check_command(&cmd) == Check::Missing {
                    out.push(Problem { label: k.child(r"shell\open").short(), detail: cmd, action: Action::DeleteKey(k.child(r"shell\open")) });
                }
            }
        }
    }
    default_verbs(&roots, out);
}

/// What opens a folder or drive: the `shell` default value names the action a double-click runs (a file manager
/// set as the default puts its own there). Actions there that run a program that is gone are removed ("open" is
/// the check above), and a default naming one of them goes back to the one saved in the action's `prev` value
/// (ObCommander keeps it there), else is removed, so Explorer opens folders again.
/// A default naming no action at all is left alone: Windows itself has `none` there.
fn default_verbs(roots: &[Key], out: &mut Vec<Problem>) {
    for class in ["Directory", "Drive", "Folder"] {
        let dead = |k: &Key| reg::string(&k.child("command"), "").filter(|c| check_command(c) == Check::Missing);
        for root in roots {
            let sh = root.child(&format!(r"{class}\shell"));
            for verb in reg::subkeys(&sh) {
                let k = sh.child(&verb);
                if !verb.eq_ignore_ascii_case("open")
                    && let Some(cmd) = dead(&k)
                {
                    out.push(Problem { label: k.short(), detail: cmd, action: Action::DeleteKey(k) });
                }
            }
            let Some(def) = reg::string(&sh, "") else { continue };
            let verb = def.split(',').next().unwrap_or_default().trim();
            // every key of that action (HKCU overrides HKLM) runs a missing program
            let keys: Vec<Key> = roots.iter().map(|r| r.child(&format!(r"{class}\shell\{verb}"))).filter(reg::exists).collect();
            if verb.is_empty() || keys.is_empty() || !keys.iter().all(|k| dead(k).is_some()) {
                continue;
            }
            let action = match reg::string(&sh.child(verb), "prev").filter(|p| !p.is_empty()) {
                Some(p) => Action::SetValue(sh.clone(), reg::Value::sz("", &p)),
                None => Action::DeleteValue(sh.clone(), String::new()),
            };
            out.push(Problem { label: format!("{} : (default)", sh.short()), detail: dead(&keys[0]).unwrap_or_default(), action });
        }
    }
}

fn run_entries(out: &mut Vec<Problem>) {
    for it in crate::startup::list(false) {
        if let crate::startup::Source::Reg { key, name, .. } = &it.source
            && it.check == Check::Missing
        {
            out.push(Problem { label: format!("{} : {name}", key.short()), detail: it.command.clone(), action: Action::DeleteValue(key.clone(), name.clone()) });
        }
    }
}

fn shortcuts(out: &mut Vec<Problem>, cancel: &AtomicBool) {
    let env = |n: &str| std::env::var_os(n).map(PathBuf::from).unwrap_or_default();
    let dirs = [
        env("APPDATA").join(r"Microsoft\Windows\Start Menu\Programs"),
        env("ProgramData").join(r"Microsoft\Windows\Start Menu\Programs"),
        env("USERPROFILE").join("Desktop"),
        env("PUBLIC").join("Desktop"),
    ];
    for dir in dirs {
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let path = e.path();
                if path.is_dir() {
                    stack.push(path);
                } else if let Some((target, _)) = crate::cmdline::shortcut(&path)
                    && check_path(Path::new(&target)) == Check::Missing
                {
                    out.push(Problem { label: path.display().to_string(), detail: target, action: Action::Delete { path, size: 0 } });
                }
            }
        }
    }
}

fn windir() -> PathBuf {
    std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// A path from the registry: quotes off, %VARS% expanded; a bare file name is taken in `dir`
fn file_in(raw: &str, dir: &Path) -> PathBuf {
    let p = crate::cmdline::expand(raw.trim().trim_matches('"'));
    if p.contains(['\\', '/']) { PathBuf::from(p) } else { dir.join(p) }
}

/// Programs registered under App Paths whose file is gone (the whole entry goes)
fn app_paths(out: &mut Vec<Problem>) {
    let rel = r"Microsoft\Windows\CurrentVersion\App Paths";
    for k in [Key::new(Hive::Lm, format!(r"SOFTWARE\{rel}")), Key::new(Hive::Lm, format!(r"SOFTWARE\WOW6432Node\{rel}")), Key::new(Hive::Cu, format!(r"Software\{rel}"))] {
        for sub in reg::subkeys(&k) {
            let e = k.child(&sub);
            let Some(raw) = reg::string(&e, "") else { continue };
            let p = file_in(&raw, Path::new(""));
            if check_path(&p) == Check::Missing {
                out.push(Problem { label: e.short(), detail: p.display().to_string(), action: Action::DeleteKey(e) });
            }
        }
    }
}

/// "Open with" programs (Classes\Applications\x.exe) whose open command runs a program that is gone
fn applications(out: &mut Vec<Problem>) {
    for root in crate::shellnew::class_roots() {
        let apps = root.child("Applications");
        for sub in reg::subkeys(&apps) {
            let k = apps.child(&sub);
            if let Some(cmd) = reg::string(&k.child(r"shell\open\command"), "")
                && check_command(&cmd) == Check::Missing
            {
                out.push(Problem { label: k.short(), detail: cmd, action: Action::DeleteKey(k) });
            }
        }
    }
}

/// Registered fonts whose file is gone (bare names live in Windows\Fonts)
fn fonts(out: &mut Vec<Problem>) {
    let dir = windir().join("Fonts");
    let rel = r"Microsoft\Windows NT\CurrentVersion\Fonts";
    for k in [Key::new(Hive::Lm, format!(r"SOFTWARE\{rel}")), Key::new(Hive::Cu, format!(r"Software\{rel}"))] {
        for v in reg::values(&k) {
            let Some(raw) = v.text().filter(|s| !s.trim().is_empty()) else { continue };
            let p = file_in(&raw, &dir);
            if check_path(&p) == Check::Missing {
                out.push(Problem { label: format!("{} : {}", k.short(), v.name), detail: p.display().to_string(), action: Action::DeleteValue(k.clone(), v.name) });
            }
        }
    }
}

/// Explorer's cache of program names ("C:\x\app.exe.FriendlyAppName") for programs that are gone
fn mui_cache(out: &mut Vec<Problem>) {
    let k = Key::new(Hive::Cu, r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache");
    for v in reg::values(&k) {
        // "@dll,-id" resource strings and the LangID value are not about a program file
        let Some((path, _)) = v.name.rsplit_once('.').filter(|_| !v.name.starts_with('@')) else { continue };
        let lower = path.to_lowercase();
        if !(lower.ends_with(".exe") || lower.ends_with(".dll")) {
            continue;
        }
        if check_path(Path::new(path)) == Check::Missing {
            out.push(Problem { label: format!("{} : {}", k.short(), v.name), detail: path.to_string(), action: Action::DeleteValue(k.clone(), v.name.clone()) });
        }
    }
}

/// System sounds set to a .wav file that is gone: set to "(None)", what the Sound settings do
fn sounds(out: &mut Vec<Problem>, cancel: &AtomicBool) {
    let media = windir().join("Media");
    let apps = Key::new(Hive::Cu, r"AppEvents\Schemes\Apps");
    for app in reg::subkeys(&apps) {
        for ev in reg::subkeys(&apps.child(&app)) {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let ek = apps.child(&format!(r"{app}\{ev}"));
            for scheme in reg::subkeys(&ek) {
                let k = ek.child(&scheme);
                let Some(raw) = reg::string(&k, "") else { continue };
                let p = file_in(&raw, &media);
                if check_path(&p) == Check::Missing {
                    out.push(Problem { label: k.short(), detail: p.display().to_string(), action: Action::SetValue(k, reg::Value::sz("", "")) });
                }
            }
        }
    }
}

/// Registered help files (name = file, data = its folder) that are gone
fn help_files(out: &mut Vec<Problem>) {
    for sub in ["Help", "HTML Help"] {
        for k in [Key::new(Hive::Lm, format!(r"SOFTWARE\Microsoft\Windows\{sub}")), Key::new(Hive::Lm, format!(r"SOFTWARE\WOW6432Node\Microsoft\Windows\{sub}"))] {
            for v in reg::values(&k) {
                let Some(dir) = v.text().filter(|s| !s.trim().is_empty() && !v.name.is_empty()) else { continue };
                let p = file_in(&dir, Path::new("")).join(&v.name);
                if check_path(&p) == Check::Missing {
                    out.push(Problem { label: format!("{} : {}", k.short(), v.name), detail: p.display().to_string(), action: Action::DeleteValue(k.clone(), v.name) });
                }
            }
        }
    }
}

/// Scan one kind
pub fn scan(kind: Kind, cancel: &AtomicBool) -> Vec<Problem> {
    let mut out = Vec::new();
    match kind {
        Kind::Uninstall => uninstall_entries(&mut out),
        Kind::SharedDll => shared_dlls(&mut out),
        Kind::FileType => file_types(&mut out, cancel),
        Kind::Run => run_entries(&mut out),
        Kind::Shortcut => shortcuts(&mut out, cancel),
        Kind::AppPath => app_paths(&mut out),
        Kind::Application => applications(&mut out),
        Kind::Font => fonts(&mut out),
        Kind::MuiCache => mui_cache(&mut out),
        Kind::Sound => sounds(&mut out, cancel),
        Kind::Help => help_files(&mut out),
    }
    // the protection list has the last word
    out.retain(|p| match &p.action {
        Action::DeleteKey(k) => !crate::protect::key_protected(k),
        Action::DeleteValue(k, _) | Action::SetValue(k, _) => !crate::protect::value_protected(k),
        Action::Delete { path, .. } => !crate::protect::path_protected(path),
        _ => true,
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{DeleteMode, Status, run};

    /// A file manager set as the default for folders, then moved away: found, and folders go back to Explorer
    #[test]
    fn dead_default_verb() {
        let s = crate::reg::tests::Scratch::new("defverb");
        let (cu, lm) = (s.0.child("cu"), s.0.child("lm"));
        let sz = |k: &Key, n: &str, v: &str| reg::set_string(k, n, v).unwrap();
        let gone = r#""C:\nope\obcmd.exe" --fm "%1""#;
        // what ObCommander writes (Directory had a default before, Drive none)
        sz(&cu.child(r"Directory\shell"), "", "obcmd");
        sz(&cu.child(r"Directory\shell\obcmd"), "prev", "old");
        sz(&cu.child(r"Directory\shell\obcmd\command"), "", gone);
        sz(&cu.child(r"Directory\shell\obcmdopen\command"), "", gone);
        sz(&cu.child(r"Drive\shell"), "", "obcmd");
        sz(&cu.child(r"Drive\shell\obcmd\command"), "", gone);
        // Windows' own: a default naming no action, and actions that work
        sz(&lm.child(r"Directory\shell"), "", "none");
        sz(&lm.child(r"Directory\shell\cmd\command"), "", r"%SystemRoot%\System32\cmd.exe");
        sz(&lm.child(r"Folder\shell\open\command"), "", r"%SystemRoot%\Explorer.exe");
        let mut found = Vec::new();
        default_verbs(&[cu.clone(), lm.clone()], &mut found);
        assert_eq!(found.len(), 5, "{found:?}");
        let acts: Vec<Action> = found.into_iter().map(|p| p.action).collect();
        let rep = run(&acts, DeleteMode::Permanent, false, "test");
        assert_eq!(rep.count(Status::Done), acts.len(), "{:?}", rep.outcomes);
        if let Some(b) = rep.backup {
            let _ = std::fs::remove_file(b);
        }
        assert_eq!(reg::string(&cu.child(r"Directory\shell"), "").as_deref(), Some("old"));
        assert_eq!(reg::string(&cu.child(r"Drive\shell"), ""), None);
        assert!(reg::subkeys(&cu.child(r"Directory\shell")).is_empty() && reg::subkeys(&cu.child(r"Drive\shell")).is_empty());
        assert_eq!(reg::string(&lm.child(r"Directory\shell"), "").as_deref(), Some("none"));
        let mut again = Vec::new();
        default_verbs(&[cu, lm], &mut again);
        assert!(again.is_empty(), "{again:?}");
    }

    /// The real scans run and only ever propose things that are really missing
    #[test]
    fn scans_are_sound() {
        let c = AtomicBool::new(false);
        for &k in KINDS {
            for p in scan(k, &c) {
                if let Action::Delete { path, .. } = &p.action {
                    assert!(path.exists(), "{path:?} is the shortcut itself and must exist");
                }
                // the detail is the missing file (a command line for these): it must really be missing
                if matches!(k, Kind::Run | Kind::Application) {
                    assert_eq!(check_command(&p.detail), Check::Missing, "{p:?}");
                } else if !matches!(k, Kind::Uninstall | Kind::FileType | Kind::Shortcut) {
                    assert_eq!(check_path(Path::new(&p.detail)), Check::Missing, "{p:?}");
                }
            }
        }
    }
}
