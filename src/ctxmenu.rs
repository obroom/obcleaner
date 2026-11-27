//! Explorer's right-click menu: static commands (`<class>\shell\<verb>`) and shell extensions
//! (`<class>\shellex\ContextMenuHandlers\<name>`) for files, folders, drives and the folder background, in
//! HKCU and HKLM `Software\Classes`.
//!
//! Switching off loses nothing:
//! - a command gets an empty `LegacyDisable` value, which makes Explorer leave it out (what CCleaner and
//!   NirSoft ShellMenuView write);
//! - a shell extension's CLSID gets a `-` in front (`-{…}`), so Explorer can't load it. A handler key named
//!   after its CLSID (its default value is no CLSID) can't be switched that way: delete only.
//!
//! Commands Explorer never shows (`ProgrammaticAccessOnly`, `HideBasedOnVelocityId`) are left out.

use crate::cmdline::Check;
use crate::exec::Action;
use crate::reg::{self, Key, Value};
use crate::startup::{Item, Source};

/// (key under Classes, id of where the entry shows: `startup.where_<id>` says it in words)
const CLASSES: &[(&str, &str)] = &[("*", "file"), ("AllFilesystemObjects", "any"), ("Directory", "dir"), (r"Directory\Background", "background"), ("Drive", "drive"), ("Folder", "folder")];

const OFF: &str = "LegacyDisable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `shell\<verb>`
    Verb,
    /// `shellex\ContextMenuHandlers\<name>` = {CLSID}
    Handler,
    /// A handler key named after its CLSID: can only be deleted
    Fixed,
}

fn is_guid(s: &str) -> bool {
    s.len() == 38 && s.starts_with('{') && s.ends_with('}')
}

/// The DLL behind a CLSID
fn dll(roots: &[Key], clsid: &str) -> String {
    roots.iter().find_map(|r| reg::string(&r.child(&format!(r"CLSID\{clsid}\InprocServer32")), "")).map(|s| crate::cmdline::expand(&s)).unwrap_or_default()
}

fn item(name: String, command: String, enabled: bool, key: Key, class: &'static str, kind: Kind) -> Item {
    let check = if command.is_empty() { Check::Unknown } else { crate::cmdline::check_command(&command) };
    Item { name, command, publisher: String::new(), enabled, check, trigger: 0, source: Source::Menu { key, class, kind } }
}

/// The entries under these class roots (HKCU first)
pub fn list_in(roots: &[Key]) -> Vec<Item> {
    let mut out = Vec::new();
    for &(class, label) in CLASSES {
        for r in roots {
            let base = r.child(class);
            let hk = base.child(r"shellex\ContextMenuHandlers");
            for sub in reg::subkeys(&hk) {
                let k = hk.child(&sub);
                let d = reg::string(&k, "").unwrap_or_default();
                let plain = d.trim_start_matches('-');
                let (clsid, kind) = if is_guid(plain) {
                    (plain.to_string(), Kind::Handler)
                } else if is_guid(&sub) {
                    (sub.clone(), Kind::Fixed)
                } else {
                    continue; // nothing Explorer could load
                };
                let name = if is_guid(&sub) { roots.iter().find_map(|r| reg::string(&r.child(&format!(r"CLSID\{clsid}")), "")).unwrap_or_else(|| sub.clone()) } else { sub.clone() };
                out.push(item(name, dll(roots, &clsid), !d.starts_with('-'), k, label, kind));
            }
            let vk = base.child("shell");
            for verb in reg::subkeys(&vk) {
                let k = vk.child(&verb);
                let vals = reg::values(&k);
                let get = |n: &str| vals.iter().find(|v| v.name.eq_ignore_ascii_case(n));
                if get("ProgrammaticAccessOnly").is_some() || get("HideBasedOnVelocityId").is_some() {
                    continue;
                }
                let text = |n: &str| get(n).and_then(|v| v.text()).filter(|s| !s.is_empty());
                let name = text("MUIVerb").or_else(|| text("")).map(|s| crate::shellnew::menu_text(&crate::shellnew::indirect(&s))).filter(|s| !s.is_empty() && !s.starts_with('@')).unwrap_or_else(|| verb.clone());
                // the command line, else the DLL of the COM object that runs it
                let ck = k.child("command");
                let command = reg::string(&ck, "").or_else(|| reg::string(&ck, "DelegateExecute").or_else(|| text("ExplorerCommandHandler")).map(|c| dll(roots, &c))).unwrap_or_default();
                out.push(item(name, command, get(OFF).is_none(), k, label, Kind::Verb));
            }
        }
    }
    out
}

/// Every entry, with publishers
pub fn list() -> Vec<Item> {
    let mut v = list_in(&crate::shellnew::class_roots());
    for it in &mut v {
        if let Some(p) = it.program().or_else(|| crate::cmdline::program(&it.command)).filter(|p| p.is_file()) {
            it.publisher = crate::startup::publisher(&p);
        }
    }
    v
}

/// Switch an entry on / off (see the module doc)
pub fn toggle_actions(key: &Key, kind: Kind, enable: bool) -> Vec<Action> {
    match kind {
        Kind::Verb if enable => vec![Action::DeleteValue(key.clone(), OFF.into())],
        Kind::Verb => vec![Action::SetValue(key.clone(), Value::sz(OFF, ""))],
        Kind::Handler => {
            let d = reg::string(key, "").unwrap_or_default();
            let plain = d.trim_start_matches('-');
            vec![Action::SetValue(key.clone(), Value::sz("", &if enable { plain.to_string() } else { format!("-{plain}") }))]
        }
        Kind::Fixed => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{DeleteMode, Status, run};

    #[test]
    fn list_toggle_delete() {
        let s = crate::reg::tests::Scratch::new("ctxmenu");
        let (cu, lm) = (s.0.child("cu"), s.0.child("lm"));
        let roots = vec![cu.clone(), lm.clone()];
        let sz = |k: &Key, n: &str, v: &str| reg::set_string(k, n, v).unwrap();
        let guid = "{0B5C1EA0-0000-4000-8000-0000000000C1}";
        sz(&cu.child(r"*\shell\Obc1"), "", "Obc &One");
        sz(&cu.child(r"*\shell\Obc1\command"), "", r#""C:\nope\obc.exe" "%1""#);
        sz(&cu.child(r"*\shell\Obc2"), "ProgrammaticAccessOnly", "");
        sz(&lm.child(r"Directory\shellex\ContextMenuHandlers\ObcExt"), "", guid);
        sz(&lm.child(&format!(r"CLSID\{guid}")), "", "Obc Ext");
        sz(&lm.child(&format!(r"CLSID\{guid}\InprocServer32")), "", r"C:\nope\ext.dll");
        sz(&lm.child(&format!(r"Folder\shellex\ContextMenuHandlers\{guid}")), "", "a description");
        let get = |name: &str, class: &str| {
            list_in(&roots).into_iter().find(|i| i.name == name && matches!(&i.source, Source::Menu { class: c, .. } if *c == class))
        };
        let kind_key = |i: &Item| match &i.source {
            Source::Menu { key, kind, .. } => (key.clone(), *kind),
            _ => unreachable!(),
        };
        let one = get("Obc One", "file").expect("verb");
        assert!(one.enabled && one.command.contains("obc.exe"));
        assert!(list_in(&roots).iter().all(|i| !i.name.starts_with("Obc2")), "never shown → not listed");
        let ext = get("ObcExt", "dir").expect("handler");
        assert_eq!((ext.command.as_str(), kind_key(&ext).1, ext.enabled), (r"C:\nope\ext.dll", Kind::Handler, true));
        let fixed = get("Obc Ext", "folder").expect("CLSID-named handler");
        assert_eq!(kind_key(&fixed).1, Kind::Fixed);
        assert!(toggle_actions(&kind_key(&fixed).0, Kind::Fixed, false).is_empty());
        let go = |acts: Vec<Action>| {
            let rep = run(&acts, DeleteMode::Permanent, false, "test");
            assert_eq!(rep.count(Status::Done), acts.len(), "{:?}", rep.outcomes);
            if let Some(b) = rep.backup {
                let _ = std::fs::remove_file(b);
            }
        };
        // off and on again: nothing lost
        let (k1, _) = kind_key(&one);
        go(toggle_actions(&k1, Kind::Verb, false));
        assert!(!get("Obc One", "file").unwrap().enabled && reg::value(&k1, OFF).is_some());
        go(toggle_actions(&k1, Kind::Verb, true));
        assert!(get("Obc One", "file").unwrap().enabled && reg::value(&k1, OFF).is_none());
        let (k2, _) = kind_key(&ext);
        go(toggle_actions(&k2, Kind::Handler, false));
        assert_eq!(reg::string(&k2, "").as_deref(), Some(format!("-{guid}").as_str()));
        assert!(!get("ObcExt", "dir").unwrap().enabled);
        go(toggle_actions(&k2, Kind::Handler, true));
        assert_eq!(reg::string(&k2, "").as_deref(), Some(guid));
        go(crate::startup::delete_actions(&ext));
        assert!(get("ObcExt", "dir").is_none());
    }
}
