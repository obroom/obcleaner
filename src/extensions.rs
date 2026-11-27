//! Browser extensions, a tab of the Startup page. Two kinds of rows:
//!
//! - Installed in a profile (Chromium `Preferences` + `Secure Preferences`, Firefox `extensions.json`):
//!   listed only. Changing them from outside doesn't hold: Chromium signs those settings and resets them when
//!   they change behind its back, a deleted folder comes back through sync, Firefox rewrites its file. Such
//!   a row opens the browser's own extensions page instead.
//! - Put in the registry by some program: the policy force-install lists (`Policies\…\ExtensionInstallForcelist`,
//!   Firefox `Extensions\Install`) and the external-extension registrations (`<browser>\Extensions\<id>`,
//!   Firefox `Mozilla\Firefox\Extensions`). The browser's page can't remove these (they are greyed out
//!   there); here they can be deleted (backed up as .reg, like every change) or disabled: the entry moves to
//!   `Software\ObCleaner\Parked\<its own path>` in the same hive, where no browser looks, and enabling moves
//!   it back.

use std::path::{Path, PathBuf};

use serde_json::Value as J;

use crate::browser::Profile;
use crate::cmdline::Check;
use crate::exec::Action;
use crate::reg::{self, Hive, Key};
use crate::startup::{Item, Source};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// From the browser's add-on store
    Store,
    /// By hand (a downloaded file, another site)
    Manual,
    /// Unpacked / temporary (developer mode)
    Dev,
    /// Registered by another program
    External,
    /// Forced by policy
    Policy,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// In a profile: its folder and the name the browser shows for it
    Profile { dir: PathBuf, label: String },
    /// A value of a registry list (policy force-install list, Firefox external list)
    Value { key: Key, name: String },
    /// A registry key of its own (Chromium external extension)
    Key(Key),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ext {
    /// Browser id ("chrome", "firefox"…)
    pub browser: &'static str,
    pub id: String,
    pub version: String,
    pub origin: Origin,
    pub place: Place,
    /// Registry rows: switched off, i.e. moved under the parking key
    pub parked: bool,
}

impl Ext {
    /// A registry row: one we can switch and delete
    pub fn in_registry(&self) -> bool {
        !matches!(self.place, Place::Profile { .. })
    }

    /// "Default" / "HKLM\Software\Policies\Google\Chrome\ExtensionInstallForcelist : 1"
    pub fn place_text(&self) -> String {
        match &self.place {
            Place::Profile { label, .. } => label.clone(),
            Place::Value { key, name } => format!("{} : {name}", self.at(key).short()),
            Place::Key(k) => self.at(k).short(),
        }
    }

    /// Where the registry entry is right now (the parking key while switched off)
    fn at(&self, k: &Key) -> Key {
        if self.parked { park(k) } else { k.clone() }
    }

    /// Its registry key as it is now (to show in regedit)
    pub fn reg_key(&self) -> Option<Key> {
        match &self.place {
            Place::Value { key, .. } | Place::Key(key) => Some(self.at(key)),
            Place::Profile { .. } => None,
        }
    }

    /// Its folder in the profile
    pub fn folder(&self) -> Option<PathBuf> {
        let Place::Profile { dir, .. } = &self.place else { return None };
        let chromium = crate::browser::browser(self.browser).is_some_and(|b| b.2);
        Some(if chromium { dir.join("Extensions").join(&self.id) } else { dir.join("extensions") }).filter(|p| p.exists())
    }
}

/// (browser id, its policy key below Software\Policies, its external-extensions key below Software)
const CHROMIUM_REG: &[(&str, &str, &str)] = &[
    ("chrome", r"Google\Chrome", r"Google\Chrome\Extensions"),
    ("edge", r"Microsoft\Edge", r"Microsoft\Edge\Extensions"),
    ("brave", r"BraveSoftware\Brave", r"BraveSoftware\Brave-Browser\Extensions"),
];
const FIREFOX_POLICY: &str = r"Software\Policies\Mozilla\Firefox\Extensions\Install";
const FIREFOX_EXTERNAL: &str = r"Mozilla\Firefox\Extensions";
/// The Software keys a program registers extensions under (32-bit programs write the WOW6432Node one)
const SOFTWARE: &[(Hive, &str)] = &[(Hive::Lm, "Software"), (Hive::Lm, r"Software\WOW6432Node"), (Hive::Cu, "Software")];
/// Where switched-off registry entries wait (tests park under their own scratch root)
const PARKED: &str = if cfg!(test) { r"Software\ObCleanerTest\Parked" } else { r"Software\ObCleaner\Parked" };

/// The parking place of a key: same hive, its whole path below PARKED
pub fn park(k: &Key) -> Key {
    Key::new(k.hive, format!(r"{PARKED}\{}", k.path))
}

fn read_json(p: &Path) -> Option<J> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

/// Every extension: registry rows first (the ones that can be acted on), then the profiles'
pub fn list() -> Vec<Item> {
    let mut found = Vec::new();
    for p in crate::browser::profiles() {
        if p.chromium { chromium(&p, &mut found) } else { firefox(&p, &mut found) }
    }
    // a registry row is named after what a profile calls the same id: that browser's first, else any
    // (Chromium browsers share extension ids)
    let named = |e: &Ext| {
        let same = |f: &&(Ext, String, bool)| f.0.id == e.id;
        found.iter().filter(same).find(|f| f.0.browser == e.browser).or_else(|| found.iter().find(same)).map(|f| f.1.clone())
    };
    let mut out: Vec<Item> = registry().into_iter().map(|e| (named(&e).unwrap_or_else(|| e.id.clone()), e)).map(|(n, e)| item(n, !e.parked, e)).collect();
    out.extend(found.into_iter().map(|(e, n, on)| item(n, on, e)));
    out
}

fn item(name: String, enabled: bool, e: Ext) -> Item {
    let browser = crate::browser::browser(e.browser).map(|b| b.0).unwrap_or_else(|| e.browser.to_string());
    Item { name, command: e.place_text(), publisher: browser, enabled, check: Check::Exists, trigger: 0, source: Source::Ext(e) }
}

/// A Chromium profile's extensions: (extension, name, enabled). Components (parts of the browser itself) are left out.
fn chromium(p: &Profile, out: &mut Vec<(Ext, String, bool)>) {
    let prefs = read_json(&p.dir.join("Preferences"));
    let secure = read_json(&p.dir.join("Secure Preferences"));
    // the name the browser shows, with its folder: two profiles may carry the same name ("ob (Profile 3)")
    let folder = p.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let label = match prefs.as_ref().and_then(|j| j["profile"]["name"].as_str()) {
        Some(n) if n != folder => format!("{n} ({folder})"),
        _ => folder,
    };
    // an extension's settings are split over both files: field by field, Secure Preferences last
    let mut all = serde_json::Map::new();
    for j in [&prefs, &secure].into_iter().flatten() {
        for (id, v) in j["extensions"]["settings"].as_object().into_iter().flatten() {
            if let (Some(dst), Some(src)) = (all.entry(id.clone()).or_insert_with(|| J::Object(Default::default())).as_object_mut(), v.as_object()) {
                dst.extend(src.clone());
            }
        }
    }
    for (id, s) in &all {
        // location: 1 store / by hand, 2 3 6 another program, 4 8 unpacked, 5 10 component, 7 9 policy
        let loc = s["location"].as_i64().unwrap_or(0);
        if matches!(loc, 5 | 10) {
            continue;
        }
        let dir = s["path"].as_str().map(|r| if Path::new(r).is_absolute() { PathBuf::from(r) } else { p.dir.join("Extensions").join(r) });
        let manifest = match &s["manifest"] {
            m @ J::Object(_) => Some(m.clone()),
            _ => dir.as_ref().and_then(|d| read_json(&d.join("manifest.json"))),
        };
        // settings left behind without the extension itself
        let Some(m) = manifest else { continue };
        let off = match &s["disable_reasons"] {
            J::Number(n) => n.as_i64() != Some(0),
            J::Array(a) => !a.is_empty(),
            _ => s["state"].as_i64() == Some(0),
        };
        let store = s["from_webstore"].as_bool() == Some(true) || m["update_url"].as_str().is_some_and(|u| u.contains(".google.com/") || u.contains(".microsoft.com/"));
        let origin = match loc {
            2 | 3 | 6 => Origin::External,
            4 | 8 => Origin::Dev,
            7 | 9 => Origin::Policy,
            _ if store => Origin::Store,
            _ => Origin::Manual,
        };
        let name = local_name(&m, dir.as_deref()).unwrap_or_else(|| id.clone());
        let version = m["version"].as_str().unwrap_or_default().to_string();
        out.push((Ext { browser: p.browser, id: id.clone(), version, origin, place: Place::Profile { dir: p.dir.clone(), label: label.clone() }, parked: false }, name, !off));
    }
}

/// The manifest's name; "__MSG_key__" is looked up in the extension's messages (interface language first)
fn local_name(m: &J, dir: Option<&Path>) -> Option<String> {
    let n = m["name"].as_str()?;
    let Some(key) = n.strip_prefix("__MSG_").and_then(|k| k.strip_suffix("__")) else { return Some(n.to_string()) };
    let mut locales = Vec::new();
    if crate::i18n::tag().starts_with("zh") {
        locales.push("zh_CN");
    }
    locales.push(m["default_locale"].as_str().unwrap_or("en"));
    locales.iter().find_map(|loc| {
        let msgs = read_json(&dir?.join("_locales").join(loc).join("messages.json"))?;
        let (_, v) = msgs.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))?;
        v["message"].as_str().map(str::to_string)
    })
}

/// A Firefox profile's extensions (themes, dictionaries and Firefox's own hidden add-ons left out)
fn firefox(p: &Profile, out: &mut Vec<(Ext, String, bool)>) {
    let Some(j) = read_json(&p.dir.join("extensions.json")) else { return };
    // "a1b2c3.default-release" → "default-release"
    let folder = p.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let label = folder.split_once('.').map_or(folder.clone(), |(_, n)| n.to_string());
    for a in j["addons"].as_array().into_iter().flatten() {
        let loc = a["location"].as_str().unwrap_or_default();
        if a["type"].as_str() != Some("extension") || a["visible"].as_bool() == Some(false) || matches!(loc, "app-builtin" | "app-system-defaults" | "app-system-addons") {
            continue;
        }
        let Some(id) = a["id"].as_str() else { continue };
        let src = a["installTelemetryInfo"]["source"].as_str().unwrap_or_default();
        let origin = if loc.starts_with("winreg") || matches!(loc, "app-global" | "app-system-share" | "app-system-local" | "app-system-user") {
            Origin::External
        } else if src == "enterprise-policy" {
            Origin::Policy
        } else if loc == "app-temporary" {
            Origin::Dev
        } else if matches!(src, "amo" | "disco" | "about:addons") || a["sourceURI"].as_str().is_some_and(|u| u.contains("addons.mozilla.org")) {
            Origin::Store
        } else {
            Origin::Manual
        };
        let name = a["defaultLocale"]["name"].as_str().unwrap_or(id).to_string();
        let version = a["version"].as_str().unwrap_or_default().to_string();
        out.push((Ext { browser: p.browser, id: id.to_string(), version, origin, place: Place::Profile { dir: p.dir.clone(), label: label.clone() }, parked: false }, name, a["active"].as_bool() == Some(true)));
    }
}

/// The registry rows, switched-off (parked) ones included
fn registry() -> Vec<Ext> {
    registry_in(&[Hive::Lm, Hive::Cu].map(|h| Key::new(h, "")), SOFTWARE)
}

/// The registry rows below these roots (tests point them at a scratch key)
fn registry_in(hives: &[Key], software: &[(Hive, &str)]) -> Vec<Ext> {
    let mut out = Vec::new();
    let root = |h: Hive, path: String| hives.iter().find(|k| k.hive == h).map(|k| Key::new(h, if k.path.is_empty() { path.clone() } else { format!(r"{}\{path}", k.path) }));
    // value lists: (browser, key, origin)
    let mut lists: Vec<(&'static str, Key, Origin)> = Vec::new();
    for h in [Hive::Lm, Hive::Cu] {
        for &(b, policy, _) in CHROMIUM_REG {
            lists.extend(root(h, format!(r"Software\Policies\{policy}\ExtensionInstallForcelist")).map(|k| (b, k, Origin::Policy)));
        }
        lists.extend(root(h, FIREFOX_POLICY.to_string()).map(|k| ("firefox", k, Origin::Policy)));
    }
    for &(h, soft) in software {
        lists.extend(root(h, format!(r"{soft}\{FIREFOX_EXTERNAL}")).map(|k| ("firefox", k, Origin::External)));
    }
    for (b, key, origin) in lists {
        for (k, parked) in [(key.clone(), false), (park(&key), true)] {
            for v in reg::values(&k) {
                let Some(data) = v.text() else { continue };
                let id = match (origin, b) {
                    // Chromium: "<id>;<update url>"
                    (Origin::Policy, "firefox") => data.rsplit(['/', '\\']).next().unwrap_or(&data).to_string(),
                    (Origin::Policy, _) => data.split(';').next().unwrap_or_default().trim().to_string(),
                    // Firefox external: name = id, data = the add-on's path
                    _ => v.name.clone(),
                };
                out.push(Ext { browser: b, id, version: String::new(), origin, place: Place::Value { key: key.clone(), name: v.name }, parked });
            }
        }
    }
    // Chromium external extensions: a key per id, holding update_url or path + version
    for &(h, soft) in software {
        for &(b, _, ext) in CHROMIUM_REG {
            let Some(key) = root(h, format!(r"{soft}\{ext}")) else { continue };
            for (k, parked) in [(key.clone(), false), (park(&key), true)] {
                for id in reg::subkeys(&k) {
                    let version = reg::string(&k.child(&id), "version").unwrap_or_default();
                    out.push(Ext { browser: b, place: Place::Key(key.child(&id)), id, version, origin: Origin::External, parked });
                }
            }
        }
    }
    out
}

/// Switch a registry row on (back from the parking key) or off (to it). Profile rows have no switch.
pub fn toggle_actions(e: &Ext, enable: bool) -> Vec<Action> {
    if e.parked != enable {
        return Vec::new(); // already so
    }
    let move_to = |k: &Key| if enable { (park(k), k.clone()) } else { (k.clone(), park(k)) };
    match &e.place {
        Place::Profile { .. } => Vec::new(),
        Place::Value { key, name } => {
            let (from, to) = move_to(key);
            let Some(mut v) = reg::value(&from, name) else { return Vec::new() };
            // a numbered list may have got a new entry under this number meanwhile: take the next free one
            if e.origin == Origin::Policy && reg::value(&to, name).is_some() {
                let taken: Vec<String> = reg::values(&to).into_iter().map(|x| x.name).collect();
                v.name = (1..).map(|n: u32| n.to_string()).find(|n| !taken.contains(n)).unwrap_or_default();
            }
            vec![Action::SetValue(to, v), Action::DeleteValue(from, name.clone())]
        }
        Place::Key(k) => {
            let (from, to) = move_to(k);
            let vals = reg::values(&from);
            if vals.is_empty() {
                return Vec::new(); // nothing a browser would read: delete only
            }
            // ponytail: the emptied parking keys stay behind (tiny); clean them up if anyone ever minds
            vals.into_iter().map(|v| Action::SetValue(to.clone(), v)).chain([Action::DeleteKey(from)]).collect()
        }
    }
}

/// Remove a registry row (wherever it is now); profile rows are removed in the browser
pub fn delete_actions(e: &Ext) -> Vec<Action> {
    match &e.place {
        Place::Profile { .. } => Vec::new(),
        Place::Value { key, name } => vec![Action::DeleteValue(e.at(key), name.clone())],
        Place::Key(k) => vec![Action::DeleteKey(e.at(k))],
    }
}

/// The browser's own extensions page, at this extension where the browser can say so
pub fn page_url(e: &Ext) -> String {
    match e.browser {
        "edge" => format!("edge://extensions/?id={}", e.id),
        "opera" | "opera_gx" => "opera://extensions".into(),
        b if crate::browser::browser(b).is_some_and(|x| !x.2) => "about:addons".into(),
        _ => format!("chrome://extensions/?id={}", e.id),
    }
}

/// Start the browser on its extensions page (in this profile for a profile row); false = it didn't start
pub fn open_page(e: &Ext) -> bool {
    let Some((_, exe, chromium)) = crate::browser::browser(e.browser) else { return false };
    let mut args = String::new();
    if let Place::Profile { dir, .. } = &e.place
        && chromium
        && dir.parent().and_then(|p| p.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("User Data"))
    {
        args = format!("--profile-directory=\"{}\" ", dir.file_name().unwrap_or_default().to_string_lossy());
    }
    args.push_str(&page_url(e));
    let (exe, args) = (obui::win::wide(exe), obui::win::wide(&args));
    let r = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), windows::core::PCWSTR(exe.as_ptr()), windows::core::PCWSTR(args.as_ptr()), None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL)
    };
    r.0 as isize > 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{DeleteMode, Status, run};

    fn profile(name: &str, chromium: bool) -> Profile {
        let dir = std::env::temp_dir().join(format!("obc-ext-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Profile { browser: if chromium { "chrome" } else { "firefox" }, dir, chromium }
    }

    /// Settings split over Preferences / Secure Preferences, the manifest from the folder, a __MSG_ name,
    /// disabled / component / leftover entries
    #[test]
    fn chromium_profile() {
        let p = profile("cr", true);
        let ext = p.dir.join(r"Extensions\aaa\1.0_0");
        std::fs::create_dir_all(ext.join(r"_locales\en")).unwrap();
        std::fs::write(ext.join("manifest.json"), r#"{"name":"__MSG_appName__","version":"1.0","default_locale":"en","update_url":"https://clients2.google.com/service/update2/crx"}"#).unwrap();
        std::fs::write(ext.join(r"_locales\en\messages.json"), r#"{"APPNAME":{"message":"Ad Blocker"}}"#).unwrap();
        std::fs::write(p.dir.join("Preferences"), r#"{"profile":{"name":"Work"},"extensions":{"settings":{
            "aaa":{"path":"aaa\\1.0_0"},
            "bbb":{"location":4,"manifest":{"name":"Dev Tool","version":"0.1"},"disable_reasons":[1]},
            "ccc":{"location":5,"manifest":{"name":"Component"}},
            "ddd":{"location":1}}}}"#)
            .unwrap();
        std::fs::write(p.dir.join("Secure Preferences"), r#"{"extensions":{"settings":{"aaa":{"location":1,"from_webstore":true}}}}"#).unwrap();
        let mut v = Vec::new();
        chromium(&p, &mut v);
        v.sort_by(|a, b| a.0.id.cmp(&b.0.id));
        let got: Vec<(&str, &str, Origin, bool, &str)> = v.iter().map(|(e, n, on)| (e.id.as_str(), n.as_str(), e.origin, *on, e.version.as_str())).collect();
        assert_eq!(got, vec![("aaa", "Ad Blocker", Origin::Store, true, "1.0"), ("bbb", "Dev Tool", Origin::Dev, false, "0.1")]);
        assert!(matches!(&v[0].0.place, Place::Profile { label, .. } if label.starts_with("Work (obc-ext-cr-")), "{:?}", v[0].0.place);
        assert!(!v[0].0.in_registry() && delete_actions(&v[0].0).is_empty() && toggle_actions(&v[0].0, false).is_empty());
        let _ = std::fs::remove_dir_all(&p.dir);
    }

    #[test]
    fn firefox_profile() {
        let p = profile("ff", false);
        std::fs::write(p.dir.join("extensions.json"), r#"{"addons":[
            {"id":"ub@x","type":"extension","version":"2","active":true,"location":"app-profile","defaultLocale":{"name":"uBlock"},"sourceURI":"https://addons.mozilla.org/x.xpi"},
            {"id":"reg@x","type":"extension","version":"1","active":false,"location":"winreg-app-global","defaultLocale":{"name":"Toolbar"}},
            {"id":"sys@mozilla","type":"extension","location":"app-builtin","defaultLocale":{"name":"Builtin"}},
            {"id":"dark@x","type":"theme","location":"app-profile","defaultLocale":{"name":"Dark"}}]}"#)
            .unwrap();
        let mut v = Vec::new();
        firefox(&p, &mut v);
        let got: Vec<(&str, &str, Origin, bool)> = v.iter().map(|(e, n, on)| (e.id.as_str(), n.as_str(), e.origin, *on)).collect();
        assert_eq!(got, vec![("ub@x", "uBlock", Origin::Store, true), ("reg@x", "Toolbar", Origin::External, false)]);
        let _ = std::fs::remove_dir_all(&p.dir);
    }

    /// Registry rows: found, switched off (parked) and on again losslessly, deleted from wherever they are
    #[test]
    fn registry_park_and_delete() {
        let s = crate::reg::tests::Scratch::new("ext");
        // two stand-in roots inside the HKCU scratch key: one with policies, one with external registrations
        let (lm, cu) = (s.0.child("lm"), s.0.child("cu"));
        let force = lm.child(r"Software\Policies\Google\Chrome\ExtensionInstallForcelist");
        reg::set_string(&force, "1", "aaa;https://clients2.google.com/service/update2/crx").unwrap();
        reg::set_string(&force, "2", "bbb").unwrap();
        let ext = cu.child(r"Software\Microsoft\Edge\Extensions\ccc");
        reg::set_string(&ext, "update_url", "https://example.com/u").unwrap();
        reg::set_string(&ext, "version", "3.1").unwrap();
        let scan = || {
            let mut v = registry_in(std::slice::from_ref(&lm), &[]);
            v.extend(registry_in(std::slice::from_ref(&cu), &[(Hive::Cu, "Software")]));
            v
        };
        let find = |id: &str| scan().into_iter().find(|e| e.id == id).unwrap_or_else(|| panic!("{id} not found: {:?}", scan()));
        let go = |acts: Vec<Action>| {
            assert!(!acts.is_empty());
            let rep = run(&acts, DeleteMode::Permanent, false, "test");
            assert_eq!(rep.count(Status::Done), acts.len(), "{:?}", rep.outcomes);
            if let Some(b) = rep.backup {
                let _ = std::fs::remove_file(b);
            }
        };
        let a = find("aaa");
        assert_eq!((a.browser, a.origin, a.parked), ("chrome", Origin::Policy, false));
        assert_eq!(find("ccc").version, "3.1");
        // off: gone from the list key, kept under the parking key; on: back, byte for byte
        go(toggle_actions(&a, false));
        assert!(reg::value(&force, "1").is_none() && find("aaa").parked);
        assert_eq!(reg::string(&force, "2").as_deref(), Some("bbb"), "the other entry is untouched");
        go(toggle_actions(&find("aaa"), true));
        assert_eq!(reg::string(&force, "1").as_deref(), Some("aaa;https://clients2.google.com/service/update2/crx"));
        let c = find("ccc");
        go(toggle_actions(&c, false));
        assert!(!reg::exists(&ext) && find("ccc").parked);
        go(toggle_actions(&find("ccc"), true));
        assert_eq!(reg::string(&ext, "update_url").as_deref(), Some("https://example.com/u"));
        // delete, also while parked
        go(delete_actions(&find("bbb")));
        go(toggle_actions(&find("ccc"), false));
        go(delete_actions(&find("ccc")));
        assert!(scan().iter().all(|e| e.id == "aaa"), "{:?}", scan());
        let _ = reg::delete_tree(&Key::new(Hive::Cu, PARKED));
    }
}
