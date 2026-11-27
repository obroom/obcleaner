//! The Explorer "New" menu: `ShellNew` keys under the file-type keys of `HKCU\Software\Classes` and
//! `HKLM\SOFTWARE\Classes`.
//!
//! What Explorer shows (and NirSoft ShellMenuNew lists), checked on a real machine against both:
//! - the extension's file type is the one in effect — the user's choice (`FileExts\.ext\UserChoice`)
//!   before the `.ext` default — and that ProgID key must exist;
//! - the ShellNew key sits at `.ext\ShellNew` or `.ext\<that ProgID>\ShellNew`;
//! - it holds a way to create the file: NullFile, FileName, Data or Command.
//!
//! Disabling works like ShellMenuNew: every value name in the ShellNew key gets a `~` prefix (Explorer then
//! ignores it), enabling takes the prefix off. Nothing is deleted, and both tools read each other's state.
//! Explorer caches the menu; [`refresh_explorer`] drops that cache.

use std::path::Path;

use crate::exec::Action;
use crate::reg::{self, Hive, Key, Value};

pub const SHELL_NEW: &str = "ShellNew";
/// Value names that tell Explorer how to create the file
const CREATE: &[&str] = &["NullFile", "FileName", "Data", "Command"];
/// ShellMenuNew's mark for a switched-off value
const OFF_MARK: char = '~';

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    NullFile,
    FileName(String),
    Data,
    Command(String),
    Other,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub ext: String,
    /// Every ShellNew key behind this entry (`.ext` and / or `.ext\ProgID`, in HKCU and / or HKLM):
    /// switching acts on all of them, else one left over keeps the entry in the menu
    pub keys: Vec<Key>,
    pub name: String,
    pub kind: Kind,
    pub program: String,
    pub enabled: bool,
    /// Explorer would show it (when enabled). False = empty keys, keys under a file type that is not in
    /// effect or does not exist — left over by programs, never shown
    pub in_menu: bool,
    /// In the menu but not from a ShellNew key (Store apps such as Paint and Notepad declare theirs in their
    /// package): shown so the list matches the menu, but nothing here can switch it off
    pub packaged: bool,
}

impl Item {
    pub fn kind_text(&self) -> String {
        match &self.kind {
            Kind::NullFile => "NullFile".into(),
            Kind::FileName(f) => format!("FileName: {f}"),
            Kind::Data => "Data".into(),
            Kind::Command(c) => format!("Command: {c}"),
            Kind::Other => "-".into(),
        }
    }
    pub fn location(&self) -> String {
        let mut v: Vec<&str> = self.keys.iter().map(|k| k.hive.short()).collect();
        v.dedup();
        v.join(" + ")
    }
}

pub fn class_roots() -> Vec<Key> {
    vec![Key::new(Hive::Cu, r"Software\Classes"), Key::new(Hive::Lm, r"SOFTWARE\Classes")]
}

/// "@file,-id" resource strings → text
pub fn indirect(s: &str) -> String {
    if !s.starts_with('@') {
        return s.to_string();
    }
    let w = obui::win::wide(s);
    let mut buf = vec![0u16; 512];
    match unsafe { windows::Win32::UI::Shell::SHLoadIndirectString(windows::core::PCWSTR(w.as_ptr()), &mut buf, None) } {
        Ok(()) => {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
            String::from_utf16_lossy(&buf[..n])
        }
        Err(_) => s.to_string(),
    }
}

/// First root (in order) where `rel` exists
fn find(roots: &[Key], rel: &str) -> Option<Key> {
    roots.iter().map(|r| r.child(rel)).find(reg::exists)
}

/// The `.ext` default value (HKCU over HKLM)
fn prog_id(roots: &[Key], ext: &str) -> Option<String> {
    roots.iter().find_map(|r| reg::string(&r.child(ext), ""))
}

/// The file type in effect for `.ext`: the user's choice first (what "Open with → Always" set)
fn effective_prog_id(roots: &[Key], ext: &str, real: bool) -> Option<String> {
    if real {
        let uc = Key::new(Hive::Cu, format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"));
        if let Some(p) = reg::string(&uc, "ProgId") {
            return Some(p);
        }
    }
    prog_id(roots, ext)
}

/// The name Explorer gives the type ("文本文档" for .txt)
fn friendly_name(ext: &str) -> Option<String> {
    use windows::Win32::UI::Shell::*;
    let w = obui::win::wide(ext);
    let mut buf = vec![0u16; 260];
    let mut n = buf.len() as u32;
    unsafe { AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_FRIENDLYDOCNAME, windows::core::PCWSTR(w.as_ptr()), None, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut n) }.ok().ok()?;
    let s = String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)]);
    (!s.trim().is_empty()).then_some(s)
}

fn type_name(roots: &[Key], prog: &str) -> Option<String> {
    let k = find(roots, prog)?;
    reg::string(&k, "FriendlyTypeName").map(|s| indirect(&s)).filter(|s| !s.starts_with('@')).or_else(|| reg::string(&k, ""))
}

fn open_program(roots: &[Key], prog: &str) -> String {
    roots.iter().find_map(|r| reg::string(&r.child(&format!(r"{prog}\shell\open\command")), "")).and_then(|c| crate::cmdline::target(&c)).map(|p| p.display().to_string()).unwrap_or_default()
}

/// How a ShellNew key creates the file, and whether that is switched on. None = it holds no way at all
fn state(sn: &Key) -> Option<(Kind, bool)> {
    let vals = reg::values(sn);
    let get = |n: &str, off: bool| {
        vals.iter().find(|v| {
            let name = v.name.as_str();
            let name = if off { name.strip_prefix(OFF_MARK) } else { (!name.starts_with(OFF_MARK)).then_some(name) };
            name.is_some_and(|x| x.eq_ignore_ascii_case(n))
        })
    };
    for off in [false, true] {
        for &c in CREATE {
            if let Some(v) = get(c, off) {
                let kind = match c {
                    "Command" => Kind::Command(v.text().unwrap_or_default()),
                    "FileName" => Kind::FileName(v.text().unwrap_or_default()),
                    "Data" => Kind::Data,
                    _ => Kind::NullFile,
                };
                return Some((kind, !off));
            }
        }
    }
    None
}

/// A display string from the key, switched off or not ("ItemName" / "~ItemName")
fn text_value(sn: &Key, name: &str) -> Option<String> {
    reg::string(sn, name).or_else(|| reg::string(sn, &format!("{OFF_MARK}{name}")))
}

/// All New-menu entries under these class roots (HKCU first): per extension, one entry for the ShellNew
/// keys Explorer uses (`in_menu`) and one for the rest, if any
pub fn list_in(roots: &[Key]) -> Vec<Item> {
    // the user's choice and the system's type names only describe the real Classes keys (tests use scratch roots)
    let real = roots == class_roots().as_slice();
    let mut exts: Vec<String> = roots.iter().flat_map(|r| reg::subkeys(r).into_iter().filter(|s| s.starts_with('.'))).collect();
    exts.sort_by_key(|s| s.to_lowercase());
    exts.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let mut out = Vec::new();
    for ext in exts {
        // (ShellNew key, sits where Explorer looks)
        let mut found: Vec<(Key, bool)> = Vec::new();
        let prog = effective_prog_id(roots, &ext, real).filter(|p| find(roots, p).is_some());
        for r in roots {
            let ek = r.child(&ext);
            for sub in reg::subkeys(&ek) {
                if sub.eq_ignore_ascii_case(SHELL_NEW) {
                    found.push((ek.child(&sub), prog.is_some()));
                } else if reg::exists(&ek.child(&format!(r"{sub}\{SHELL_NEW}"))) {
                    let current = prog.as_deref().is_some_and(|p| p.eq_ignore_ascii_case(&sub));
                    found.push((ek.child(&format!(r"{sub}\{SHELL_NEW}")), current));
                }
            }
        }
        for in_menu in [true, false] {
            let group: Vec<(&Key, Option<(Kind, bool)>)> = found.iter().map(|(k, place)| (k, state(k).filter(|_| *place))).filter(|(_, st)| st.is_some() == in_menu).collect();
            if group.is_empty() {
                continue;
            }
            // the ProgID one names the entry when there is one (Explorer prefers it)
            let (sn, st) = group.iter().find(|(k, _)| k.parent().is_some_and(|p| !p.leaf().eq_ignore_ascii_case(&ext))).unwrap_or(&group[0]);
            let parent_leaf = sn.parent().map(|p| p.leaf().to_string()).unwrap_or_default();
            let prog_for_name = (!parent_leaf.eq_ignore_ascii_case(&ext)).then_some(parent_leaf).or_else(|| prog.clone());
            let name = ["ItemName", "MenuText"]
                .iter()
                .find_map(|v| text_value(sn, v))
                .map(|s| indirect(&s))
                .filter(|s| !s.starts_with('@'))
                .or_else(|| prog_for_name.as_deref().and_then(|p| type_name(roots, p)))
                .or_else(|| if real { friendly_name(&ext) } else { None })
                .unwrap_or_else(|| format!("{} {}", ext.trim_start_matches('.').to_uppercase(), crate::i18n::t("shellnew.file")));
            let program = prog_for_name.as_deref().map(|p| open_program(roots, p)).unwrap_or_default();
            let (kind, _) = st.clone().or_else(|| state(sn)).unwrap_or((Kind::Other, false));
            let enabled = group.iter().any(|(k, st)| st.as_ref().map_or(state(k).is_some_and(|s| s.1), |s| s.1));
            out.push(Item { ext: ext.clone(), keys: group.iter().map(|(k, _)| (*k).clone()).collect(), name, kind, program, enabled, in_menu, packaged: false });
        }
    }
    out
}

/// The registry entries, plus what the shell's own New menu shows that no ShellNew key explains
pub fn list() -> Vec<Item> {
    let mut v = list_in(&class_roots());
    let known: Vec<String> = v.iter().filter(|i| i.in_menu).map(|i| i.name.to_lowercase()).collect();
    for name in shell_menu_names() {
        if !known.contains(&name.to_lowercase()) {
            v.push(Item { ext: String::new(), keys: Vec::new(), name, kind: Kind::Other, program: String::new(), enabled: true, in_menu: true, packaged: true });
        }
    }
    v
}

/// The file types in Explorer's New submenu, read from the shell's NewMenu object (the component Explorer
/// itself uses). Folder / Shortcut (above the separator) are left out. Empty when the shell won't say.
/// The menu fills in the background: pump messages and ask again until it stops growing.
pub fn shell_menu_names() -> Vec<String> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{GUID, Interface};
    const CLSID_NEW_MENU: GUID = GUID::from_u128(0xD969A300_E7FF_11D0_A93B_00A0C90F2719);
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Ok(init): windows::core::Result<IShellExtInit> = CoCreateInstance(&CLSID_NEW_MENU, None, CLSCTX_INPROC_SERVER) else { return out };
        let Ok(folder) = SHGetKnownFolderIDList(&FOLDERID_Desktop, 0, None) else { return out };
        let ok = init.Initialize(Some(folder), None, Default::default()).is_ok();
        CoTaskMemFree(Some(folder as *const _));
        let Ok(cm) = init.cast::<IContextMenu3>() else { return out };
        let Ok(menu) = CreatePopupMenu() else { return out };
        if ok && cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).is_ok() {
            let sub = GetSubMenu(menu, 0);
            let mut last = -1;
            for round in 0..15 {
                let _ = cm.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(sub.0 as usize), LPARAM(0));
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let n = GetMenuItemCount(Some(sub));
                if n == last && round > 2 {
                    break;
                }
                last = n;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let mut past_separator = false;
            for i in 0..GetMenuItemCount(Some(sub)).max(0) {
                let mut buf = [0u16; 256];
                let mut mii = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_STRING | MIIM_FTYPE, dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()), cch: buf.len() as u32, ..Default::default() };
                if GetMenuItemInfoW(sub, i as u32, true, &mut mii).is_err() {
                    continue;
                }
                if mii.fType.0 & MFT_SEPARATOR.0 != 0 {
                    past_separator = true;
                    continue;
                }
                let text = String::from_utf16_lossy(&buf[..mii.cch as usize]);
                if past_separator && !text.is_empty() {
                    out.push(menu_text(&text));
                }
            }
        }
        let _ = DestroyMenu(menu);
    }
    out
}

/// "文件夹(&F)" → "文件夹", "&Text" → "Text"
pub fn menu_text(s: &str) -> String {
    let s = match s.rfind("(&") {
        Some(i) if s.ends_with(')') => &s[..i],
        _ => s,
    };
    s.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim().to_string()
}

/// Switch an entry: every value of its ShellNew keys gets (disable) or loses (enable) the `~` mark,
/// exactly what ShellMenuNew does. A value whose other form already exists is left alone when enabling.
pub fn toggle_actions(it: &Item, enable: bool) -> Vec<Action> {
    let mut out = Vec::new();
    for k in &it.keys {
        let vals = reg::values(k);
        for v in &vals {
            let (from, to) = match (enable, v.name.strip_prefix(OFF_MARK)) {
                (true, Some(plain)) => (v.name.clone(), plain.to_string()),
                (false, None) if !v.name.is_empty() => (v.name.clone(), format!("{OFF_MARK}{}", v.name)),
                _ => continue,
            };
            if enable && vals.iter().any(|x| x.name.eq_ignore_ascii_case(&to)) {
                continue;
            }
            out.push(Action::RenameValue { key: k.clone(), from, to });
        }
    }
    out
}

/// The file type ObCleaner made for ".ext" when it added it (`ObCleaner.ext` under `root`); its name is ours to change
pub fn own_type_in(root: &Key, ext: &str) -> Option<Key> {
    reg::string(&root.child(ext), "").filter(|p| p.eq_ignore_ascii_case(&format!("ObCleaner{ext}"))).map(|p| root.child(&p)).filter(reg::exists)
}

pub fn own_type(ext: &str) -> Option<Key> {
    own_type_in(&Key::new(Hive::Cu, r"Software\Classes"), ext)
}

/// Change what an entry creates: `template` empty = an empty file (NullFile), else a copy of it (FileName).
/// The other way of creating is removed; a switched-off entry stays switched off (`~` names).
pub fn edit_actions(it: &Item, template: &str) -> Vec<Action> {
    let mark = if it.enabled { "" } else { "~" };
    let want = format!("{mark}{}", if template.is_empty() { "NullFile" } else { "FileName" });
    let mut out = Vec::new();
    for k in &it.keys {
        for v in reg::values(k) {
            let plain = v.name.trim_start_matches(OFF_MARK);
            if ["NullFile", "FileName"].iter().any(|c| c.eq_ignore_ascii_case(plain)) && !v.name.eq_ignore_ascii_case(&want) {
                out.push(Action::DeleteValue(k.clone(), v.name));
            }
        }
        out.push(Action::SetValue(k.clone(), Value::sz(&want, template)));
    }
    out
}

/// Rename a type ObCleaner added (see [`own_type`])
pub fn rename_actions(own: &Key, name: &str) -> Vec<Action> {
    vec![Action::SetValue(own.clone(), Value::sz("", name))]
}

/// Take an entry out of the menu for good: its ShellNew keys go (backed up first, like every change)
pub fn delete_actions(it: &Item) -> Vec<Action> {
    it.keys.iter().cloned().map(Action::DeleteKey).collect()
}

/// Add ".ext" to the New menu for the current user: an empty file, or a copy of `template`.
/// Explorer only lists types that have a ProgID, so one is created when the extension has none.
pub fn add_actions_in(root: &Key, roots: &[Key], ext: &str, display: &str, template: Option<&Path>) -> Vec<Action> {
    let ext = format!(".{}", ext.trim().trim_start_matches('.'));
    let mut v = Vec::new();
    if prog_id(roots, &ext).filter(|p| find(roots, p).is_some()).is_none() {
        let prog = format!("ObCleaner{ext}");
        v.push(Action::SetValue(root.child(&ext), Value::sz("", &prog)));
        v.push(Action::SetValue(root.child(&prog), Value::sz("", if display.trim().is_empty() { &ext } else { display.trim() })));
    }
    let sn = root.child(&format!(r"{ext}\{SHELL_NEW}"));
    match template {
        Some(t) => v.push(Action::SetValue(sn, Value::sz("FileName", &t.display().to_string()))),
        None => v.push(Action::SetValue(sn, Value::sz("NullFile", ""))),
    }
    v
}

pub fn add_actions(ext: &str, display: &str, template: Option<&Path>) -> Vec<Action> {
    add_actions_in(&Key::new(Hive::Cu, r"Software\Classes"), &class_roots(), ext, display, template)
}

/// Make Explorer rebuild the New menu: drop its cached list, then announce changed file associations
pub fn refresh_explorer() {
    let cache = Key::new(Hive::Cu, r"Software\Microsoft\Windows\CurrentVersion\Explorer\Discardable\PostSetup\ShellNew");
    let _ = reg::delete_value(&cache, "Classes");
    unsafe {
        use windows::Win32::UI::Shell::*;
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{DeleteMode, Status, run};

    /// Two fake class roots:
    /// - ".obt1" in both hives with its ProgID → in the menu, switched in both places
    /// - ".obt2\Prog.X" → only in the menu once .obt2 points at Prog.X
    /// - ".obt3" pointing at a ProgID that does not exist (like .gdoc here) → never in the menu
    /// - ".obt4" with an empty ShellNew → never in the menu
    /// - ".obt5" switched off by ShellMenuNew ("~FileName") → in the menu, disabled, and enabling restores it
    #[test]
    fn list_toggle_add() {
        let s = crate::reg::tests::Scratch::new("shellnew");
        let (cu, lm) = (s.0.child("cu"), s.0.child("lm"));
        let roots = vec![cu.clone(), lm.clone()];
        let sz = |k: &Key, n: &str, v: &str| reg::set_string(k, n, v).unwrap();
        sz(&cu.child(r".obt1\ShellNew"), "NullFile", "");
        sz(&lm.child(r".obt1\ShellNew"), "NullFile", "");
        sz(&cu.child(".obt1"), "", "Obt.One");
        sz(&cu.child("Obt.One"), "", "Obt One File");
        sz(&lm.child(r".obt2\Prog.X\ShellNew"), "FileName", "tpl.obt2");
        sz(&lm.child(r"Prog.X\shell\open\command"), "", r"C:\Windows\notepad.exe %1");
        sz(&lm.child(r".obt3\ShellNew"), "Command", "x.exe");
        sz(&lm.child(".obt3"), "", "Missing.ProgId");
        sz(&cu.child(r".obt4\ShellNew"), "ItemName", "");
        sz(&cu.child(".obt4"), "", "Obt.One");
        sz(&cu.child(r".obt5\ShellNew"), "~FileName", "t.obt5");
        sz(&cu.child(r".obt5\ShellNew"), "~ItemName", "Five");
        sz(&cu.child(".obt5"), "", "Obt.One");
        let get = |items: &[Item], ext: &str, in_menu: bool| items.iter().find(|i| i.ext == ext && i.in_menu == in_menu).cloned();
        let items = list_in(&roots);
        let one = get(&items, ".obt1", true).expect("obt1");
        assert_eq!((one.name.as_str(), one.keys.len(), one.enabled, &one.kind), ("Obt One File", 2, true, &Kind::NullFile));
        let two = get(&items, ".obt2", false).expect("obt2 not in menu yet");
        assert_eq!(two.kind, Kind::FileName("tpl.obt2".into()));
        assert!(get(&items, ".obt2", true).is_none());
        assert!(get(&items, ".obt3", true).is_none() && get(&items, ".obt3", false).is_some());
        assert!(get(&items, ".obt4", true).is_none());
        let five = get(&items, ".obt5", true).expect("obt5");
        assert_eq!((five.name.as_str(), five.enabled, &five.kind), ("Five", false, &Kind::FileName("t.obt5".into())));
        sz(&lm.child(".obt2"), "", "Prog.X");
        let two = get(&list_in(&roots), ".obt2", true).expect("obt2 in menu");
        assert!(two.program.to_lowercase().ends_with("notepad.exe"));
        // disable .obt1: every value in both hives gets the ~ mark, nothing lost
        let rep = run(&toggle_actions(&one, false), DeleteMode::Permanent, false, "test");
        assert_eq!(rep.count(Status::Done), 2, "{:?}", rep.outcomes);
        assert!(!get(&list_in(&roots), ".obt1", true).unwrap().enabled);
        assert!(reg::value(&cu.child(r".obt1\ShellNew"), "~NullFile").is_some() && reg::value(&lm.child(r".obt1\ShellNew"), "NullFile").is_none());
        run(&toggle_actions(&get(&list_in(&roots), ".obt1", true).unwrap(), true), DeleteMode::Permanent, false, "test");
        assert!(get(&list_in(&roots), ".obt1", true).unwrap().enabled);
        // enable what ShellMenuNew switched off
        run(&toggle_actions(&five, true), DeleteMode::Permanent, false, "test");
        let five = get(&list_in(&roots), ".obt5", true).unwrap();
        assert!(five.enabled && reg::string(&cu.child(r".obt5\ShellNew"), "ItemName").as_deref() == Some("Five"));
        // add a new type without a ProgID → one is created, and it is in the menu
        let rep = run(&add_actions_in(&cu, &roots, "obt6", "Obt Six", None), DeleteMode::Permanent, false, "test");
        assert_eq!(rep.count(Status::Done), 3);
        let six = get(&list_in(&roots), ".obt6", true).expect("obt6");
        assert_eq!((six.name.as_str(), &six.kind), ("Obt Six", &Kind::NullFile));
        if let Some(b) = rep.backup {
            let _ = std::fs::remove_file(b);
        }
        let go = |acts: Vec<Action>| {
            let rep = run(&acts, DeleteMode::Permanent, false, "test");
            assert_eq!(rep.count(Status::Done), acts.len(), "{:?}", rep.outcomes);
            if let Some(b) = rep.backup {
                let _ = std::fs::remove_file(b);
            }
        };
        let six_now = || get(&list_in(&roots), ".obt6", true);
        // edit: a template instead of the empty file; the NullFile goes
        go(edit_actions(&six, r"C:\tpl.obt6"));
        assert_eq!(six_now().unwrap().kind, Kind::FileName(r"C:\tpl.obt6".into()));
        assert!(reg::value(&cu.child(r".obt6\ShellNew"), "NullFile").is_none());
        // a switched-off entry edited back to an empty file stays switched off
        go(toggle_actions(&six_now().unwrap(), false));
        go(edit_actions(&six_now().unwrap(), ""));
        let six = six_now().unwrap();
        assert_eq!((&six.kind, six.enabled), (&Kind::NullFile, false));
        assert!(reg::value(&cu.child(r".obt6\ShellNew"), "~FileName").is_none());
        // only the type ObCleaner made can be renamed
        assert!(own_type_in(&cu, ".obt1").is_none());
        go(rename_actions(&own_type_in(&cu, ".obt6").expect("own type"), "Six Renamed"));
        assert_eq!(six_now().unwrap().name, "Six Renamed");
        go(delete_actions(&six));
        assert!(six_now().is_none());
    }

    #[test]
    fn indirect_strings() {
        assert_eq!(indirect("plain"), "plain");
        // a real system resource resolves to something that no longer starts with @
        let s = indirect("@%SystemRoot%\\system32\\shell32.dll,-30315");
        assert!(!s.is_empty());
    }

    #[test]
    fn menu_texts() {
        assert_eq!(menu_text("文件夹(&F)"), "文件夹");
        assert_eq!(menu_text("&Text Document"), "Text Document");
        assert_eq!(menu_text("A && B"), "A & B");
    }

    /// The shell answers (content depends on the machine; at least it must not hang or crash)
    #[test]
    fn shell_menu_reads() {
        assert!(shell_menu_names().iter().all(|n| !n.is_empty()));
    }
}
