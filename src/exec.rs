//! The one place that changes the system. Scanners only build a list of [`Action`]s; [`run`] carries
//! them out, so protection checks, the automatic .reg backup, dry runs and the action log cannot be
//! skipped by any code path.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::reg::{self, Key, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteMode {
    Recycle,
    Permanent,
}

impl DeleteMode {
    pub fn from_config(s: &str, default: DeleteMode) -> DeleteMode {
        match s {
            "recycle" => DeleteMode::Recycle,
            "permanent" => DeleteMode::Permanent,
            _ => default,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            DeleteMode::Recycle => "recycle",
            DeleteMode::Permanent => "permanent",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    /// File or folder (with everything in it); `size` is what it frees, for the report
    Delete { path: PathBuf, size: u64 },
    DeleteKey(Key),
    DeleteValue(Key, String),
    SetValue(Key, Value),
    /// Rename `parent\from` → `parent\to` (lossless toggles)
    RenameValue { key: Key, from: String, to: String },
    /// Drive root like `C:\`
    EmptyRecycleBin { root: String, size: u64 },
    ClearEventLog { channel: String, size: u64 },
    /// Statements run in one transaction, then VACUUM
    Sql { db: PathBuf, statements: Vec<String>, what: String },
    CloseHandle(obunlock::Locker),
    Kill { pid: u32, start: u64, name: String },
    DeleteOnReboot(PathBuf),
    TaskEnable { path: String, enable: bool },
    TaskDelete { path: String },
    /// Rename / move / copy after unlocking (`to` is the full new path)
    Move { from: PathBuf, to: PathBuf, copy: bool },
    /// Service start type (its `Start` / `DelayedAutostart` registry values are backed up first)
    ServiceStart { name: String, start: crate::services::Start },
    /// Start (run) or stop a service, waiting until it got there
    ServiceRun { name: String, run: bool },
    /// Internet Explorer / WinINet data through Windows' own "Delete browsing history"
    /// (`InetCpl.cpl,ClearMyTracksByProcess <flags>`: 1 history, 2 cookies, 16 form data). Its database
    /// (WebCache) is always open, so this is the only safe way
    ClearInet { flags: u32, what: String },
}

impl Action {
    pub fn describe(&self) -> String {
        match self {
            Action::Delete { path, .. } => path.display().to_string(),
            Action::DeleteKey(k) => k.short(),
            Action::DeleteValue(k, n) => format!("{} : {}", k.short(), if n.is_empty() { "(default)" } else { n }),
            Action::SetValue(k, v) => format!("{} : {} =", k.short(), v.name),
            Action::RenameValue { key, from, to } => format!("{} : {from} → {to}", key.short()),
            Action::EmptyRecycleBin { root, .. } => format!("Recycle Bin {root}"),
            Action::ClearEventLog { channel, .. } => format!("Event log {channel}"),
            Action::Sql { db, what, .. } => format!("{what} ({})", db.display()),
            Action::CloseHandle(l) => format!("close handle {:#x} in {} ({})", l.handle, l.name, l.pid),
            Action::Kill { pid, name, .. } => format!("end process {name} ({pid})"),
            Action::DeleteOnReboot(p) => format!("delete on reboot {}", p.display()),
            Action::TaskEnable { path, enable } => format!("task {path} {}", if *enable { "on" } else { "off" }),
            Action::TaskDelete { path } => format!("delete task {path}"),
            Action::Move { from, to, copy } => format!("{} {} → {}", if *copy { "copy" } else { "move" }, from.display(), to.display()),
            Action::ServiceStart { name, start } => format!("service {name} start type → {start:?}"),
            Action::ServiceRun { name, run } => format!("{} service {name}", if *run { "start" } else { "stop" }),
            Action::ClearInet { what, .. } => what.clone(),
        }
    }

    /// Bytes this frees (for the "freed" total)
    pub fn size(&self) -> u64 {
        match self {
            Action::Delete { size, .. } | Action::EmptyRecycleBin { size, .. } | Action::ClearEventLog { size, .. } => *size,
            _ => 0,
        }
    }

    pub fn is_registry(&self) -> bool {
        matches!(self, Action::DeleteKey(_) | Action::DeleteValue(..) | Action::SetValue(..) | Action::RenameValue { .. } | Action::ServiceStart { .. })
    }

    /// Refused before anything happens?
    fn protected(&self) -> bool {
        use crate::protect::*;
        match self {
            Action::Delete { path, .. } | Action::DeleteOnReboot(path) => path_protected(path),
            Action::Move { from, to, copy } => (!copy && path_protected(from)) || path_protected(to),
            Action::DeleteKey(k) => key_protected(k),
            Action::DeleteValue(k, _) | Action::SetValue(k, _) => value_protected(k),
            Action::RenameValue { key, .. } => value_protected(key),
            Action::ServiceStart { name, start } => matches!(start, crate::services::Start::Manual | crate::services::Start::Disabled) && crate::services::critical(name),
            Action::ServiceRun { name, run } => !run && crate::services::critical(name),
            _ => false,
        }
    }

    /// What a .reg backup has to hold so this change can be undone
    fn backup_items(&self) -> Vec<reg::Item> {
        match self {
            Action::DeleteKey(k) => vec![reg::Item::Key(k.clone())],
            Action::DeleteValue(k, n) => vec![reg::Item::Value(k.clone(), n.clone())],
            Action::SetValue(k, v) => vec![reg::Item::Value(k.clone(), v.name.clone())],
            // the target name may already exist and be overwritten
            Action::RenameValue { key, from, to } => vec![reg::Item::Value(key.clone(), from.clone()), reg::Item::Value(key.clone(), to.clone())],
            Action::ServiceStart { name, .. } => ["Start", "DelayedAutostart"].iter().map(|v| reg::Item::Value(crate::services::key(name), v.to_string())).collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Done,
    Failed,
    /// Refused by the protection list
    Protected,
    /// Dry run: would have been done
    Dry,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub what: String,
    pub status: Status,
    pub err: String,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
    pub freed: u64,
    pub backup: Option<PathBuf>,
    pub dry: bool,
}

impl Report {
    pub fn count(&self, s: Status) -> usize {
        self.outcomes.iter().filter(|o| o.status == s).count()
    }
    /// The run was the actions of several items back to back (`counts[i]` actions for item i):
    /// did every action of item i go through?
    pub fn all_done(&self, counts: &[usize]) -> Vec<bool> {
        let mut at = 0;
        counts
            .iter()
            .map(|&n| {
                at += n;
                self.outcomes.get(at - n..at).is_some_and(|o| o.iter().all(|o| o.status == Status::Done))
            })
            .collect()
    }
    /// Plain-text list for the clipboard
    pub fn text(&self) -> String {
        self.outcomes.iter().map(|o| format!("{:?}\t{}\t{}", o.status, o.what, o.err)).collect::<Vec<_>>().join("\r\n")
    }
}

/// Registry state the actions are about to change, as .reg text (None = nothing to back up)
pub fn backup_text(actions: &[Action]) -> Option<String> {
    let items: Vec<reg::Item> = actions.iter().flat_map(Action::backup_items).collect();
    if items.is_empty() {
        return None;
    }
    let text = reg::export(&items);
    text.contains("\r\n[").then_some(text)
}

static DONE: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

/// How far the run in progress is: (actions finished, all of them); None = nothing running.
/// ponytail: one run at a time is assumed; two at once share the counters
pub fn progress() -> Option<(usize, usize)> {
    let total = TOTAL.load(Ordering::Relaxed);
    (total > 0).then(|| (DONE.load(Ordering::Relaxed).min(total), total))
}

/// Carry out `actions`. `module` names the backup file and log lines ("junk", "uninstall"…).
/// dry = only report what would happen; nothing is written, not even the backup.
pub fn run(actions: &[Action], mode: DeleteMode, dry: bool, module: &str) -> Report {
    DONE.store(0, Ordering::Relaxed);
    TOTAL.store(actions.len(), Ordering::Relaxed);
    let rep = run_all(actions, mode, dry, module);
    TOTAL.store(0, Ordering::Relaxed);
    rep
}

fn run_all(actions: &[Action], mode: DeleteMode, dry: bool, module: &str) -> Report {
    let mut rep = Report { dry, ..Default::default() };
    // backup first; if it cannot be written, no registry change goes ahead
    let mut reg_ok = true;
    if !dry && let Some(text) = backup_text(actions) {
        // second-resolution stamp + a counter: two runs in the same second must not overwrite each other
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut file = crate::brand::backup_dir().join(format!("{}-{module}.reg", crate::brand::stamp()));
        if n > 0 || file.exists() {
            file = file.with_file_name(format!("{}-{n}-{module}.reg", crate::brand::stamp()));
        }
        match reg::write_file(&file, &text) {
            Ok(()) => rep.backup = Some(file),
            Err(e) => {
                log::warn!("backup failed: {e}");
                reg_ok = false;
            }
        }
    }
    // recycle-bin deletes go in one shell call (thousands of single calls are painfully slow)
    // (action index, outcome index, path)
    let mut recycle: Vec<(usize, usize, &Path)> = Vec::new();
    // permanent deletes don't depend on each other: they run side by side below. (action index, outcome index)
    let mut parallel: Vec<(usize, usize)> = Vec::new();
    for (i, a) in actions.iter().enumerate() {
        let what = a.describe();
        let push = |status: Status, err: String, rep: &mut Report| {
            if status == Status::Done {
                rep.freed += a.size();
            }
            rep.outcomes.push(Outcome { what: what.clone(), status, err });
            DONE.fetch_add(1, Ordering::Relaxed);
        };
        if a.protected() {
            push(Status::Protected, String::new(), &mut rep);
            continue;
        }
        if dry {
            push(Status::Dry, String::new(), &mut rep);
            continue;
        }
        if a.is_registry() && !reg_ok {
            push(Status::Failed, "backup failed".into(), &mut rep);
            continue;
        }
        if let (Action::Delete { path, .. }, DeleteMode::Recycle) = (a, mode) {
            rep.outcomes.push(Outcome { what, status: Status::Done, err: String::new() }); // fixed up below
            recycle.push((i, rep.outcomes.len() - 1, path.as_path()));
            continue;
        }
        if matches!(a, Action::Delete { .. }) {
            // fixed up below; stays "failed" if its worker never reports back
            rep.outcomes.push(Outcome { what, status: Status::Failed, err: "not run".into() });
            parallel.push((i, rep.outcomes.len() - 1));
            continue;
        }
        // anything else waits for the deletes before it (stop a service → delete → start it again)
        flush(actions, &mut parallel, &mut recycle, &mut rep);
        match apply(a) {
            Ok(()) => push(Status::Done, String::new(), &mut rep),
            Err(e) => push(Status::Failed, e, &mut rep),
        }
    }
    flush(actions, &mut parallel, &mut recycle, &mut rep);
    log_report(module, &rep);
    rep
}

/// Carry out the deletes collected so far: permanent ones side by side, recycle-bin ones in one shell call
fn flush<'a>(actions: &'a [Action], parallel: &mut Vec<(usize, usize)>, recycle: &mut Vec<(usize, usize, &'a Path)>, rep: &mut Report) {
    if !parallel.is_empty() {
        // a few workers take the next entry until none is left (each folder is itself deleted by several threads)
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8).min(parallel.len());
        let results: Vec<(usize, usize, Result<(), String>)> = std::thread::scope(|sc| {
            let hs: Vec<_> = (0..workers)
                .map(|_| {
                    sc.spawn(|| {
                        let mut out = Vec::new();
                        while let Some(&(i, slot)) = parallel.get(next.fetch_add(1, Ordering::Relaxed)) {
                            out.push((i, slot, apply(&actions[i])));
                            DONE.fetch_add(1, Ordering::Relaxed);
                        }
                        out
                    })
                })
                .collect();
            hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        });
        for (i, slot, r) in results {
            let o = &mut rep.outcomes[slot];
            match r {
                Ok(()) => {
                    (o.status, o.err) = (Status::Done, String::new());
                    rep.freed += actions[i].size();
                }
                Err(e) => o.err = e,
            }
        }
        parallel.clear();
    }
    if !recycle.is_empty() {
        let paths: Vec<&Path> = recycle.iter().map(|(_, _, p)| *p).collect();
        let err = to_recycle_bin(&paths).err().unwrap_or_default();
        DONE.fetch_add(recycle.len(), Ordering::Relaxed);
        // which ones are really gone? (the shell call is all-or-nothing in its return code)
        for (i, slot, p) in recycle.iter() {
            if std::fs::symlink_metadata(p).is_ok() {
                rep.outcomes[*slot].status = Status::Failed;
                rep.outcomes[*slot].err = if err.is_empty() { "still there".into() } else { err.clone() };
            } else {
                rep.freed += actions[*i].size();
            }
        }
        recycle.clear();
    }
}

fn apply(a: &Action) -> Result<(), String> {
    match a {
        Action::Delete { path, .. } => match obunlock::force_delete(path) {
            Ok(_) | Err(obunlock::DeleteError::NotFound) => Ok(()),
            Err(obunlock::DeleteError::Protected) => Err("protected".into()),
            Err(obunlock::DeleteError::Io { path, err }) => Err(format!("{path}: {err}")),
        },
        Action::DeleteKey(k) => {
            if !reg::exists(k) {
                return Ok(());
            }
            reg::delete_tree(k)
        }
        Action::DeleteValue(k, n) => {
            if reg::value(k, n).is_none() {
                return Ok(());
            }
            reg::delete_value(k, n)
        }
        Action::SetValue(k, v) => reg::set(k, v),
        Action::RenameValue { key, from, to } => rename_value(key, from, to),
        Action::EmptyRecycleBin { root, .. } => empty_recycle_bin(root),
        Action::ClearEventLog { channel, .. } => crate::junk::clear_event_log(channel),
        Action::Sql { db, statements, .. } => run_sql(db, statements),
        Action::CloseHandle(l) => obunlock::close_handle(l).then_some(()).ok_or_else(|| "handle not closed".into()),
        Action::Kill { pid, start, .. } => obunlock::terminate(*pid, *start).then_some(()).ok_or_else(|| "process not ended".into()),
        Action::DeleteOnReboot(p) => (obunlock::schedule_delete_on_reboot(p) > 0).then_some(()).ok_or_else(|| "not scheduled".into()),
        Action::TaskEnable { path, enable } => crate::startup::task_enable(path, *enable),
        Action::TaskDelete { path } => crate::startup::task_delete(path),
        Action::Move { from, to, copy } => move_path(from, to, *copy),
        Action::ServiceStart { name, start } => crate::services::set_start(name, *start),
        Action::ServiceRun { name, run } => crate::services::run(name, *run),
        Action::ClearInet { flags, .. } => clear_inet(*flags),
    }
}

/// rundll32 InetCpl.cpl,ClearMyTracksByProcess, hidden, waited for (a minute at most)
fn clear_inet(flags: u32) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = std::process::Command::new("rundll32.exe").args(["InetCpl.cpl,ClearMyTracksByProcess", &flags.to_string()]).creation_flags(CREATE_NO_WINDOW).spawn().map_err(|e| e.to_string())?;
    for _ in 0..600 {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            return if st.success() { Ok(()) } else { Err(format!("exit {st}")) };
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = child.kill();
    Err("timed out".into())
}

/// Registry has no "rename value": write it under the new name, then drop the old one
fn rename_value(key: &Key, from: &str, to: &str) -> Result<(), String> {
    let v = reg::value(key, from).ok_or("value not found")?;
    reg::set(key, &Value { name: to.to_string(), ..v })?;
    reg::delete_value(key, from)
}

fn move_path(from: &Path, to: &Path, copy: bool) -> Result<(), String> {
    if to.exists() {
        return Err("target already exists".into());
    }
    if copy {
        copy_tree(from, to).map_err(|e| e.to_string())
    } else {
        std::fs::rename(from, to).or_else(|_| copy_tree(from, to).and_then(|_| obunlock::force_delete(from).map(|_| ()).map_err(|e| std::io::Error::other(format!("{e:?}"))))).map_err(|e| e.to_string())
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(from)?;
    if md.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Move paths to the Recycle Bin in one SHFileOperation call
pub fn to_recycle_bin(paths: &[&Path]) -> Result<(), String> {
    use windows::Win32::UI::Shell::*;
    let mut list: Vec<u16> = Vec::new();
    for p in paths {
        list.extend(p.as_os_str().to_string_lossy().encode_utf16());
        list.push(0);
    }
    list.push(0);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(list.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    if r == 0 && !op.fAnyOperationsAborted.as_bool() { Ok(()) } else { Err(format!("recycle bin error {r:#x}")) }
}

fn empty_recycle_bin(root: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::*;
    let r = obui::win::wide(root);
    unsafe { SHEmptyRecycleBinW(None, windows::core::PCWSTR(r.as_ptr()), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) }.map_err(|e| e.message())
}

fn run_sql(db: &Path, statements: &[String]) -> Result<(), String> {
    let mut c = rusqlite::Connection::open(db).map_err(|e| e.to_string())?;
    c.busy_timeout(std::time::Duration::from_secs(2)).map_err(|e| e.to_string())?;
    let tx = c.transaction().map_err(|e| e.to_string())?;
    for s in statements {
        tx.execute_batch(s).map_err(|e| format!("{e}"))?; // dropped tx = rollback
    }
    tx.commit().map_err(|e| e.to_string())?;
    let _ = c.execute_batch("VACUUM");
    Ok(())
}

fn log_report(module: &str, rep: &Report) {
    let path = crate::brand::exe_dir().join(crate::brand::ACTIONS_LOG);
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return };
    let now = crate::brand::now_text();
    for o in &rep.outcomes {
        let tag = match o.status {
            Status::Done => "OK  ",
            Status::Failed => "FAIL",
            Status::Protected => "PROT",
            Status::Dry => "DRY ",
        };
        let _ = writeln!(f, "{now} [{module}] {tag} {}{}", o.what, if o.err.is_empty() { String::new() } else { format!("  ({})", o.err) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Permanent deletes run side by side: every outcome still belongs to its action, nothing is left
    #[test]
    fn parallel_deletes() {
        let d = tmp("par");
        let mut acts = Vec::new();
        for i in 0..300 {
            let f = d.join(format!("f{i}.tmp"));
            std::fs::write(&f, b"12345").unwrap();
            acts.push(Action::Delete { path: f, size: 5 });
        }
        for k in 0..3 {
            let sub = d.join(format!("dir{k}"));
            std::fs::create_dir_all(sub.join("deep")).unwrap();
            for i in 0..100 {
                std::fs::write(sub.join("deep").join(format!("{i}.tmp")), b"x").unwrap();
            }
            acts.push(Action::Delete { path: sub, size: 100 });
        }
        // a missing path counts as done, the protected one is refused in place
        acts.insert(10, Action::Delete { path: d.join("never-there"), size: 0 });
        acts.insert(20, Action::Delete { path: PathBuf::from(std::env::var("SystemRoot").unwrap()), size: 0 });
        let rep = run(&acts, DeleteMode::Permanent, false, "test");
        assert_eq!(rep.outcomes.len(), acts.len());
        for (a, o) in acts.iter().zip(&rep.outcomes) {
            assert_eq!(o.what, a.describe());
        }
        assert_eq!(rep.outcomes[20].status, Status::Protected);
        assert_eq!(rep.count(Status::Done), acts.len() - 1, "{:?}", rep.outcomes.iter().filter(|o| o.status != Status::Done).collect::<Vec<_>>());
        assert_eq!(rep.freed, 300 * 5 + 3 * 100);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Deletes before another kind of action are finished before it runs (stop service → delete → start)
    #[test]
    fn deletes_finish_before_later_actions() {
        let d = tmp("order");
        let (a, b) = (d.join("a"), d.join("b.txt"));
        std::fs::create_dir_all(&a).unwrap();
        for i in 0..100 {
            std::fs::write(a.join(format!("{i}")), b"x").unwrap();
        }
        std::fs::write(&b, b"moved").unwrap();
        let acts = [Action::Delete { path: a.clone(), size: 0 }, Action::Move { from: b, to: a.clone(), copy: false }];
        let rep = run(&acts, DeleteMode::Permanent, false, "test");
        assert_eq!(rep.count(Status::Done), 2, "{:?}", rep.outcomes);
        assert_eq!(std::fs::read(&a).unwrap(), b"moved");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn all_done_groups() {
        let o = |status| Outcome { what: String::new(), status, err: String::new() };
        let rep = Report { outcomes: vec![o(Status::Done), o(Status::Failed), o(Status::Done), o(Status::Done), o(Status::Protected)], ..Default::default() };
        // items of 2, 1, 1, 1 actions: the failure only spoils the first
        assert_eq!(rep.all_done(&[2, 1, 1, 1]), [false, true, true, false]);
        assert_eq!(rep.all_done(&[3, 9]), [false, false]);
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("obc-exec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Dry run changes nothing: files stay, registry stays, no backup is written
    #[test]
    fn dry_run_changes_nothing() {
        let d = tmp("dry");
        let f = d.join("a.tmp");
        std::fs::write(&f, b"x").unwrap();
        let s = crate::reg::tests::Scratch::new("dry");
        reg::set_string(&s.0, "v", "1").unwrap();
        let acts = vec![Action::Delete { path: f.clone(), size: 1 }, Action::DeleteValue(s.0.clone(), "v".into()), Action::DeleteKey(s.0.clone())];
        let rep = run(&acts, DeleteMode::Permanent, true, "test");
        assert_eq!(rep.count(Status::Dry), 3);
        assert!(rep.backup.is_none());
        assert!(f.exists());
        assert_eq!(reg::string(&s.0, "v").as_deref(), Some("1"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn deletes_and_protects() {
        let d = tmp("del");
        let f = d.join("a.tmp");
        std::fs::write(&f, b"xyz").unwrap();
        let sys = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\notepad.exe");
        let acts = vec![Action::Delete { path: f.clone(), size: 3 }, Action::Delete { path: sys.clone(), size: 1 }];
        let rep = run(&acts, DeleteMode::Permanent, false, "test");
        assert_eq!(rep.outcomes[0].status, Status::Done);
        assert_eq!(rep.outcomes[1].status, Status::Protected);
        assert_eq!(rep.freed, 3);
        assert!(!f.exists() && sys.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Registry deletes are backed up first, and the backup restores them
    #[test]
    fn registry_backup_restores() {
        let s = crate::reg::tests::Scratch::new("bak");
        reg::set_string(&s.0.child("k"), "v", "hello").unwrap();
        let rep = run(&[Action::DeleteKey(s.0.child("k"))], DeleteMode::Permanent, false, "test");
        assert_eq!(rep.outcomes[0].status, Status::Done, "{:?}", rep.outcomes);
        let bak = rep.backup.clone().expect("backup written");
        assert!(!reg::exists(&s.0.child("k")));
        let st = std::process::Command::new("reg.exe").arg("import").arg(&bak).output().unwrap();
        assert!(st.status.success());
        assert_eq!(reg::string(&s.0.child("k"), "v").as_deref(), Some("hello"));
        let _ = std::fs::remove_file(bak);
    }

    #[test]
    fn sql_rolls_back_on_error() {
        let d = tmp("sql");
        let db = d.join("t.sqlite");
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute_batch("CREATE TABLE a(x); INSERT INTO a VALUES (1),(2);").unwrap();
        }
        // second statement fails → first one rolled back
        let r = run_sql(&db, &["DELETE FROM a".into(), "DELETE FROM nope".into()]);
        assert!(r.is_err());
        let c = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM a", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
        drop(c);
        assert!(run_sql(&db, &["DELETE FROM a".into()]).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }
}
