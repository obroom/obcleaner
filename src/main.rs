#![windows_subsystem = "windows"]
//! ObCleaner: junk cleaner, deep uninstaller, file unlocker and New-menu manager for Windows.
//!
//! Start-up order matters:
//! 1. obunlock's delete-on-reboot helper (`--delete-on-reboot`) runs and exits.
//! 2. An ObCleaner window already open? Hand it the paths (WM_COPYDATA) and exit — no second UAC prompt.
//! 3. Explorer's "Unlock with ObCleaner" starts one process per selected item: the first one gathers
//!    the others' paths for a moment, the rest hand theirs over and exit.
//! 4. Not elevated? Relaunch through UAC with the same work and exit (OBCLEANER_NO_ELEVATE skips this
//!    for tests). Declining UAC simply ends here.

mod app;
mod brand;
mod browser;
mod cmdline;
mod config;
mod ctxmenu;
mod dlg;
mod exec;
mod extensions;
mod i18n;
mod junk;
mod pages;
mod programs;
mod protect;
mod reg;
mod regclean;
mod residue;
mod services;
mod shellnew;
mod startup;
mod uninstall;
mod unlock;

use std::path::PathBuf;

use obui::win::wide;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const LIST_ARG: &str = "--unlock-list";
const CLS_COLLECT: PCWSTR = w!("ObCleanerCollect");

fn main() {
    brand::install_logger();
    if let Some(code) = obunlock::run_reboot_delete_helper() {
        std::process::exit(code);
    }
    let args: Vec<String> = std::env::args().collect();
    let mut paths = unlock::paths_from_args(&args);
    if let Some(i) = args.iter().position(|a| a == LIST_ARG)
        && let Some(file) = args.get(i + 1)
    {
        paths.extend(std::fs::read_to_string(file).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(PathBuf::from));
        let _ = std::fs::remove_file(file);
    }
    // 2. hand over to the open window
    if let Some(w) = find(brand::CLS_MAIN) {
        forward(w, &paths);
        return;
    }
    // 3. Explorer multi-select: gather or hand over
    if args.iter().any(|a| a == unlock::ARG) {
        match gather(paths) {
            Some(all) => paths = all,
            None => return,
        }
    }
    // 4. elevation
    if !obunlock::is_elevated() && std::env::var_os(brand::ENV_NO_ELEVATE).is_none() {
        relaunch_elevated(&paths);
        return;
    }
    app::run(paths);
}

fn find(cls: PCWSTR) -> Option<HWND> {
    unsafe { FindWindowW(cls, None) }.ok().filter(|h| !h.0.is_null())
}

fn send_paths(w: HWND, paths: &[PathBuf]) -> bool {
    let text: String = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
    let data: Vec<u16> = text.encode_utf16().collect();
    let cds = windows::Win32::System::DataExchange::COPYDATASTRUCT { dwData: brand::COPYDATA_ARGS, cbData: (data.len() * 2) as u32, lpData: data.as_ptr() as *mut _ };
    let mut res = 0usize;
    unsafe { SendMessageTimeoutW(w, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG, 5000, Some(&mut res)) }.0 != 0
}

fn forward(w: HWND, paths: &[PathBuf]) {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, Some(&mut pid));
        let _ = AllowSetForegroundWindow(pid);
        if !paths.is_empty() {
            send_paths(w, paths);
        }
        if IsIconic(w).as_bool() {
            let _ = ShowWindow(w, SW_RESTORE);
        }
        let _ = SetForegroundWindow(w);
    }
}

thread_local! {
    static GATHERED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

unsafe extern "system" fn collect_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = unsafe { &*(lp.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT) };
        if cds.dwData == brand::COPYDATA_ARGS && !cds.lpData.is_null() {
            let s = unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) };
            let text = String::from_utf16_lossy(s);
            GATHERED.with(|g| g.borrow_mut().extend(text.split('\n').filter(|l| !l.is_empty()).map(PathBuf::from)));
            return LRESULT(1);
        }
    }
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

/// Some(all paths) = we are the first process and gathered the siblings' paths;
/// None = we handed ours over and should exit
fn gather(mine: Vec<PathBuf>) -> Option<Vec<PathBuf>> {
    use windows::Win32::System::Threading::CreateMutexW;
    let _m = unsafe { CreateMutexW(None, true, w!("Local\\ObCleanerGather")) };
    let first = unsafe { GetLastError() } != ERROR_ALREADY_EXISTS;
    if !first {
        // the gatherer (or, after its UAC prompt, the main window) takes our path
        for _ in 0..600 {
            if let Some(w) = find(CLS_COLLECT).or_else(|| find(brand::CLS_MAIN))
                && send_paths(w, &mine)
            {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        return None;
    }
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(collect_proc), hInstance: hinst, lpszClassName: CLS_COLLECT, ..Default::default() });
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), CLS_COLLECT, None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst), None).ok();
        GATHERED.with(|g| g.borrow_mut().extend(mine));
        // Explorer starts the siblings within a few hundred ms; wait until it has been quiet for a while
        let mut quiet = 0;
        let mut last = 0;
        while quiet < 8 {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
            let n = GATHERED.with(|g| g.borrow().len());
            if n == last { quiet += 1 } else { quiet = 0 }
            last = n;
        }
        if let Some(h) = h {
            let _ = DestroyWindow(h);
        }
    }
    let mut all = GATHERED.with(|g| g.take());
    all.dedup();
    Some(all)
}

fn relaunch_elevated(paths: &[PathBuf]) {
    use windows::Win32::UI::Shell::*;
    let Ok(exe) = std::env::current_exe() else { return };
    let mut params = String::new();
    if !paths.is_empty() {
        let file = std::env::temp_dir().join(format!("obcleaner-unlock-{}.txt", std::process::id()));
        let text: String = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
        if std::fs::write(&file, text).is_ok() {
            params = format!("{LIST_ARG} \"{}\"", file.display());
        }
    }
    let (e, p) = (wide(&exe.display().to_string()), wide(&params));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(e.as_ptr()),
        lpParameters: PCWSTR(p.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // UAC declined (or failed): nothing else to do
    let _ = unsafe { ShellExecuteExW(&mut sei) };
}
