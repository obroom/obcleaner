//! Programs that start with Windows: Run / RunOnce keys, the two Startup folders and scheduled tasks
//! with a logon or boot trigger.
//!
//! Enabling / disabling uses Windows' own switch (`Explorer\StartupApproved`), the same one Task
//! Manager's Startup page writes, so both always agree. Tasks are switched through the Task Scheduler.
//! RunOnce entries have no switch: they can only be deleted.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface};

use crate::cmdline::Check;
use crate::exec::Action;
use crate::reg::{self, Hive, Key, Value};

const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Value in a Run / RunOnce key; approved = its StartupApproved key (None for RunOnce)
    Reg { key: Key, name: String, approved: Option<Key> },
    Folder { path: PathBuf, approved: Key },
    Task { path: String },
    /// Right-click menu entry (ctxmenu.rs): its verb / handler key, the class it belongs to ("File", "Drive"…)
    Menu { key: Key, class: &'static str, kind: crate::ctxmenu::Kind },
    /// Windows service (services.rs)
    Service(crate::services::Svc),
    /// Browser extension (extensions.rs)
    Ext(crate::extensions::Ext),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub command: String,
    pub publisher: String,
    pub enabled: bool,
    pub check: Check,
    /// Tasks: when they fire (bit 1 = at logon, bit 2 = at boot); 0 for the rest
    pub trigger: u8,
    pub source: Source,
}

impl Item {
    /// Has an on / off switch (services have start types instead)
    pub fn can_toggle(&self) -> bool {
        match &self.source {
            Source::Ext(e) => e.in_registry(),
            s => !matches!(s, Source::Reg { approved: None, .. } | Source::Menu { kind: crate::ctxmenu::Kind::Fixed, .. } | Source::Service(_)),
        }
    }
    pub fn program(&self) -> Option<PathBuf> {
        crate::cmdline::target(&self.command)
    }
}

fn run_keys() -> Vec<(Key, Option<Key>)> {
    let cur = r"Software\Microsoft\Windows\CurrentVersion";
    let wow = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion";
    vec![
        (Key::new(Hive::Cu, format!(r"{cur}\Run")), Some(Key::new(Hive::Cu, format!(r"{APPROVED}\Run")))),
        (Key::new(Hive::Cu, format!(r"{cur}\RunOnce")), None),
        (Key::new(Hive::Lm, format!(r"{cur}\Run")), Some(Key::new(Hive::Lm, format!(r"{APPROVED}\Run")))),
        (Key::new(Hive::Lm, format!(r"{cur}\RunOnce")), None),
        (Key::new(Hive::Lm, format!(r"{wow}\Run")), Some(Key::new(Hive::Lm, format!(r"{APPROVED}\Run32")))),
        (Key::new(Hive::Lm, format!(r"{wow}\RunOnce")), None),
    ]
}

fn startup_folders() -> Vec<(PathBuf, Key)> {
    let env = |n: &str| std::env::var_os(n).map(PathBuf::from).unwrap_or_default();
    vec![
        (env("APPDATA").join(r"Microsoft\Windows\Start Menu\Programs\Startup"), Key::new(Hive::Cu, format!(r"{APPROVED}\StartupFolder"))),
        (env("ProgramData").join(r"Microsoft\Windows\Start Menu\Programs\StartUp"), Key::new(Hive::Lm, format!(r"{APPROVED}\StartupFolder"))),
    ]
}

/// StartupApproved data: missing or even first byte = on, odd = off (02 on, 03 off as Task Manager writes)
pub fn approved_on(data: Option<&[u8]>) -> bool {
    data.and_then(|d| d.first()).is_none_or(|b| b & 1 == 0)
}

/// What Task Manager writes: 02 + zeros (on) / 03 + time it was switched off (off)
pub fn approved_value(name: &str, enable: bool) -> Value {
    let mut data = vec![if enable { 2 } else { 3 }, 0, 0, 0];
    let t = if enable {
        0
    } else {
        let ft = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
        (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64
    };
    data.extend_from_slice(&t.to_le_bytes());
    Value { name: name.to_string(), kind: windows::Win32::System::Registry::REG_BINARY.0, data }
}

/// Company name from a program's version resource
pub fn publisher(p: &Path) -> String {
    use windows::Win32::Storage::FileSystem::*;
    let w = obui::win::wide(&p.to_string_lossy());
    unsafe {
        let n = GetFileVersionInfoSizeW(windows::core::PCWSTR(w.as_ptr()), None);
        if n == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; n as usize];
        if GetFileVersionInfoW(windows::core::PCWSTR(w.as_ptr()), None, n, buf.as_mut_ptr() as *mut _).is_err() {
            return String::new();
        }
        // first translation entry → \StringFileInfo\<lang><codepage>\CompanyName
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut sub = "\\StringFileInfo\\040904B0\\CompanyName".to_string();
        if VerQueryValueW(buf.as_ptr() as *const _, windows::core::w!("\\VarFileInfo\\Translation"), &mut ptr, &mut len).as_bool() && len >= 4 {
            let t = std::slice::from_raw_parts(ptr as *const u16, 2);
            sub = format!("\\StringFileInfo\\{:04x}{:04x}\\CompanyName", t[0], t[1]);
        }
        let sw = obui::win::wide(&sub);
        if VerQueryValueW(buf.as_ptr() as *const _, windows::core::PCWSTR(sw.as_ptr()), &mut ptr, &mut len).as_bool() && len > 0 {
            let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
            let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            return String::from_utf16_lossy(&s[..end]).trim().to_string();
        }
        String::new()
    }
}

/// Everything that starts with Windows. show_ms = also tasks under \Microsoft\
pub fn list(show_ms: bool) -> Vec<Item> {
    let mut out = Vec::new();
    for (key, approved) in run_keys() {
        for v in reg::values(&key) {
            let Some(cmd) = v.text() else { continue };
            if v.name.is_empty() && cmd.is_empty() {
                continue;
            }
            let enabled = approved.as_ref().is_none_or(|a| approved_on(reg::value(a, &v.name).as_ref().map(|x| x.data.as_slice())));
            out.push(Item { name: v.name.clone(), command: cmd.clone(), publisher: String::new(), enabled, check: crate::cmdline::check_command(&cmd), trigger: 0, source: Source::Reg { key: key.clone(), name: v.name, approved: approved.clone() } });
        }
    }
    for (dir, approved) in startup_folders() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") || path.is_dir() {
                continue;
            }
            let command = crate::cmdline::shortcut(&path).map(|(t, a)| if a.is_empty() { format!("\"{t}\"") } else { format!("\"{t}\" {a}") }).unwrap_or_else(|| format!("\"{}\"", path.display()));
            let enabled = approved_on(reg::value(&approved, &name).as_ref().map(|x| x.data.as_slice()));
            out.push(Item { name: name.clone(), check: crate::cmdline::check_command(&command), command, publisher: String::new(), enabled, trigger: 0, source: Source::Folder { path, approved: approved.clone() } });
        }
    }
    out.extend(tasks(show_ms));
    for it in &mut out {
        if let Some(p) = it.program().filter(|p| p.is_file()) {
            it.publisher = publisher(&p);
        }
    }
    out
}

fn connect() -> Result<ITaskService, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        svc.Connect(&VARIANT::default(), &VARIANT::default(), &VARIANT::default(), &VARIANT::default()).map_err(|e| e.message())?;
        Ok(svc)
    }
}

/// Tasks with a logon or boot trigger
fn tasks(show_ms: bool) -> Vec<Item> {
    let mut out = Vec::new();
    let Ok(svc) = connect() else { return out };
    unsafe {
        let Ok(root) = svc.GetFolder(&BSTR::from("\\")) else { return out };
        let mut stack = vec![root];
        while let Some(folder) = stack.pop() {
            if let Ok(subs) = folder.GetFolders(0) {
                for i in 1..=subs.Count().unwrap_or(0) {
                    if let Ok(f) = subs.get_Item(&VARIANT::from(i)) {
                        let p = f.Path().map(|b| b.to_string()).unwrap_or_default();
                        if show_ms || !p.to_lowercase().starts_with("\\microsoft") {
                            stack.push(f);
                        }
                    }
                }
            }
            let Ok(list) = folder.GetTasks(TASK_ENUM_HIDDEN.0) else { continue };
            for i in 1..=list.Count().unwrap_or(0) {
                let Ok(t) = list.get_Item(&VARIANT::from(i)) else { continue };
                let Ok(def) = t.Definition() else { continue };
                let mut trigger = 0u8;
                if let Ok(trs) = def.Triggers() {
                    let mut n = 0i32;
                    let _ = trs.Count(&mut n);
                    for j in 1..=n {
                        if let Ok(tr) = trs.get_Item(j) {
                            let mut ty = TASK_TRIGGER_TYPE2::default();
                            if tr.Type(&mut ty).is_ok() && (ty == TASK_TRIGGER_LOGON || ty == TASK_TRIGGER_BOOT) {
                                trigger |= if ty == TASK_TRIGGER_LOGON { 1 } else { 2 };
                            }
                        }
                    }
                }
                if trigger == 0 {
                    continue;
                }
                let mut command = String::new();
                if let Ok(acts) = def.Actions() {
                    let mut n = 0i32;
                    let _ = acts.Count(&mut n);
                    for k in 1..=n {
                        if let Ok(a) = acts.get_Item(k)
                            && let Ok(ex) = a.cast::<IExecAction>()
                        {
                            let mut p = BSTR::new();
                            let mut args = BSTR::new();
                            let _ = ex.Path(&mut p);
                            let _ = ex.Arguments(&mut args);
                            let p = p.to_string();
                            let p = p.trim().trim_matches('"');
                            command = if args.is_empty() { format!("\"{p}\"") } else { format!("\"{p}\" {args}") };
                            break;
                        }
                    }
                }
                let path = t.Path().map(|b| b.to_string()).unwrap_or_default();
                let name = t.Name().map(|b| b.to_string()).unwrap_or_default();
                let enabled = t.Enabled().map(|b| b.as_bool()).unwrap_or(false);
                let check = if command.is_empty() { Check::Unknown } else { crate::cmdline::check_command(&command) };
                out.push(Item { name, command, publisher: String::new(), enabled, check, trigger, source: Source::Task { path } });
            }
        }
    }
    out
}

fn task(svc: &ITaskService, path: &str) -> Result<(ITaskFolder, IRegisteredTask, String), String> {
    let (dir, name) = path.rsplit_once('\\').ok_or("bad task path")?;
    let dir = if dir.is_empty() { "\\" } else { dir };
    unsafe {
        let f = svc.GetFolder(&BSTR::from(dir)).map_err(|e| e.message())?;
        let t = f.GetTask(&BSTR::from(name)).map_err(|e| e.message())?;
        Ok((f, t, name.to_string()))
    }
}

pub fn task_enable(path: &str, enable: bool) -> Result<(), String> {
    let svc = connect()?;
    let (_, t, _) = task(&svc, path)?;
    unsafe { t.SetEnabled(enable.into()).map_err(|e| e.message()) }
}

/// Delete a task; its XML goes to backup\tasks first (schtasks /create /xml restores it)
pub fn task_delete(path: &str) -> Result<(), String> {
    let svc = connect()?;
    let (f, t, name) = task(&svc, path)?;
    unsafe {
        let xml = t.Xml().map_err(|e| e.message())?.to_string();
        let file = crate::brand::exe_dir().join("backup").join("tasks").join(format!("{}-{}.xml", crate::brand::stamp(), name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_")));
        if let Some(d) = file.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(&file, xml).map_err(|e| e.to_string())?;
        f.DeleteTask(&BSTR::from(name.as_str()), 0).map_err(|e| e.message())
    }
}

/// Actions that switch an item on or off
pub fn toggle_actions(it: &Item, enable: bool) -> Vec<Action> {
    match &it.source {
        Source::Reg { approved: Some(a), name, .. } => vec![Action::SetValue(a.clone(), approved_value(name, enable))],
        Source::Folder { path, approved } => vec![Action::SetValue(approved.clone(), approved_value(&path.file_name().unwrap_or_default().to_string_lossy(), enable))],
        Source::Task { path } => vec![Action::TaskEnable { path: path.clone(), enable }],
        Source::Menu { key, kind, .. } => crate::ctxmenu::toggle_actions(key, *kind, enable),
        Source::Ext(e) => crate::extensions::toggle_actions(e, enable),
        Source::Reg { approved: None, .. } | Source::Service(_) => Vec::new(),
    }
}

/// Actions that remove an item (its StartupApproved value too)
pub fn delete_actions(it: &Item) -> Vec<Action> {
    match &it.source {
        Source::Reg { key, name, approved } => {
            let mut v = vec![Action::DeleteValue(key.clone(), name.clone())];
            if let Some(a) = approved {
                v.push(Action::DeleteValue(a.clone(), name.clone()));
            }
            v
        }
        Source::Folder { path, approved } => vec![Action::Delete { path: path.clone(), size: 0 }, Action::DeleteValue(approved.clone(), path.file_name().unwrap_or_default().to_string_lossy().into_owned())],
        Source::Task { path } => vec![Action::TaskDelete { path: path.clone() }],
        Source::Menu { key, .. } => vec![Action::DeleteKey(key.clone())],
        Source::Ext(e) => crate::extensions::delete_actions(e),
        // services are never deleted from here
        Source::Service(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approved_bytes() {
        assert!(approved_on(None));
        assert!(approved_on(Some(&[2, 0, 0, 0])));
        assert!(approved_on(Some(&[6, 0])));
        assert!(!approved_on(Some(&[3, 0, 0, 0])));
        assert!(!approved_on(Some(&[7])));
        let off = approved_value("x", false);
        assert_eq!((off.data.len(), off.data[0]), (12, 3));
        assert!(off.data[4..].iter().any(|&b| b != 0)); // carries the time
        assert_eq!(approved_value("x", true).data, vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    /// Switching through StartupApproved and reading it back, on a scratch key with the same layout
    #[test]
    fn toggle_roundtrip() {
        let s = crate::reg::tests::Scratch::new("startup");
        let run = s.0.child("Run");
        let approved = s.0.child("Approved");
        reg::set_string(&run, "Tool", r#""C:\nope\tool.exe" /min"#).unwrap();
        let it = Item { name: "Tool".into(), command: String::new(), publisher: String::new(), enabled: true, check: Check::Unknown, trigger: 0, source: Source::Reg { key: run.clone(), name: "Tool".into(), approved: Some(approved.clone()) } };
        let rep = crate::exec::run(&toggle_actions(&it, false), crate::exec::DeleteMode::Permanent, false, "test");
        assert_eq!(rep.count(crate::exec::Status::Done), 1, "{:?}", rep.outcomes);
        assert!(!approved_on(reg::value(&approved, "Tool").as_ref().map(|v| v.data.as_slice())));
        crate::exec::run(&toggle_actions(&it, true), crate::exec::DeleteMode::Permanent, false, "test");
        assert!(approved_on(reg::value(&approved, "Tool").as_ref().map(|v| v.data.as_slice())));
        let rep = crate::exec::run(&delete_actions(&it), crate::exec::DeleteMode::Permanent, false, "test");
        assert_eq!(rep.count(crate::exec::Status::Done), 2);
        assert!(reg::value(&run, "Tool").is_none() && reg::value(&approved, "Tool").is_none());
        if let Some(b) = rep.backup {
            let _ = std::fs::remove_file(b);
        }
    }

    /// Reading the real system does not fail (content depends on the machine)
    #[test]
    fn lists_without_panicking() {
        let v = list(false);
        assert!(v.iter().all(|i| !i.name.is_empty() || !i.command.is_empty()));
    }
}
