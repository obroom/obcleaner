//! Probe: the classic right-click menu Explorer builds for a path ("Show more options"), straight from the
//! shell, top-level texts only. Checks the switch-off rules in src/ctxmenu.rs against the real thing.
//!   cargo run --example ctxmenu_probe -- <path>
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn main() {
    let path = std::env::args().nth(1).expect("usage: ctxmenu_probe <path>");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let w: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(windows::core::PCWSTR(w.as_ptr()), None, &mut pidl, 0, None).expect("pidl");
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        let folder: IShellFolder = SHBindToParent(pidl, Some(&mut child)).expect("parent");
        let cm: IContextMenu = folder.GetUIObjectOf(HWND::default(), &[child as *const _], None).expect("menu");
        let menu = CreatePopupMenu().expect("popup");
        cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).ok().expect("query");
        for i in 0..GetMenuItemCount(Some(menu)).max(0) {
            let mut buf = [0u16; 256];
            let mut mii = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_STRING | MIIM_FTYPE, dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()), cch: buf.len() as u32, ..Default::default() };
            if GetMenuItemInfoW(menu, i as u32, true, &mut mii).is_ok() && mii.fType.0 & MFT_SEPARATOR.0 == 0 {
                println!("{}", String::from_utf16_lossy(&buf[..mii.cch as usize]));
            }
        }
        let _ = DestroyMenu(menu);
        CoTaskMemFree(Some(pidl as *const _));
    }
}
