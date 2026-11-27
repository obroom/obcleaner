//! One modal dialog for every "look before it happens" step: summary lines, an optional warning, an
//! optional list of items to untick, text fields, the delete mode, the dry-run switch and "export .reg".
//! Drawn with obui cards like the rest of the window; the list and the text fields are native controls.
//! Also the result window ([`report`]) and the system file / folder pickers.

use std::cell::RefCell;
use std::path::PathBuf;

use obui::card::{self, Fonts, Frame, Pal, rect};
use obui::win::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetActiveWindow, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::exec::{Action, DeleteMode, Report, Status};
use crate::i18n::{fill, t};

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub label: String,
    pub detail: String,
    /// None = no check box
    pub check: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Browse {
    #[default]
    None,
    File,
    Folder,
}

#[derive(Clone, Debug, Default)]
pub struct Field {
    pub label: String,
    pub value: String,
    pub browse: Browse,
}

#[derive(Default)]
pub struct Spec {
    pub title: String,
    pub lines: Vec<String>,
    pub warn: Option<String>,
    pub items: Option<Vec<(String, String, bool)>>,
    /// Items without check boxes (the report)
    pub plain: Option<Vec<Item>>,
    pub fields: Vec<Field>,
    pub mode: Option<DeleteMode>,
    pub dry: Option<bool>,
    /// Offer "Export .reg…" for the registry part of these actions
    pub export: Option<Vec<Action>>,
    pub ok: String,
    /// Only one button (the report)
    pub no_cancel: bool,
    /// Extra button left of OK: copies this text
    pub copy: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Out {
    pub checked: Option<Vec<bool>>,
    pub fields: Vec<String>,
    pub mode: Option<DeleteMode>,
    pub dry: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum A {
    Ok,
    Cancel,
    Mode,
    Dry,
    Export,
    Copy,
    Browse(usize),
    All(bool),
}

struct St {
    hwnd: HWND,
    fonts: Fonts,
    pal: Pal,
    items: Vec<Item>,
    has_checks: bool,
    list: HWND,
    edits: Vec<HWND>,
    fields: Vec<Field>,
    lines: Vec<String>,
    warn: Option<String>,
    mode: Option<DeleteMode>,
    dry: Option<bool>,
    export: Option<Vec<Action>>,
    copy: Option<String>,
    ok: String,
    no_cancel: bool,
    hits: Vec<(RECT, A)>,
    hot: Option<A>,
    down: Option<A>,
    rt: Option<ID2D1DCRenderTarget>,
    result: Option<Out>,
    done: bool,
    /// Header (text part) height, list goes below
    list_rc: RECT,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|s| s.try_borrow_mut().ok().and_then(|mut b| b.as_mut().map(f)))
}

const ID_LIST: i32 = 300;
const ID_EDIT: i32 = 400;

/// Show the dialog; None = cancelled
pub fn show(owner: HWND, spec: &Spec) -> Option<Out> {
    let fonts = Fonts::new();
    let th = fonts.th;
    let (pal, dark) = crate::app::theme();
    let mut items: Vec<Item> = spec.items.as_ref().map(|v| v.iter().map(|(l, d, c)| Item { label: l.clone(), detail: d.clone(), check: Some(*c) }).collect()).unwrap_or_default();
    let has_checks = !items.is_empty();
    if let Some(p) = &spec.plain {
        items = p.clone();
    }
    let has_list = !items.is_empty();
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
        let cls = w!("ObCleanerDlg");
        RegisterClassW(&WNDCLASSW { style: CS_HREDRAW | CS_VREDRAW, lpfnWndProc: Some(proc), hInstance: hinst, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), lpszClassName: cls, ..Default::default() });
        // size: wide enough for a path list; height follows the content
        let w = th * if has_list { 56 } else { 36 };
        let text_h = text_lines_h(&fonts, &spec.lines, w - th * 2) + spec.warn.as_ref().map_or(0, |s| text_lines_h(&fonts, std::slice::from_ref(s), w - th * 4) + th * 2);
        let fields_h = spec.fields.len() as i32 * (th * 3);
        let list_h = if has_list { th * 18 } else { 0 };
        let opts_h = if spec.mode.is_some() || spec.dry.is_some() { th * 2 } else { 0 };
        let h = th * 2 + text_h + fields_h + list_h + opts_h + th * 4;
        let mut r = rect(0, 0, w, h);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | if has_list { WS_THICKFRAME } else { WINDOW_STYLE(0) } | WS_CLIPCHILDREN;
        let _ = AdjustWindowRectEx(&mut r, style, false, WS_EX_DLGMODALFRAME);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let mut or = RECT::default();
        let _ = GetWindowRect(owner, &mut or);
        let x = or.left + (or.right - or.left - ww) / 2;
        let y = or.top + ((or.bottom - or.top - wh) / 2).max(0);
        let Ok(hwnd) = CreateWindowExW(WS_EX_DLGMODALFRAME, cls, &windows::core::HSTRING::from(spec.title.as_str()), style, x, y, ww, wh, Some(owner), None, Some(hinst), None) else {
            return None;
        };
        let mut st = St {
            hwnd,
            fonts,
            pal,
            items,
            has_checks,
            list: HWND::default(),
            edits: Vec::new(),
            fields: spec.fields.clone(),
            lines: spec.lines.clone(),
            warn: spec.warn.clone(),
            mode: spec.mode,
            dry: spec.dry,
            export: spec.export.clone().filter(|a| a.iter().any(Action::is_registry)),
            copy: spec.copy.clone(),
            ok: spec.ok.clone(),
            no_cancel: spec.no_cancel,
            hits: Vec::new(),
            hot: None,
            down: None,
            rt: None,
            result: None,
            done: false,
            list_rc: RECT::default(),
        };
        for (i, f) in spec.fields.iter().enumerate() {
            let e = CreateWindowExW(WS_EX_CLIENTEDGE, w!("EDIT"), &windows::core::HSTRING::from(f.value.as_str()), WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 0, 0, 10, 10, Some(hwnd), Some(HMENU((ID_EDIT + i as i32) as isize as *mut _)), None, None).unwrap_or_default();
            send(e, WM_SETFONT, st.fonts.body.0 as usize, 1);
            st.edits.push(e);
        }
        if has_list {
            let l = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("SysListView32"),
                None,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS | LVS_NOSORTHEADER),
                0,
                0,
                10,
                10,
                Some(hwnd),
                Some(HMENU(ID_LIST as isize as *mut _)),
                None,
                None,
            )
            .unwrap_or_default();
            let ex = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | if has_checks { LVS_EX_CHECKBOXES } else { 0 };
            send(l, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
            send(l, WM_SETFONT, st.fonts.body.0 as usize, 1);
            for (i, (title, cw)) in [(t("dlg.col_item"), th * 30), (t("dlg.col_detail"), th * 22)].into_iter().enumerate() {
                let tw = wide(title);
                let c = LVCOLUMNW { mask: LVCF_TEXT | LVCF_WIDTH, cx: cw, pszText: windows::core::PWSTR(tw.as_ptr() as *mut _), ..Default::default() };
                send(l, LVM_INSERTCOLUMNW, i, &c as *const _ as isize);
            }
            send(l, LVM_SETITEMCOUNT, st.items.len(), 0);
            let hd = HWND(send(l, LVM_GETHEADER, 0, 0) as *mut _);
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(hd, Some(crate::app::header_proc), 1, 0);
            st.list = l;
        }
        crate::app::style_list(st.list, &st.pal, dark);
        ST.with(|s| *s.borrow_mut() = Some(st));
        dress(hwnd, dark, pal.card, pal.fg);
        crate::app::style_list(with(|s| s.list).unwrap_or_default(), &pal, dark);
        layout_children(hwnd);
        let _ = EnableWindow(owner, false);
        let _ = ShowWindow(hwnd, SW_SHOW);
        if let Some(e) = with(|s| s.edits.first().copied()).flatten() {
            let _ = SetFocus(Some(e));
            send(e, EM_SETSEL, 0, -1);
        } else {
            let _ = SetFocus(Some(hwnd));
        }
        let mut msg = MSG::default();
        while !with(|s| s.done).unwrap_or(true) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && (msg.wParam.0 as u16 == 0x1B || msg.wParam.0 as u16 == 0x0D) && (msg.hwnd == hwnd || IsChild(hwnd, msg.hwnd).as_bool()) {
                finish(msg.wParam.0 as u16 == 0x0D);
                continue;
            }
            if IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = EnableWindow(owner, true);
        let _ = SetActiveWindow(owner);
        let _ = DestroyWindow(hwnd);
        ST.with(|s| s.borrow_mut().take()).and_then(|s| s.result)
    }
}

/// Height of wrapped text lines at width w
fn text_lines_h(fonts: &Fonts, lines: &[String], w: i32) -> i32 {
    let mut h = 0;
    unsafe {
        let dc = GetDC(None);
        let old = SelectObject(dc, fonts.body.into());
        for l in lines {
            let mut buf: Vec<u16> = l.encode_utf16().collect();
            let mut r = rect(0, 0, w, 0);
            if buf.is_empty() {
                h += fonts.th;
                continue;
            }
            DrawTextW(dc, &mut buf, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
            h += r.bottom + fonts.th / 4;
        }
        SelectObject(dc, old);
        ReleaseDC(None, dc);
    }
    h
}

fn finish(ok: bool) {
    with(|s| {
        if ok {
            let fields = s.edits.iter().map(|e| window_text(*e)).collect();
            let checked = s.has_checks.then(|| s.items.iter().map(|i| i.check.unwrap_or(false)).collect());
            s.result = Some(Out { checked, fields, mode: s.mode, dry: s.dry });
        }
        s.done = true;
    });
}

pub fn window_text(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) } as usize;
    let mut buf = vec![0u16; n + 1];
    let got = unsafe { GetWindowTextW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..got])
}

/// Geometry shared by layout and child placement: (y of fields, y of list, y of options, y of buttons)
fn geometry(s: &St, cw: i32, ch: i32) -> (i32, i32, i32, i32) {
    let th = s.fonts.th;
    let mut y = th;
    y += text_lines_h(&s.fonts, &s.lines, cw - th * 2);
    if let Some(wn) = &s.warn {
        y += th / 2 + text_lines_h(&s.fonts, std::slice::from_ref(wn), cw - th * 4) + th * 3 / 2;
    }
    let fields_y = y;
    y += s.fields.len() as i32 * th * 3;
    let list_y = y + if s.has_checks { th * 2 } else { 0 };
    let buttons_y = ch - th * 3;
    let opts_y = if s.mode.is_some() || s.dry.is_some() { buttons_y - th * 2 } else { buttons_y };
    let _ = cw;
    (fields_y, list_y, opts_y, buttons_y)
}

fn layout_children(hwnd: HWND) {
    let rc = client_rect(hwnd);
    with(|s| {
        let th = s.fonts.th;
        let (fy, ly, oy, _) = geometry(s, rc.right, rc.bottom);
        for (i, e) in s.edits.iter().enumerate() {
            let y = fy + i as i32 * th * 3 + th * 6 / 5;
            let right = if s.fields[i].browse == Browse::None { rc.right - th } else { rc.right - th * 7 };
            move_window(*e, th, y, right - th, th * 3 / 2);
        }
        if !s.list.0.is_null() {
            s.list_rc = rect(th, ly, rc.right - th, oy - th / 2);
            move_window(s.list, th + 1, ly + 1, rc.right - th * 2 - 2, oy - th / 2 - ly - 2);
        }
    });
}

fn layout(s: &St, cw: i32, ch: i32) -> Frame<A> {
    let (pal, fonts) = (&s.pal, &s.fonts);
    let th = fonts.th;
    let mut f = Frame::new(s.hot, s.down);
    let (fy, ly, oy, by) = geometry(s, cw, ch);
    let mut y = th;
    for l in &s.lines {
        let h = text_lines_h(fonts, std::slice::from_ref(l), cw - th * 2);
        f.text(rect(th, y, cw - th, y + h), l, fonts.body, pal.fg, card::WRAP);
        y += h;
    }
    if let Some(wn) = &s.warn {
        y += th / 2;
        let h = text_lines_h(fonts, std::slice::from_ref(wn), cw - th * 4);
        let box_rc = rect(th, y, cw - th, y + h + th);
        let red = COLORREF(0x002B39C4); // #C4392B
        f.rbox(box_rc, th as f32 * 0.3, Some(blend(red, pal.card, if pal.is_dark() { 0.75 } else { 0.88 })), Some(blend(red, pal.card, 0.5)));
        f.glyph(rect(box_rc.left, box_rc.top, box_rc.left + th * 2, box_rc.top + th * 3 / 2), 0xE7BA, fonts.icon, red);
        f.text(rect(th * 3, y + th / 2, cw - th * 2, y + th / 2 + h), wn, fonts.body, pal.fg, card::WRAP);
    }
    for (i, fl) in s.fields.iter().enumerate() {
        let y = fy + i as i32 * th * 3;
        f.text(rect(th, y, cw - th, y + th * 6 / 5), &fl.label, fonts.body, pal.fg, card::LEFT_MID);
        if fl.browse != Browse::None {
            let b = rect(cw - th * 6, y + th * 6 / 5, cw - th, y + th * 6 / 5 + th * 3 / 2);
            card::button(&mut f, pal, fonts, b, t("common.browse"), A::Browse(i), false, true);
        }
    }
    if !s.list.0.is_null() {
        if s.has_checks {
            let n = s.items.iter().filter(|i| i.check == Some(true)).count();
            f.text(rect(th, ly - th * 2, cw - th, ly - th / 2), &fill(t("dlg.checked_n"), &[("n", &n.to_string()), ("total", &s.items.len().to_string())]), fonts.body, pal.dim, card::LEFT_MID);
            let mut x = cw - th;
            for (label, a) in [(t("dlg.none"), A::All(false)), (t("dlg.all"), A::All(true))] {
                let w = card::button_w(fonts, label);
                card::button(&mut f, pal, fonts, rect(x - w, ly - th * 2, x, ly - th / 2), label, a, false, true);
                x -= w + th / 2;
            }
        }
        f.rbox(s.list_rc, 2.0, Some(pal.card), Some(pal.line));
    }
    // options: delete mode, dry run
    let mut x = th;
    let rh = th * 8 / 5;
    if let Some(m) = s.mode {
        let label = format!("{}{}", t("dlg.mode"), crate::pages::mode_text(m));
        let w = text_width(fonts.body, &label) + th * 3;
        let b = rect(x, oy, x + w, oy + rh);
        card::field(&mut f, pal, th, b, A::Mode);
        f.text(rect(b.left + th / 2, b.top, b.right - th * 3 / 2, b.bottom), &label, fonts.body, pal.fg, card::LEFT_MID);
        f.glyph(rect(b.right - th * 3 / 2, b.top, b.right - th / 4, b.bottom), 0xE70D, fonts.icon_small, pal.dim);
        x = b.right + th;
    }
    if let Some(d) = s.dry {
        let cb = card::checkbox(&mut f, pal, fonts, x, oy + rh / 2, d, A::Dry);
        let label = t("dlg.dry");
        let lw = text_width(fonts.body, label);
        f.text(rect(cb.right + th / 2, oy, cb.right + th / 2 + lw + 2, oy + rh), label, fonts.body, pal.fg, card::LEFT_MID);
        f.hit(rect(x, oy, cb.right + th / 2 + lw, oy + rh), A::Dry);
    }
    // buttons: [export .reg] [copy] ... [OK] [Cancel]
    let bh = th * 8 / 5;
    let mut lx = th;
    if s.export.is_some() {
        let l = t("dlg.export_reg");
        let w = card::button_w(fonts, l);
        card::button(&mut f, pal, fonts, rect(lx, by, lx + w, by + bh), l, A::Export, false, true);
        lx += w + th / 2;
    }
    if s.copy.is_some() {
        let l = t("dlg.copy");
        let w = card::button_w(fonts, l);
        card::button(&mut f, pal, fonts, rect(lx, by, lx + w, by + bh), l, A::Copy, false, true);
    }
    let mut rx = cw - th;
    if !s.no_cancel {
        let l = t("common.cancel");
        let w = card::button_w(fonts, l).max(th * 6);
        card::button(&mut f, pal, fonts, rect(rx - w, by, rx, by + bh), l, A::Cancel, false, true);
        rx -= w + th / 2;
    }
    let w = card::button_w(fonts, &s.ok).max(th * 6);
    card::button(&mut f, pal, fonts, rect(rx - w, by, rx, by + bh), &s.ok, A::Ok, true, true);
    f
}

fn activate(hwnd: HWND, a: A) {
    match a {
        A::Ok => finish(true),
        A::Cancel => finish(false),
        A::Dry => {
            with(|s| s.dry = s.dry.map(|d| !d));
        }
        A::All(on) => {
            with(|s| {
                for i in &mut s.items {
                    i.check = Some(on);
                }
                invalidate(s.list);
            });
        }
        A::Mode => {
            let Some((at, cur)) = with(|s| (s.hits.iter().find(|(_, x)| *x == A::Mode).map(|(r, _)| *r), s.mode)) else { return };
            let Some(at) = at else { return };
            let items = [(1, crate::pages::mode_text(DeleteMode::Recycle), true), (2, crate::pages::mode_text(DeleteMode::Permanent), true)];
            let checked = if cur == Some(DeleteMode::Permanent) { 2 } else { 1 };
            match card::popup_menu(hwnd, card::to_screen(hwnd, at), false, &items, checked) {
                1 => {
                    with(|s| s.mode = Some(DeleteMode::Recycle));
                }
                2 => {
                    with(|s| s.mode = Some(DeleteMode::Permanent));
                }
                _ => {}
            }
        }
        A::Export => {
            let Some(acts) = with(|s| s.export.clone()).flatten() else { return };
            if let Some(p) = save_file(hwnd, &format!("ObCleaner-{}.reg", crate::brand::stamp()), "reg")
                && let Some(text) = crate::exec::backup_text(&acts)
            {
                let ok = crate::reg::write_file(&p, &text).is_ok();
                let msg = if ok { fill(t("dlg.exported"), &[("path", &p.display().to_string())]) } else { t("dlg.export_failed").to_string() };
                unsafe { obui::taskdlg::msgbox(Some(hwnd), &windows::core::HSTRING::from(msg), &windows::core::HSTRING::from(crate::brand::DISPLAY), MB_OK) };
            }
        }
        A::Copy => {
            if let Some(text) = with(|s| s.copy.clone()).flatten() {
                set_clipboard(hwnd, &text);
            }
        }
        A::Browse(i) => {
            let Some((e, kind)) = with(|s| (s.edits[i], s.fields[i].browse)) else { return };
            let p = if kind == Browse::Folder { pick_folder(hwnd) } else { open_file(hwnd) };
            if let Some(p) = p {
                unsafe {
                    let _ = SetWindowTextW(e, &windows::core::HSTRING::from(p.display().to_string()));
                }
            }
        }
    }
    invalidate(hwnd);
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (loword(lp.0), hiword(lp.0));
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let rc = client_rect(hwnd);
            if let Some((fr, bg)) = with(|s| (layout(s, rc.right, rc.bottom), s.pal.win)) {
                let mut rt = with(|s| s.rt.take()).flatten();
                card::render(hdc, &rc, &fr.ops, bg, &mut rt);
                with(|s| {
                    s.rt = rt;
                    s.hits = fr.hits;
                });
            }
            let _ = unsafe { EndPaint(hwnd, &ps) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            layout_children(hwnd);
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let (fg, bg) = with(|s| (s.pal.fg, s.pal.field)).unwrap_or_default();
            unsafe {
                SetTextColor(HDC(wp.0 as *mut _), fg);
                SetBkColor(HDC(wp.0 as *mut _), bg);
            }
            LRESULT(ctl_brush(bg).0 as isize)
        }
        WM_MOUSEMOVE => {
            let a = with(|s| card::hit_at(&s.hits, x, y)).flatten();
            if with(|s| std::mem::replace(&mut s.hot, a) != a).unwrap_or(false) {
                let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme) };
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|s| s.hot = None);
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            with(|s| s.down = card::hit_at(&s.hits, x, y));
            unsafe { SetCapture(hwnd) };
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = unsafe { ReleaseCapture() };
            let down = with(|s| s.down.take()).flatten();
            let now = with(|s| card::hit_at(&s.hits, x, y)).flatten();
            invalidate(hwnd);
            if let Some(a) = down
                && now == Some(a)
            {
                activate(hwnd, a);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match loword(wp.0 as isize) {
                1 => finish(true),
                2 => finish(false),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            finish(false);
            LRESULT(0)
        }
        WM_NOTIFY => {
            let hdr = unsafe { &*(lp.0 as *const NMHDR) };
            if hdr.idFrom as i32 == ID_LIST {
                list_notify(hdr, lp);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn list_notify(hdr: &NMHDR, lp: LPARAM) {
    match hdr.code {
        LVN_GETDISPINFOW => {
            let di = unsafe { &mut *(lp.0 as *mut NMLVDISPINFOW) };
            let row = di.item.iItem as usize;
            with(|s| {
                let Some(it) = s.items.get(row) else { return };
                if di.item.mask & LVIF_TEXT != LIST_VIEW_ITEM_FLAGS(0) {
                    let text = if di.item.iSubItem == 0 { &it.label } else { &it.detail };
                    let w: Vec<u16> = text.encode_utf16().collect();
                    copy_text(di.item.pszText.0, di.item.cchTextMax, &w);
                }
                if let Some(c) = it.check {
                    di.item.mask |= LVIF_STATE;
                    di.item.stateMask = LVIS_STATEIMAGEMASK;
                    di.item.state = LIST_VIEW_ITEM_STATE_FLAGS(if c { 2 } else { 1 } << 12);
                }
            });
        }
        NM_CLICK => {
            let ia = unsafe { &*(lp.0 as *const NMITEMACTIVATE) };
            let mut ht = LVHITTESTINFO { pt: ia.ptAction, ..Default::default() };
            send(hdr.hwndFrom, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
            if ht.flags & LVHT_ONITEMSTATEICON != LVHITTESTINFO_FLAGS(0) && ht.iItem >= 0 {
                toggle_rows(hdr.hwndFrom, &[ht.iItem as usize]);
            }
        }
        LVN_KEYDOWN => {
            let kd = unsafe { &*(lp.0 as *const NMLVKEYDOWN) };
            if kd.wVKey == 0x20 {
                let rows = selected_rows(hdr.hwndFrom);
                toggle_rows(hdr.hwndFrom, &rows);
            }
        }
        _ => {}
    }
}

/// Rows selected in a ListView
pub fn selected_rows(list: HWND) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = -1isize;
    loop {
        i = send(list, LVM_GETNEXTITEM, i as usize, LVNI_SELECTED as isize);
        if i < 0 {
            break;
        }
        out.push(i as usize);
    }
    out
}

fn toggle_rows(list: HWND, rows: &[usize]) {
    with(|s| {
        let to = !rows.first().and_then(|r| s.items.get(*r)).and_then(|i| i.check).unwrap_or(true);
        for r in rows {
            if let Some(it) = s.items.get_mut(*r) {
                it.check = Some(to);
            }
        }
    });
    invalidate(list);
    if let Some(h) = with(|s| s.hwnd) {
        invalidate(h);
    }
}

/// The result of a run: counts, the backup file, and the lines that did not simply succeed
pub fn report(owner: HWND, rep: &Report) {
    let mut lines = vec![fill(
        t(if rep.dry { "dlg.report_dry" } else { "dlg.report" }),
        &[
            ("done", &rep.count(Status::Done).to_string()),
            ("dry", &rep.count(Status::Dry).to_string()),
            ("failed", &rep.count(Status::Failed).to_string()),
            ("protected", &rep.count(Status::Protected).to_string()),
            ("freed", &crate::junk::size_text(rep.freed)),
        ],
    )];
    if let Some(b) = &rep.backup {
        lines.push(fill(t("dlg.backup_at"), &[("path", &b.display().to_string())]));
    }
    let shown: Vec<Item> = rep
        .outcomes
        .iter()
        .filter(|o| rep.dry || o.status != Status::Done)
        .map(|o| {
            let tag = match o.status {
                Status::Done => t("dlg.st_done"),
                Status::Failed => t("dlg.st_failed"),
                Status::Protected => t("dlg.st_protected"),
                Status::Dry => t("dlg.st_dry"),
            };
            Item { label: o.what.clone(), detail: if o.err.is_empty() { tag.to_string() } else { format!("{tag}: {}", o.err) }, check: None }
        })
        .collect();
    let spec = Spec {
        title: t(if rep.dry { "dlg.title_dry" } else { "dlg.title_done" }).to_string(),
        lines,
        plain: (!shown.is_empty()).then_some(shown),
        ok: t("common.close").to_string(),
        no_cancel: true,
        copy: Some(rep.text()),
        ..Default::default()
    };
    show(owner, &spec);
}

/// A simple question with OK / Cancel
pub fn ask(owner: HWND, title: &str, text: &str, warn: Option<String>, ok: &str) -> bool {
    show(owner, &Spec { title: title.into(), lines: vec![text.into()], warn, ok: ok.into(), ..Default::default() }).is_some()
}

/// A message with only a Close button
pub fn note(owner: HWND, title: &str, text: &str) {
    show(owner, &Spec { title: title.into(), lines: vec![text.into()], ok: t("common.close").into(), no_cancel: true, ..Default::default() });
}

pub fn set_clipboard(hwnd: HWND, text: &str) {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    let w: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(13 /* CF_UNICODETEXT */, Some(HANDLE(h.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

// ───────────── system pickers ─────────────

fn dialog_path(dlg: &windows::Win32::UI::Shell::IFileDialog, owner: HWND) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::*;
    unsafe {
        dlg.Show(Some(owner)).ok()?;
        let item = dlg.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

pub fn pick_folder(owner: HWND) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::core::Interface;
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dialog_path(&dlg.cast().ok()?, owner)
    }
}

pub fn open_file(owner: HWND) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::core::Interface;
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
        dialog_path(&dlg.cast().ok()?, owner)
    }
}

/// Several files or folders at once (the unlock page)
pub fn open_files(owner: HWND, folders: bool) -> Vec<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    let mut out = Vec::new();
    unsafe {
        let Ok(dlg): windows::core::Result<IFileOpenDialog> = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return out };
        let Ok(opts) = dlg.GetOptions() else { return out };
        let extra = if folders { FOS_PICKFOLDERS } else { FOS_FILEMUSTEXIST };
        if dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT | extra).is_err() || dlg.Show(Some(owner)).is_err() {
            return out;
        }
        let Ok(items) = dlg.GetResults() else { return out };
        for i in 0..items.GetCount().unwrap_or(0) {
            if let Ok(it) = items.GetItemAt(i)
                && let Ok(p) = it.GetDisplayName(SIGDN_FILESYSPATH)
            {
                if let Ok(s) = p.to_string() {
                    out.push(PathBuf::from(s));
                }
                CoTaskMemFree(Some(p.0 as *const _));
            }
        }
    }
    out
}

/// Save dialog with a suggested name; ext = default extension without the dot
pub fn save_file(owner: HWND, name: &str, ext: &str) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::core::Interface;
    unsafe {
        let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let n = wide(name);
        let e = wide(ext);
        let _ = dlg.SetFileName(PCWSTR(n.as_ptr()));
        let _ = dlg.SetDefaultExtension(PCWSTR(e.as_ptr()));
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT).ok()?;
        dialog_path(&dlg.cast().ok()?, owner)
    }
}
