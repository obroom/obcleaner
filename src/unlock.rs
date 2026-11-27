//! File unlocking on top of obunlock (shared with ObCommander and HotKit): what to do after unlocking,
//! and the Explorer context-menu entry.
//!
//! The entry is a plain `HKCU\Software\Classes\*\shell` verb (no admin needed; on Windows 11 it shows
//! under "Show more options"). Explorer starts one process per selected item; main.rs gathers them
//! into a single window (see `collect`).

use std::path::PathBuf;

use crate::exec::Action;
use crate::reg::{self, Hive, Key};

pub const VERB: &str = "ObCleanerUnlock";
pub const ARG: &str = "--unlock";

/// What happens to the targets once they are unlocked
#[derive(Clone, Debug, PartialEq)]
pub enum After {
    Nothing,
    Delete,
    Rename(String),
    Move(PathBuf),
    Copy(PathBuf),
}

/// Actions for the chosen follow-up on `targets`
pub fn after_actions(targets: &[PathBuf], after: &After) -> Vec<Action> {
    targets
        .iter()
        .filter_map(|t| match after {
            After::Nothing => None,
            After::Delete => Some(Action::Delete { path: t.clone(), size: 0 }),
            After::Rename(name) => Some(Action::Move { from: t.clone(), to: t.with_file_name(name), copy: false }),
            After::Move(dir) => Some(Action::Move { from: t.clone(), to: dir.join(t.file_name()?), copy: false }),
            After::Copy(dir) => Some(Action::Move { from: t.clone(), to: dir.join(t.file_name()?), copy: true }),
        })
        .collect()
}

/// Close handles where possible, else end the process (the critical ones are refused by obunlock)
pub fn release_actions(lockers: &[obunlock::Locker], kill: bool) -> Vec<Action> {
    let mut out = Vec::new();
    let mut killed: Vec<u32> = Vec::new();
    for l in lockers {
        if !kill && l.handle != 0 {
            out.push(Action::CloseHandle(l.clone()));
        } else if !killed.contains(&l.pid) {
            killed.push(l.pid);
            out.push(Action::Kill { pid: l.pid, start: l.start, name: l.name.clone() });
        }
    }
    out
}

/// A process that must not be ended lightly: Windows' critical processes (ending them blue-screens) and Explorer
pub fn risky(l: &obunlock::Locker) -> bool {
    obunlock::is_critical_process(l.pid) || obunlock::KILL_PROTECTED.contains(&l.name.to_lowercase().as_str())
}

fn keys() -> [Key; 2] {
    [Key::new(Hive::Cu, format!(r"Software\Classes\*\shell\{VERB}")), Key::new(Hive::Cu, format!(r"Software\Classes\Directory\shell\{VERB}"))]
}

pub fn menu_registered() -> bool {
    keys().iter().all(reg::exists)
}

/// Add or remove the "Unlock with ObCleaner" entry
pub fn set_menu(on: bool) -> Result<(), String> {
    for k in keys() {
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?.display().to_string();
            reg::set_string(&k, "MUIVerb", crate::i18n::t("unlock.menu_verb"))?;
            reg::set_string(&k, "Icon", &format!("\"{exe}\",0"))?;
            reg::set_string(&k.child("command"), "", &format!("\"{exe}\" {ARG} \"%1\""))?;
        } else if reg::exists(&k) {
            reg::delete_tree(&k)?;
        }
    }
    Ok(())
}

/// Paths from a command line: everything after `--unlock`
pub fn paths_from_args(args: &[String]) -> Vec<PathBuf> {
    let Some(i) = args.iter().position(|a| a == ARG) else { return Vec::new() };
    args[i + 1..].iter().map(|a| PathBuf::from(a.trim_matches('"'))).filter(|p| !p.as_os_str().is_empty()).collect()
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn follow_up_actions() {
        let t = vec![PathBuf::from(r"C:\x\a.txt")];
        assert!(after_actions(&t, &After::Nothing).is_empty());
        match &after_actions(&t, &After::Rename("b.txt".into()))[0] {
            Action::Move { to, copy: false, .. } => assert_eq!(to, Path::new(r"C:\x\b.txt")),
            a => panic!("{a:?}"),
        }
        match &after_actions(&t, &After::Copy(PathBuf::from(r"D:\y")))[0] {
            Action::Move { to, copy: true, .. } => assert_eq!(to, Path::new(r"D:\y\a.txt")),
            a => panic!("{a:?}"),
        }
        assert_eq!(paths_from_args(&["obcleaner.exe".into(), ARG.into(), r"C:\a b\c".into()]), vec![PathBuf::from(r"C:\a b\c")]);
    }

    /// Lock a file from a child process, find it, close only the handle, then the file can be deleted
    #[test]
    fn unlock_then_delete() {
        let d = std::env::temp_dir().join(format!("obc-unl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("locked.txt");
        std::fs::write(&f, b"x").unwrap();
        // powershell keeps the file open exclusively for 20 s
        let mut child = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("$s=[IO.File]::Open('{}','Open','Read','None'); Start-Sleep 20", f.display())])
            .spawn()
            .unwrap();
        let mut lockers = Vec::new();
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            lockers = obunlock::find_lockers(std::slice::from_ref(&f)).into_iter().filter(|l| l.pid == child.id()).collect();
            if !lockers.is_empty() {
                break;
            }
        }
        assert!(!lockers.is_empty(), "lock not found");
        let mut acts = release_actions(&lockers, false);
        acts.extend(after_actions(std::slice::from_ref(&f), &After::Delete));
        let rep = crate::exec::run(&acts, crate::exec::DeleteMode::Permanent, false, "test");
        let _ = child.kill();
        let _ = child.wait();
        assert!(!f.exists(), "{:?}", rep.outcomes);
        let _ = std::fs::remove_dir_all(&d);
    }
}
