//! Run a program's own uninstaller and wait until it and everything it started have exited.
//!
//! The uninstaller is started suspended inside a job object and watched through the job's completion
//! port until the job has no process left — so NSIS / Inno style uninstallers that copy themselves to
//! %TEMP%, start the copy and exit at once are followed to the end. The job never kills anything
//! (no KILL_ON_JOB_CLOSE) and allows breakaway, so an uninstaller that insists on leaving the job is
//! not broken by us; we just stop seeing it.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::System::IO::*;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;

use crate::programs::Program;

/// The command to run: MSI products are uninstalled with /x (the registered string often says /I,
/// which opens the repair / change dialog instead)
pub fn command(p: &Program) -> Option<String> {
    if let Some(code) = &p.msi_code {
        return Some(format!("MsiExec.exe /X{code}"));
    }
    let u = p.uninstall.trim();
    if u.is_empty() {
        return None;
    }
    let lower = u.to_lowercase();
    if lower.contains("msiexec")
        && let Some(i) = lower.find("/i{").or_else(|| lower.find("/i {"))
    {
        return Some(format!("{}/X{}", &u[..i], &u[i + 2..]));
    }
    Some(crate::cmdline::expand(u))
}

pub struct Running {
    job: HANDLE,
    port: HANDLE,
    /// Started through ShellExecute (no job): wait on this process only
    lone: Option<HANDLE>,
}

unsafe impl Send for Running {}

impl Drop for Running {
    fn drop(&mut self) {
        unsafe {
            for h in [self.job, self.port].into_iter().chain(self.lone) {
                if !h.is_invalid() && !h.0.is_null() {
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

/// Start `cmd`
pub fn start(cmd: &str) -> Result<Running, String> {
    unsafe {
        let job = CreateJobObjectW(None, None).map_err(|e| e.message())?;
        let mut lim = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &lim as *const _ as *const _, std::mem::size_of_val(&lim) as u32);
        let port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1).map_err(|e| e.message())?;
        let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: job.0, CompletionPort: port };
        SetInformationJobObject(job, JobObjectAssociateCompletionPortInformation, &assoc as *const _ as *const _, std::mem::size_of_val(&assoc) as u32).map_err(|e| e.message())?;
        let mut line = obui::win::wide(cmd);
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let created = CreateProcessW(None, Some(windows::core::PWSTR(line.as_mut_ptr())), None, None, false, CREATE_SUSPENDED, None, None, &si, &mut pi);
        if let Err(e) = created {
            let _ = CloseHandle(job);
            let _ = CloseHandle(port);
            // needs elevation we don't have (dev runs): let the shell elevate it, then watch that one process
            if e.code() == ERROR_ELEVATION_REQUIRED.to_hresult() {
                return shell_start(cmd);
            }
            return Err(e.message());
        }
        let _ = AssignProcessToJobObject(job, pi.hProcess);
        ResumeThread(pi.hThread);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Ok(Running { job, port, lone: None })
    }
}

fn shell_start(cmd: &str) -> Result<Running, String> {
    use windows::Win32::UI::Shell::*;
    let (exe, args) = split(cmd);
    let (e, a) = (obui::win::wide(&exe), obui::win::wide(&args));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: windows::core::w!("runas"),
        lpFile: windows::core::PCWSTR(e.as_ptr()),
        lpParameters: windows::core::PCWSTR(a.as_ptr()),
        nShow: windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei) }.map_err(|e| e.message())?;
    Ok(Running { job: HANDLE::default(), port: HANDLE::default(), lone: Some(sei.hProcess) })
}

fn split(cmd: &str) -> (String, String) {
    let c = cmd.trim();
    if let Some(r) = c.strip_prefix('"')
        && let Some((e, rest)) = r.split_once('"')
    {
        return (e.to_string(), rest.trim().to_string());
    }
    match crate::cmdline::target(c) {
        Some(p) => {
            let s = p.display().to_string();
            let rest = c.get(s.len()..).unwrap_or("").trim().to_string();
            (s, rest)
        }
        None => match c.split_once(' ') {
            Some((e, r)) => (e.to_string(), r.to_string()),
            None => (c.to_string(), String::new()),
        },
    }
}

impl Running {
    /// Block until every process of the uninstaller has exited (or `cancel` is set)
    pub fn wait(&self, cancel: &AtomicBool) {
        unsafe {
            if let Some(h) = self.lone {
                while WaitForSingleObject(h, 200) == WAIT_TIMEOUT {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                }
                return;
            }
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let (mut code, mut key) = (0u32, 0usize);
                let mut ov: *mut OVERLAPPED = std::ptr::null_mut();
                if GetQueuedCompletionStatus(self.port, &mut code, &mut key, &mut ov, 200).is_ok() && key == self.job.0 as usize && code == windows::Win32::System::SystemServices::JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_commands() {
        let p = Program { uninstall: "MsiExec.exe /I{ABC-123}".into(), ..Default::default() };
        assert_eq!(command(&p).as_deref(), Some("MsiExec.exe /X{ABC-123}"));
        let p = Program { msi_code: Some("{X}".into()), uninstall: "whatever".into(), ..Default::default() };
        assert_eq!(command(&p).as_deref(), Some("MsiExec.exe /X{X}"));
        let p = Program { uninstall: r#""C:\a\unins000.exe" /x"#.into(), ..Default::default() };
        assert_eq!(command(&p).as_deref(), Some(r#""C:\a\unins000.exe" /x"#));
        assert_eq!(command(&Program::default()), None);
    }

    /// A parent that starts a child and exits at once: wait() returns only after the child is gone
    #[test]
    fn waits_for_children() {
        let t = std::time::Instant::now();
        // cmd starts a second cmd (ping as a sleep of ~2 s) without waiting, then exits
        let r = start(r#"cmd.exe /c start "" /b cmd.exe /c ping -n 3 127.0.0.1 >nul"#).unwrap();
        r.wait(&AtomicBool::new(false));
        let ms = t.elapsed().as_millis();
        assert!(ms >= 1500, "returned after {ms} ms: did not wait for the child");
    }
}
