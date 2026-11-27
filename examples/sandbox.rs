//! GUI check on an isolated desktop: nothing appears on the user's screen and no input reaches it.
//! Adapted from ObCommander's examples/gui_sandbox.rs.
//!
//! The exe is copied to a temp folder (config, backups and logs land there, never next to the real exe)
//! and started unelevated (OBCLEANER_NO_ELEVATE=1) on the given page (OBCLEANER_PAGE).
//!
//!   cargo run --example sandbox -- --out <dir> [--dark] [--wait 3000] [--page N]... [--click x,y]... [--dblclick x,y]... [--type x,y,text]... [--size w,h] [--wheel n]...
//!
//! One screenshot per page: <out>/page<N>.png. --click / --dblclick post a left click to whatever sits at that
//! point of the main window (client coordinates; a list row too) after the wait; any ObCleaner dialog that is
//! open afterwards is shot as <out>/page<N>-dlg.png.
#![allow(unused)]

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, PWSTR};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Found(Vec<HWND>);

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> BOOL {
    unsafe { (*(lp.0 as *mut Found)).0.push(h) };
    true.into()
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn find(desk: HDESK, cls: &str, ms: u64) -> Option<HWND> {
    let t0 = std::time::Instant::now();
    loop {
        let mut f = Found(Vec::new());
        unsafe {
            let _ = EnumDesktopWindows(Some(desk), Some(collect), LPARAM(&mut f as *mut _ as isize));
        }
        if let Some(h) = f.0.into_iter().find(|&h| class_of(h) == cls && unsafe { IsWindowVisible(h).as_bool() }) {
            return Some(h);
        }
        if t0.elapsed().as_millis() as u64 > ms {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Window picture → PNG (PW_RENDERFULLCONTENT works on another desktop too); nc = with title bar
fn shoot(hwnd: HWND, out: &Path, nc: bool) -> Result<(), String> {
    unsafe {
        let mut rc = RECT::default();
        GetWindowRect(hwnd, &mut rc).map_err(|e| e.to_string())?;
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = PrintWindow(hwnd, mem, PRINT_WINDOW_FLAGS(if nc { 2 } else { 3 })).as_bool();
        let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let got = GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if !ok || got == 0 {
            return Err("PrintWindow failed".into());
        }
        for p in px.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        write_png(out, w as u32, h as u32, &px).map_err(|e| e.to_string())
    }
}

fn write_png(path: &Path, w: u32, h: u32, bgra: &[u8]) -> windows::core::Result<()> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let wp = wide(&path.to_string_lossy());
        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(PCWSTR(wp.as_ptr()), 0x40000000)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame: Option<IWICBitmapFrameEncode> = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.unwrap();
        frame.Initialize(None)?;
        frame.SetSize(w, h)?;
        let mut fmt = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WritePixels(h, w * 4, bgra)?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

fn main() {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut out, mut dark, mut wait, mut pages, mut clicks, mut size) = (PathBuf::from("."), false, 3000u64, Vec::new(), Vec::new(), None);
    let mut unlock: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = PathBuf::from(it.next().unwrap()),
            "--dark" => dark = true,
            "--wait" => wait = it.next().unwrap().parse().unwrap(),
            "--page" => pages.push(it.next().unwrap().parse::<usize>().unwrap()),
            "--click" => clicks.push(it.next().unwrap().clone()),
            "--dblclick" => clicks.push(format!("D{}", it.next().unwrap())),
            "--type" => clicks.push(format!("T{}", it.next().unwrap())),
            "--move" => clicks.push(format!("m{}", it.next().unwrap())),
            "--maximize" => clicks.push("max".into()),
            "--restore" => clicks.push("restore".into()),
            "--drag" => clicks.push(format!("d{}", it.next().unwrap())),
            "--size" => size = it.next().cloned(),
            "--wheel" => clicks.push(format!("w{}", it.next().unwrap())),
            "--unlock" => unlock.push(it.next().unwrap().clone()),
            _ => {}
        }
    }
    if pages.is_empty() {
        pages = (0..7).collect();
    }
    std::fs::create_dir_all(&out).unwrap();
    let src = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("obcleaner.exe");
    let stage = std::env::temp_dir().join(format!("obcleaner-sandbox-{}", std::process::id()));
    std::fs::create_dir_all(&stage).unwrap();
    let exe = stage.join("obcleaner.exe");
    std::fs::copy(&src, &exe).expect("cargo build first");
    let mut cfg = format!("theme = \"{}\"\n", if dark { "dark" } else { "light" });
    if let Some(s) = &size {
        let (w, h) = s.split_once(',').unwrap();
        cfg.push_str(&format!("width = {w}\nheight = {h}\n"));
    }
    std::fs::write(stage.join("config.toml"), cfg).unwrap();
    unsafe {
        std::env::set_var("OBCLEANER_NO_ELEVATE", "1");
        if std::env::args().any(|a| a == "--demo-review") {
            std::env::set_var("OBCLEANER_DEMO", "review");
        }
        if std::env::args().any(|a| a == "--demo-lang") {
            std::env::set_var("OBCLEANER_DEMO", "lang");
        }
        let name = wide("obcleaner-sandbox");
        let desk = CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None).expect("CreateDesktopW");
        // --unlock: like Explorer's multi-select, one process per path, started back to back
        if !unlock.is_empty() {
            let mut procs = Vec::new();
            for u in &unlock {
                let mut dn = wide("obcleaner-sandbox");
                let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(dn.as_mut_ptr()), ..Default::default() };
                let mut pi = PROCESS_INFORMATION::default();
                let mut cl = wide(&format!("\"{}\" --unlock \"{u}\"", exe.display()));
                if CreateProcessW(None, Some(PWSTR(cl.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, None, &si, &mut pi).is_ok() {
                    procs.push(pi);
                }
            }
            if let Some(h) = find(desk, "ObCleanerMain", 15_000) {
                std::thread::sleep(std::time::Duration::from_millis(wait));
                let mut f = Found(Vec::new());
                let _ = EnumDesktopWindows(Some(desk), Some(collect), LPARAM(&mut f as *mut _ as isize));
                let mains = f.0.iter().filter(|&&w| class_of(w) == "ObCleanerMain").count();
                let alive = procs.iter().filter(|pi| WaitForSingleObject(pi.hProcess, 0) == WAIT_TIMEOUT).count();
                println!("main windows: {mains}, processes still running: {alive} of {}", procs.len());
                let f = out.join("unlock.png");
                if shoot(h, &f, true).is_ok() {
                    println!("unlock -> {}", f.display());
                }
            } else {
                println!("no main window");
            }
            for pi in procs {
                let _ = TerminateProcess(pi.hProcess, 0);
                let _ = CloseHandle(pi.hProcess);
                let _ = CloseHandle(pi.hThread);
            }
            pages.clear();
        }
        for &p in &pages {
            std::env::set_var("OBCLEANER_PAGE", p.to_string());
            let mut dn = wide("obcleaner-sandbox");
            let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(dn.as_mut_ptr()), ..Default::default() };
            let mut pi = PROCESS_INFORMATION::default();
            let mut cl = wide(&format!("\"{}\"", exe.display()));
            if CreateProcessW(None, Some(PWSTR(cl.as_mut_ptr())), None, None, false, PROCESS_CREATION_FLAGS(0), None, None, &si, &mut pi).is_err() {
                eprintln!("CreateProcessW failed");
                continue;
            }
            match find(desk, "ObCleanerMain", 10_000) {
                Some(h) => {
                    std::thread::sleep(std::time::Duration::from_millis(wait));
                    for c in &clicks {
                        if c == "max" || c == "restore" {
                            let _ = ShowWindow(h, if c == "max" { SW_MAXIMIZE } else { SW_RESTORE });
                            std::thread::sleep(std::time::Duration::from_millis(wait));
                            continue;
                        }
                        // "w n" = n wheel notches to the main window (negative = down)
                        if let Some(n) = c.strip_prefix('w') {
                            let n: i32 = n.parse().unwrap();
                            let _ = PostMessageW(Some(h), WM_MOUSEWHEEL, WPARAM(((n * WHEEL_DELTA as i32) as u16 as usize) << 16), LPARAM(0));
                            std::thread::sleep(std::time::Duration::from_millis(wait));
                            continue;
                        }
                        // "d x0,y,x1" = press at (x0, y), move to x1, release
                        if let Some(r) = c.strip_prefix('d') {
                            let v: Vec<i32> = r.split(',').map(|n| n.parse().unwrap()).collect();
                            let lp = |x: i32| LPARAM(((v[1] << 16) | (x & 0xFFFF)) as isize);
                            let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), lp(v[0]));
                            let _ = PostMessageW(Some(h), WM_LBUTTONDOWN, WPARAM(1), lp(v[0]));
                            for step in 1..=10 {
                                let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(1), lp(v[0] + (v[2] - v[0]) * step / 10));
                            }
                            let _ = PostMessageW(Some(h), WM_LBUTTONUP, WPARAM(0), lp(v[2]));
                            std::thread::sleep(std::time::Duration::from_millis(wait));
                            continue;
                        }
                        // "T x,y,text" = type text into the control at that point (one WM_CHAR per character)
                        if let Some(r) = c.strip_prefix('T') {
                            let mut parts = r.splitn(3, ',');
                            let pt = POINT { x: parts.next().unwrap().parse().unwrap(), y: parts.next().unwrap().parse().unwrap() };
                            let to = ChildWindowFromPointEx(h, pt, CWP_SKIPINVISIBLE);
                            for ch in parts.next().unwrap_or("").encode_utf16() {
                                let _ = PostMessageW(Some(to), WM_CHAR, WPARAM(ch as usize), LPARAM(1));
                            }
                            std::thread::sleep(std::time::Duration::from_millis(wait));
                            continue;
                        }
                        // "m x,y" = only move there (hover), "D x,y" = double-click, else click
                        let (hover, dbl, c) = match (c.strip_prefix('m'), c.strip_prefix('D')) {
                            (Some(r), _) => (true, false, r),
                            (_, Some(r)) => (false, true, r),
                            _ => (false, false, c.as_str()),
                        };
                        let (x, y) = c.split_once(',').unwrap();
                        let mut pt = POINT { x: x.parse().unwrap(), y: y.parse().unwrap() };
                        let lp = |pt: POINT| LPARAM(((pt.y << 16) | (pt.x & 0xFFFF)) as isize);
                        let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), lp(pt));
                        if !hover {
                            // a click goes to the innermost control at that point (list, edit, the ✕ inside
                            // the search box), in its coordinates
                            let mut to = h;
                            loop {
                                let inner = ChildWindowFromPointEx(to, pt, CWP_SKIPINVISIBLE);
                                if inner.0.is_null() || inner == to {
                                    break;
                                }
                                MapWindowPoints(Some(to), Some(inner), std::slice::from_mut(&mut pt));
                                to = inner;
                            }
                            let _ = PostMessageW(Some(to), WM_LBUTTONDOWN, WPARAM(1), lp(pt));
                            let _ = PostMessageW(Some(to), WM_LBUTTONUP, WPARAM(0), lp(pt));
                            if dbl {
                                let _ = PostMessageW(Some(to), WM_LBUTTONDBLCLK, WPARAM(1), lp(pt));
                                let _ = PostMessageW(Some(to), WM_LBUTTONUP, WPARAM(0), lp(pt));
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(wait));
                    }
                    let f = out.join(format!("page{p}.png"));
                    match shoot(h, &f, true) {
                        Ok(()) => println!("page {p} -> {}", f.display()),
                        Err(e) => println!("page {p}: {e}"),
                    }
                    if let Some(d) = find(desk, "ObCleanerDlg", 300).or_else(|| find(desk, "#32770", 300)) {
                        let f = out.join(format!("page{p}-dlg.png"));
                        if shoot(d, &f, true).is_ok() {
                            println!("dialog -> {}", f.display());
                        }
                    }
                }
                None => println!("page {p}: window did not appear"),
            }
            let _ = TerminateProcess(pi.hProcess, 0);
            let _ = WaitForSingleObject(pi.hProcess, 3000);
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(pi.hThread);
        }
        let _ = CloseDesktop(desk);
    }
    // keep the log (debug builds write it next to the exe)
    let _ = std::fs::copy(stage.join("obcleaner.log"), out.join("obcleaner.log"));
    let _ = std::fs::remove_dir_all(&stage);
}
