//! Probe: what Explorer's "New" submenu really shows, straight from the shell's NewMenu object
//! (CLSID_NewMenu, the same component Explorer uses). cargo run --example newmenu_probe
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, Interface};

const CLSID_NEW_MENU: GUID = GUID::from_u128(0xD969A300_E7FF_11D0_A93B_00A0C90F2719);

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let init: IShellExtInit = CoCreateInstance(&CLSID_NEW_MENU, None, CLSCTX_INPROC_SERVER).expect("NewMenu");
        // any folder will do: the desktop of the current user
        let desk = std::env::var("USERPROFILE").unwrap() + "\\Desktop";
        let w: Vec<u16> = desk.encode_utf16().chain([0]).collect();
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(windows::core::PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).expect("pidl");
        init.Initialize(Some(pidl), None, Default::default()).expect("Initialize");
        let cm: IContextMenu3 = init.cast().expect("IContextMenu3");
        let menu = CreatePopupMenu().unwrap();
        let _ = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
        // the New submenu fills itself on WM_INITMENUPOPUP
        let sub = GetSubMenu(menu, 0);
        let _ = cm.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(sub.0 as usize), LPARAM(0));
        // the rest arrives from a background thread: pump and ask again until the count stops growing
        let mut last = -1;
        for round in 0..30 {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            let _ = cm.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(sub.0 as usize), LPARAM(0));
            let n = GetMenuItemCount(Some(sub));
            println!("round {round}: {n} items");
            if n == last && round > 5 {
                break;
            }
            last = n;
        }
        let n = GetMenuItemCount(Some(sub));
        println!("{n} items:");
        for i in 0..n {
            let mut buf = [0u16; 256];
            let mut mii = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_STRING | MIIM_ID | MIIM_FTYPE | MIIM_DATA, dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()), cch: buf.len() as u32, ..Default::default() };
            let _ = GetMenuItemInfoW(sub, i as u32, true, &mut mii);
            let text = String::from_utf16_lossy(&buf[..mii.cch as usize]);
            // the verb behind the item tells which type it creates
            if mii.wID == 0 {
                println!("  --- separator / {text:?}");
                continue;
            }
            println!("  {:>3} type={:#x} text={text:?}", mii.wID, mii.fType.0);
        }
    }
}
