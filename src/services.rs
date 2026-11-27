//! Windows services: their start type and state, read from the Service Control Manager. Changing the start
//! type and starting / stopping go through exec.rs (`ServiceStart` / `ServiceRun`), which refuses to
//! disable or stop the services Windows can't run without ([`critical`]).

use std::path::PathBuf;

use windows::Win32::Foundation::{ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_NOT_ACTIVE};
use windows::Win32::System::Services::*;
use windows::core::{PCWSTR, PWSTR};

use crate::cmdline::Check;
use crate::reg::{self, Hive, Key};
use crate::startup::{Item, Source};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Auto,
    /// Automatic, a little after the others (less work during boot)
    Delayed,
    Manual,
    Disabled,
    /// Boot / system start (drivers): shown, never set from here
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Svc {
    /// Service name (its registry key): what the actions use
    pub name: String,
    pub desc: String,
    pub start: Start,
    /// SERVICE_STATUS_CURRENT_STATE: 1 stopped, 2 starting, 3 stopping, 4 running, 7 paused…
    pub state: u32,
    /// Account it runs as
    pub account: String,
}

/// Windows can't do without these (logon, RPC / COM, events, UAC elevation, firewall, networking basics):
/// never set to manual or disabled, never stopped from here
const CRITICAL: &[&str] = &[
    "Appinfo", "AudioEndpointBuilder", "BFE", "BrokerInfrastructure", "CoreMessagingRegistrar", "CryptSvc", "DcomLaunch", "Dhcp", "Dnscache", "EventLog", "EventSystem", "gpsvc", "KeyIso", "LSM", "mpssvc", "nsi", "PlugPlay", "Power", "ProfSvc", "RpcEptMapper", "RpcSs", "SamSs", "Schedule", "SecurityHealthService", "StateRepository", "SystemEventsBroker", "TimeBrokerSvc", "TrustedInstaller", "UserManager", "WinDefend", "Winmgmt", "wscsvc",
];

impl Svc {
    pub fn running(&self) -> bool {
        self.state == SERVICE_RUNNING.0
    }
}

pub fn critical(name: &str) -> bool {
    CRITICAL.iter().any(|c| c.eq_ignore_ascii_case(name))
}

/// The service's registry key (its start type lives there: `Start`, `DelayedAutostart`)
pub fn key(name: &str) -> Key {
    Key::new(Hive::Lm, format!(r"SYSTEM\CurrentControlSet\Services\{name}"))
}

struct Sc(SC_HANDLE);

impl Drop for Sc {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn manager() -> Result<Sc, String> {
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE).map(Sc).map_err(|e| e.message()) }
}

fn open(m: &Sc, name: &str, access: u32) -> Result<Sc, String> {
    let w = obui::win::wide(name);
    unsafe { OpenServiceW(m.0, PCWSTR(w.as_ptr()), access).map(Sc).map_err(|e| e.message()) }
}

fn text(p: PWSTR) -> String {
    if p.is_null() { String::new() } else { unsafe { p.to_string() }.unwrap_or_default() }
}

/// A buffer the SCM fills (u64s: the structs inside need pointer alignment)
fn filled(mut f: impl FnMut(Option<&mut [u8]>, &mut u32) -> windows::core::Result<()>) -> Option<Vec<u64>> {
    let mut need = 0u32;
    let _ = f(None, &mut need);
    if need == 0 {
        return None;
    }
    let mut buf = vec![0u64; need as usize / 8 + 1];
    let bytes = unsafe { std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, buf.len() * 8) };
    f(Some(bytes), &mut need).ok()?;
    Some(buf)
}

/// The file behind the service: its ServiceDll when it runs inside svchost
fn program(name: &str, image: &str) -> Option<PathBuf> {
    if image.to_lowercase().contains("svchost.exe") {
        let k = key(name);
        let dll = reg::string(&k.child("Parameters"), "ServiceDll").or_else(|| reg::string(&k, "ServiceDll"));
        return Some(PathBuf::from(crate::cmdline::expand(&dll.unwrap_or_else(|| r"%SystemRoot%\System32\svchost.exe".into()))));
    }
    crate::cmdline::target(image).or_else(|| crate::cmdline::program(image))
}

fn item(m: &Sc, name: &str, state: u32) -> Option<Item> {
    let s = open(m, name, SERVICE_QUERY_CONFIG).ok()?;
    let cfg = filled(|b, n| {
        let len = b.as_ref().map_or(0, |b| b.len() as u32);
        unsafe { QueryServiceConfigW(s.0, b.map(|b| b.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW), len, n) }
    })?;
    let cfg = unsafe { &*(cfg.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
    let config2 = |level| filled(|b, n| unsafe { QueryServiceConfig2W(s.0, level, b, n) });
    let delayed = config2(SERVICE_CONFIG_DELAYED_AUTO_START_INFO).is_some_and(|b| unsafe { (*(b.as_ptr() as *const SERVICE_DELAYED_AUTO_START_INFO)).fDelayedAutostart.as_bool() });
    let desc = config2(SERVICE_CONFIG_DESCRIPTION).map(|b| text(unsafe { (*(b.as_ptr() as *const SERVICE_DESCRIPTIONW)).lpDescription })).unwrap_or_default();
    let start = match cfg.dwStartType {
        SERVICE_AUTO_START if delayed => Start::Delayed,
        SERVICE_AUTO_START => Start::Auto,
        SERVICE_DEMAND_START => Start::Manual,
        SERVICE_DISABLED => Start::Disabled,
        _ => Start::Other,
    };
    let image = text(cfg.lpBinaryPathName);
    let prog = program(name, &image);
    Some(Item {
        name: text(cfg.lpDisplayName),
        publisher: prog.as_deref().filter(|p| p.is_file()).map(crate::startup::publisher).unwrap_or_default(),
        check: prog.as_deref().map_or(Check::Unknown, crate::cmdline::check_path),
        command: image,
        enabled: start != Start::Disabled,
        trigger: 0,
        source: Source::Service(Svc { name: name.to_string(), desc: crate::shellnew::indirect(&desc), start, state, account: text(cfg.lpServiceStartName) }),
    })
}

/// Every Win32 service (drivers are left out)
pub fn list() -> Vec<Item> {
    let Ok(m) = manager() else { return Vec::new() };
    let mut count = 0u32;
    let Some(buf) = filled(|b, n| unsafe { EnumServicesStatusExW(m.0, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_STATE_ALL, b, n, &mut count, None, PCWSTR::null()) }) else { return Vec::new() };
    let all = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize) };
    all.iter().filter_map(|e| item(&m, &text(e.lpServiceName), e.ServiceStatusProcess.dwCurrentState.0)).collect()
}

/// One service as it is now (after a change)
pub fn query(name: &str) -> Option<Item> {
    let m = manager().ok()?;
    let s = open(&m, name, SERVICE_QUERY_STATUS).ok()?;
    let mut st = SERVICE_STATUS::default();
    unsafe { QueryServiceStatus(s.0, &mut st) }.ok()?;
    item(&m, name, st.dwCurrentState.0)
}

/// Is the service running right now?
pub fn running(name: &str) -> bool {
    query(name).is_some_and(|i| matches!(&i.source, Source::Service(s) if s.running()))
}

pub fn set_start(name: &str, start: Start) -> Result<(), String> {
    let ty = match start {
        Start::Auto | Start::Delayed => SERVICE_AUTO_START,
        Start::Manual => SERVICE_DEMAND_START,
        Start::Disabled => SERVICE_DISABLED,
        Start::Other => return Err("unsupported start type".into()),
    };
    let m = manager()?;
    let s = open(&m, name, SERVICE_CHANGE_CONFIG)?;
    let none = PCWSTR::null();
    unsafe {
        ChangeServiceConfigW(s.0, ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE), ty, SERVICE_ERROR(SERVICE_NO_CHANGE), none, none, None, none, none, none, none).map_err(|e| e.message())?;
        if ty == SERVICE_AUTO_START {
            let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: (start == Start::Delayed).into() };
            ChangeServiceConfig2W(s.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, Some(&info as *const _ as *const _)).map_err(|e| e.message())?;
        }
    }
    Ok(())
}

/// Start (run = true) or stop a service and wait until it is there (20 s at most)
pub fn run(name: &str, run: bool) -> Result<(), String> {
    let m = manager()?;
    let s = open(&m, name, SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    let mut st = SERVICE_STATUS::default();
    let r = unsafe { if run { StartServiceW(s.0, None) } else { ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) } };
    if let Err(e) = r {
        let already = if run { ERROR_SERVICE_ALREADY_RUNNING } else { ERROR_SERVICE_NOT_ACTIVE };
        if e.code() != already.to_hresult() {
            return Err(e.message());
        }
    }
    let want = if run { SERVICE_RUNNING } else { SERVICE_STOPPED };
    let t0 = std::time::Instant::now();
    loop {
        unsafe { QueryServiceStatus(s.0, &mut st) }.map_err(|e| e.message())?;
        if st.dwCurrentState == want {
            return Ok(());
        }
        // A stop is only asked for: the service itself reports what happens, and many (Go services among them)
        // stay RUNNING while they wind down and then jump straight to STOPPED. So a stop is waited out; a start
        // that lands anywhere but a pending state has failed
        let pending = !run || matches!(st.dwCurrentState, SERVICE_START_PENDING | SERVICE_STOP_PENDING);
        if !pending || t0.elapsed().as_secs() >= 20 {
            return Err(format!("state {}", st.dwCurrentState.0));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{Action, DeleteMode, Status};

    /// The real list: the event log service is always there, automatic and running
    #[test]
    fn lists_services() {
        let all = list();
        let ev = all.iter().find_map(|i| match &i.source {
            Source::Service(s) if s.name.eq_ignore_ascii_case("EventLog") => Some(s.clone()),
            _ => None,
        });
        let ev = ev.expect("EventLog listed");
        assert_eq!((ev.start, ev.state), (Start::Auto, SERVICE_RUNNING.0));
        assert!(query("EventLog").is_some() && query("NoSuchService_ObCleaner").is_none());
    }

    /// Disabling or stopping a critical service is refused before anything is touched
    #[test]
    fn critical_refused() {
        let acts = [Action::ServiceStart { name: "RpcSs".into(), start: Start::Disabled }, Action::ServiceRun { name: "eventlog".into(), run: false }];
        let rep = crate::exec::run(&acts, DeleteMode::Permanent, false, "test");
        assert!(rep.outcomes.iter().all(|o| o.status == Status::Protected), "{:?}", rep.outcomes);
        if let Some(b) = rep.backup {
            let _ = std::fs::remove_file(b);
        }
    }
}
