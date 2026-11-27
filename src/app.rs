//! The main window: ObCommander's settings look (obui cards) — navigation on the left, the page on the
//! right: title, description, header controls, then up to two virtual ListViews and a status line.
//!
//! State lives in two thread-locals: the window (`ST`) and the pages (`PAGES`). Page code returns
//! effects instead of touching the window; [`apply`] runs them once nothing is borrowed.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use obui::card::{self, Fonts, Frame, Pal, rect};
use obui::win::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::i18n::t;
use crate::pages::{self, Act, Branch, Ctx, Done, Fx, Page, Pages, Tone, Ui, Which};

pub const WM_APP_DONE: u32 = WM_APP + 1;
const ID_SIDE: i32 = 100;
const ID_MAIN: i32 = 101;
const ID_SEARCH: i32 = 102;
/// Accent: ObCommander's green (#2B983C)
const ACCENT: COLORREF = COLORREF(0x003C982B);
/// Turns the busy spinner in the status line while tasks run
const SPIN_TIMER: usize = 7;

struct St {
    hwnd: HWND,
    fonts: Fonts,
    pal: Pal,
    dark: bool,
    page: usize,
    shown: [bool; pages::COUNT],
    side: HWND,
    main: HWND,
    search: HWND,
    side_rc: Option<RECT>,
    main_rc: Option<RECT>,
    search_rc: Option<RECT>,
    hits: Vec<(RECT, Act)>,
    hot: Option<Act>,
    down: Option<Act>,
    tracking: bool,
    rt: Option<ID2D1DCRenderTarget>,
    /// Finished tasks, with the page that started them
    tx: Sender<(usize, Done)>,
    rx: Receiver<(usize, Done)>,
    /// Tasks still running, per page that started them (the spinner shows while the page on screen has any)
    busy: [u32; pages::COUNT],
    /// Spinner phase
    spin: u32,
    /// Columns currently installed: (page, which)
    cols_of: [Option<usize>; 2],
    /// Side-list width per page set by dragging the gap (pixels; 0 = the page's default)
    side_w: [i32; pages::COUNT],
    /// The gap between the two lists (drag handle) and an ongoing drag: (mouse x at start, width at start)
    split: Option<RECT>,
    split_drag: Option<(i32, i32)>,
    /// A page without lists (Settings) scrolls with the wheel: how far, and how tall its content is
    scroll: i32,
    content_h: i32,
}

thread_local! {
    static ST: RefCell<Option<St>> = const { RefCell::new(None) };
    static PAGES: RefCell<Option<Pages>> = const { RefCell::new(None) };
    static THEME: std::cell::Cell<Option<(Pal, bool)>> = const { std::cell::Cell::new(None) };
    /// The page on screen, readable while `ST` is borrowed: ListViews call back synchronously when they are
    /// moved / resized / restyled, and a callback that found `ST` busy used to fall back to page 0 and paint
    /// blank rows (1506 such callbacks on one maximize + restore)
    static CUR_PAGE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Bold font for heading rows in the lists (custom draw can't borrow `ST`)
    static BOLD: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// Icon font for the fold buttons of tree lists
    static ICON_FONT: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

fn with<R>(f: impl FnOnce(&mut St) -> R) -> Option<R> {
    ST.with(|s| s.try_borrow_mut().ok().and_then(|mut b| b.as_mut().map(f)))
}

fn hwnd() -> HWND {
    with(|s| s.hwnd).unwrap_or_default()
}

/// Is Windows in dark app mode?
fn system_dark() -> bool {
    let k = crate::reg::Key::new(crate::reg::Hive::Cu, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    crate::reg::dword(&k, "AppsUseLightTheme") == Some(0)
}

fn compute_theme() -> (Pal, bool) {
    let dark = match crate::config::load().theme.as_str() {
        "dark" => true,
        "light" => false,
        _ => system_dark(),
    };
    (Pal::system(dark, ACCENT), dark)
}

/// Current colours (dialogs use the same)
pub fn theme() -> (Pal, bool) {
    THEME.get().unwrap_or_else(|| {
        let t = compute_theme();
        THEME.set(Some(t));
        t
    })
}

/// ListView colours for the theme (card background so it sits in a card)
pub fn style_list(list: HWND, pal: &Pal, dark: bool) {
    if list.0.is_null() {
        return;
    }
    send(list, LVM_SETBKCOLOR, 0, pal.card.0 as isize);
    send(list, LVM_SETTEXTBKCOLOR, 0, pal.card.0 as isize);
    send(list, LVM_SETTEXTCOLOR, 0, pal.fg.0 as isize);
    dark_theme(list, dark);
    let hd = HWND(send(list, LVM_GETHEADER, 0, 0) as *mut _);
    if !hd.0.is_null() {
        dark_theme_items(hd, dark);
    }
    invalidate(list);
}

/// List headers: in dark mode the text is repainted (the dark header theme leaves it black)
pub unsafe extern "system" fn header_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let r = unsafe { windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp) };
    let (pal, dark) = theme();
    if dark && matches!(msg, WM_PAINT | WM_PRINTCLIENT | WM_PRINT) {
        let own = msg == WM_PAINT;
        let hdc = if own { unsafe { GetDC(Some(hwnd)) } } else { HDC(wp.0 as *mut _) };
        paint_header_dark(hwnd, hdc, blend(pal.fg, pal.card, 0.92), pal.fg);
        if own {
            unsafe { ReleaseDC(Some(hwnd), hdc) };
        }
    }
    r
}

/// Open the window and run the message loop. `unlock` = paths from the command line / Explorer menu
pub fn run(unlock: Vec<PathBuf>) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        let icc = INITCOMMONCONTROLSEX { dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES };
        let _ = InitCommonControlsEx(&icc);
    }
    let cfg = crate::config::load();
    crate::i18n::set_language(&cfg.lang);
    let (pal, dark) = theme();
    set_app_dark_mode(dark);
    let fonts = Fonts::new();
    let th = fonts.th;
    BOLD.set(fonts.strong.0 as isize);
    ICON_FONT.set(fonts.icon_small.0 as isize);
    let (tx, rx) = channel();
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: app_icon(hinst, false),
            lpszClassName: crate::brand::CLS_MAIN,
            ..Default::default()
        });
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let w = if cfg.width > 0 { cfg.width } else { th * 72 }.min((wa.right - wa.left) * 95 / 100);
        let h = if cfg.height > 0 { cfg.height } else { th * 44 }.min((wa.bottom - wa.top) * 95 / 100);
        let x = wa.left + (wa.right - wa.left - w) / 2;
        let y = wa.top + (wa.bottom - wa.top - h) / 2;
        let Ok(hwnd) = CreateWindowExW(WS_EX_ACCEPTFILES, crate::brand::CLS_MAIN, &windows::core::HSTRING::from(title()), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, y, w, h, None, None, Some(hinst), None) else {
            return;
        };
        let mk_list = |id: i32| {
            let l = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("SysListView32"),
                None,
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SHOWSELALWAYS),
                0,
                0,
                10,
                10,
                Some(hwnd),
                Some(HMENU(id as isize as *mut _)),
                None,
                None,
            )
            .unwrap_or_default();
            let ex = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_LABELTIP;
            send(l, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, ex as isize);
            send(l, WM_SETFONT, fonts.body.0 as usize, 1);
            let hd = HWND(send(l, LVM_GETHEADER, 0, 0) as *mut _);
            let _ = windows::Win32::UI::Shell::SetWindowSubclass(hd, Some(header_proc), 1, 0);
            l
        };
        let side = mk_list(ID_SIDE);
        let main = mk_list(ID_MAIN);
        let search = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), None, WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 0, 0, 10, 10, Some(hwnd), Some(HMENU(ID_SEARCH as isize as *mut _)), None, None).unwrap_or_default();
        send(search, WM_SETFONT, fonts.body.0 as usize, 1);
        // ✕ at the right while there is text: clears it (EN_CHANGE then refilters as usual)
        obui::search_edit::attach(search);
        // an elevated window doesn't get drops from an unelevated Explorer unless these are let through (UIPI)
        for m in [WM_DROPFILES, WM_COPYDATA, 0x0049 /* WM_COPYGLOBALDATA */] {
            let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
        }
        DragAcceptFiles(hwnd, true);
        ST.with(|s| {
            *s.borrow_mut() = Some(St {
                hwnd,
                fonts,
                pal,
                dark,
                page: 0,
                shown: [false; pages::COUNT],
                side,
                main,
                search,
                side_rc: None,
                main_rc: None,
                search_rc: None,
                hits: Vec::new(),
                hot: None,
                down: None,
                tracking: false,
                rt: None,
                tx,
                rx,
                busy: [0; pages::COUNT],
                spin: 0,
                cols_of: [None, None],
                side_w: side_widths(),
                split: None,
                split_drag: None,
                scroll: 0,
                content_h: 0,
            })
        });
        PAGES.with(|p| *p.borrow_mut() = Some(Pages::new()));
        restyle();
        let _ = ShowWindow(hwnd, SW_SHOW);
        // OBCLEANER_PAGE: start page for the sandbox screenshots (examples/sandbox.rs)
        let start = if unlock.is_empty() { std::env::var("OBCLEANER_PAGE").ok().and_then(|s| s.parse().ok()).filter(|&n| n < pages::COUNT).unwrap_or(0) } else { pages::UNLOCK };
        switch(start);
        if !unlock.is_empty() {
            with_pages(|p, ctx| p.unlock.dropped(ctx, unlock));
        }
        // debug builds: OBCLEANER_DEMO=lang switches to the other language once the page is up, like the
        // settings page does (checks that pages rebuild the text they keep)
        #[cfg(debug_assertions)]
        if std::env::var("OBCLEANER_DEMO").as_deref() == Ok("lang") {
            crate::i18n::set_language(if t("app.not_admin").is_ascii() { "zh-CN" } else { "en" });
            apply(vec![Fx::Restyle]);
        }
        // debug builds: OBCLEANER_DEMO=review pops the leftover review with sample rows (sandbox screenshots)
        #[cfg(debug_assertions)]
        if std::env::var("OBCLEANER_DEMO").as_deref() == Ok("review") {
            apply(vec![Fx::Modal(Box::new(|h| {
                let rows = vec![
                    ("结束进程 demo.exe (4242)".to_string(), r"C:\Program Files\Demo\demo.exe".to_string(), true),
                    (r"C:\Program Files\Demo".to_string(), "高把握 · 312 MB".to_string(), true),
                    (r"C:\Users\demo\AppData\Roaming\Demo".to_string(), "中把握 · 4.1 MB".to_string(), true),
                    (r"C:\ProgramData\DemoSoft".to_string(), "低把握 · 12 KB".to_string(), false),
                    (r"HKCU\Software\DemoSoft\Demo".to_string(), "高把握".to_string(), true),
                ];
                let spec = crate::dlg::Spec {
                    title: "Demo 的残留".into(),
                    lines: vec!["找到 5 项，勾选要清理的。低把握的项默认不勾。".into()],
                    warn: Some(t("programs.force_warn").into()),
                    items: Some(rows),
                    mode: Some(crate::exec::DeleteMode::Recycle),
                    dry: Some(false),
                    export: Some(vec![crate::exec::Action::DeleteKey(crate::reg::Key::new(crate::reg::Hive::Cu, r"Software\DemoSoft\Demo"))]),
                    ok: t("common.run").into(),
                    ..Default::default()
                };
                crate::dlg::show(h, &spec);
                None
            }))]);
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            // Tab between the lists and the search box
            if msg.message == WM_KEYDOWN && msg.wParam.0 as u16 == VK_TAB.0 && IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn title() -> String {
    let base = format!("{} {}", crate::brand::DISPLAY, crate::brand::VERSION);
    if obunlock::is_elevated() { base } else { format!("{base}  [{}]", t("app.not_admin")) }
}

/// Run page code with the pages borrowed, then apply what it asked for
pub fn with_pages<R>(f: impl FnOnce(&mut Pages, &mut Ctx) -> R) -> Option<R> {
    let mut ctx = Ctx { fx: Vec::new() };
    let r = PAGES.with(|p| p.try_borrow_mut().ok().and_then(|mut b| b.as_mut().map(|pages| f(pages, &mut ctx))));
    apply(ctx.fx);
    r
}

fn read_pages<R>(f: impl FnOnce(&Pages) -> R) -> Option<R> {
    PAGES.with(|p| p.try_borrow().ok().and_then(|b| b.as_ref().map(f)))
}

fn apply(fx: Vec<Fx>) {
    let mut q: VecDeque<Fx> = fx.into();
    while let Some(f) = q.pop_front() {
        match f {
            Fx::Refresh => refresh_lists(),
            Fx::Redraw => invalidate(hwnd()),
            Fx::Restyle => restyle(),
            Fx::Columns => {
                with(|s| s.cols_of = [None, None]);
                install_columns();
                refresh_lists();
                place_children();
            }
            Fx::Task(job) => {
                // tasks start from the page on screen (a click there, or its first showing)
                let page = CUR_PAGE.get();
                let Some((tx, first)) = with(|s| {
                    s.busy[page] += 1;
                    (s.tx.clone(), s.busy.iter().sum::<u32>() == 1)
                }) else {
                    continue;
                };
                let h = hwnd().0 as isize;
                if first {
                    unsafe { SetTimer(Some(HWND(h as *mut _)), SPIN_TIMER, 80, None) };
                    invalidate(HWND(h as *mut _));
                }
                std::thread::spawn(move || {
                    let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
                    let done = job();
                    let _ = tx.send((page, done));
                    unsafe {
                        let _ = PostMessageW(Some(HWND(h as *mut _)), WM_APP_DONE, WPARAM(0), LPARAM(0));
                    }
                });
            }
            Fx::Modal(m) => {
                if let Some(done) = m(hwnd()) {
                    let mut ctx = Ctx { fx: Vec::new() };
                    PAGES.with(|p| {
                        if let Ok(mut b) = p.try_borrow_mut()
                            && let Some(pages) = b.as_mut()
                        {
                            done(pages, &mut ctx);
                        }
                    });
                    q.extend(ctx.fx);
                }
            }
        }
    }
}

fn drain_done() {
    loop {
        let Some(Ok((page, done))) = with(|s| s.rx.try_recv()) else { break };
        with(|s| s.busy[page] -= 1);
        // a follow-up task the result starts counts again before the spinner could stop
        with_pages(|p, ctx| done(p, ctx));
    }
    if with(|s| s.busy.iter().sum::<u32>() == 0).unwrap_or(false) {
        let h = hwnd();
        let _ = unsafe { KillTimer(Some(h), SPIN_TIMER) };
        invalidate(h);
    }
}

/// Is the page on screen waiting for a task?
fn busy_here(s: &St) -> bool {
    s.busy[s.page] > 0
}

/// Eight dots round a circle, the brightest one moving with the phase
fn spinner(f: &mut Frame<Act>, pal: &Pal, cx: i32, cy: i32, r: i32, phase: u32) {
    let d = (r / 2).max(3);
    for i in 0..8u32 {
        let a = i as f32 * std::f32::consts::TAU / 8.0;
        let (x, y) = (cx + (a.sin() * r as f32) as i32, cy - (a.cos() * r as f32) as i32);
        // how far behind the head this dot is: 0 = head, 7 = faded into the background
        let back = (phase % 8 + 8 - i) % 8;
        let c = blend(pal.accent, pal.win, back as f32 / 10.0);
        f.rbox(rect(x - d / 2, y - d / 2, x - d / 2 + d, y - d / 2 + d), d as f32 / 2.0, Some(c), None);
    }
}

/// Theme or language changed: colours, titles, columns, everything
fn restyle() {
    THEME.set(None);
    let (pal, dark) = theme();
    set_app_dark_mode(dark);
    with_pages(|p, _| (0..pages::COUNT).for_each(|i| p.get_mut(i).relabel()));
    // state first, messages after: controls answer some of them synchronously
    let Some((h, side, main, search, page)) = with(|s| {
        s.pal = pal;
        s.dark = dark;
        s.cols_of = [None, None];
        (s.hwnd, s.side, s.main, s.search, s.page)
    }) else {
        return;
    };
    title_bar_dark(h, dark);
    set_window_icon(h);
    for l in [side, main] {
        style_list(l, &pal, dark);
    }
    dark_theme_named(search, dark, w!("DarkMode_CFD"));
    unsafe {
        let _ = SetWindowTextW(h, &windows::core::HSTRING::from(title()));
    }
    let hint = read_pages(|p| p.get(page).search_hint()).unwrap_or("");
    obui::cue::set(search, hint);
    install_columns();
    refresh_lists();
    invalidate(hwnd());
}

fn switch(i: usize) {
    let first = with(|s| {
        s.page = i;
        CUR_PAGE.set(i);
        s.hot = None;
        !std::mem::replace(&mut s.shown[i], true)
    })
    .unwrap_or(false);
    // the search box is shared: show this page's text and hint (setting the text fires EN_CHANGE with the
    // same text, which the page ignores)
    if let (Some(search), Some((text, hint))) = (with(|s| s.search), read_pages(|p| (p.get(i).search_text(), p.get(i).search_hint()))) {
        unsafe {
            let _ = SetWindowTextW(search, &windows::core::HSTRING::from(text));
        }
        obui::cue::set(search, hint);
    }
    install_columns();
    refresh_lists();
    place_children();
    invalidate(hwnd());
    if first {
        with_pages(|p, ctx| p.get_mut(i).shown(ctx));
    }
}

/// Columns, check boxes and image list of the current page on both lists
fn install_columns() {
    let Some((page, lists, th, done)) = with(|s| (s.page, [s.side, s.main], s.fonts.th, s.cols_of)) else { return };
    for (k, which) in [Which::Side, Which::Main].into_iter().enumerate() {
        if done[k] == Some(page) {
            continue;
        }
        let l = lists[k];
        let Some((cols, checks, il)) = read_pages(|p| {
            let pg = p.get(page);
            // a tree list gets an empty image list: its image width is the unit the rows are indented by
            let il = if pg.tree(which) { Some(indent_unit(th)) } else if which == Which::Main { pg.image_list() } else { None };
            (pg.columns(which), pg.has_checks(which), il)
        }) else {
            continue;
        };
        while send(l, LVM_DELETECOLUMN, 0, 0) != 0 {}
        if let Some(cols) = cols {
            for (i, c) in cols.iter().enumerate() {
                let tw = wide(t(c.title));
                let lc = LVCOLUMNW {
                    mask: LVCF_TEXT | LVCF_WIDTH | LVCF_FMT,
                    fmt: if c.right { LVCFMT_RIGHT } else { LVCFMT_LEFT },
                    cx: c.width * th,
                    pszText: windows::core::PWSTR(tw.as_ptr() as *mut _),
                    ..Default::default()
                };
                send(l, LVM_INSERTCOLUMNW, i, &lc as *const _ as isize);
            }
        }
        let ex = LVS_EX_CHECKBOXES;
        send(l, LVM_SETEXTENDEDLISTVIEWSTYLE, ex as usize, if checks { ex as isize } else { 0 });
        send(l, LVM_SETIMAGELIST, LVSIL_SMALL as usize, il.map_or(0, |h| h.0));
        with(|s| s.cols_of[k] = Some(page));
    }
    // the theme of the state image list (check boxes) follows the list's theme
    let Some((lists, pal, dark, th)) = with(|s| ([s.side, s.main], s.pal, s.dark, s.fonts.th)) else { return };
    for (l, w) in lists.into_iter().zip([Which::Side, Which::Main]) {
        style_list(l, &pal, dark);
        fit_column(l, th, stretch_of(page, w));
    }
}

thread_local! {
    /// Pixels per tree level (a list's indent counts in image widths: the tree's image list is 1 px wide)
    static TREE_STEP: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Left and right of a tree row's check-box place (where a fold button goes): after `level` steps of indent,
/// up to where the (1 px) icon starts
fn marker_span(list: HWND, row: usize, level: i32) -> (i32, i32) {
    let rect_of = |part: u32| {
        let mut r = RECT { left: part as i32, ..Default::default() };
        send(list, LVM_GETITEMRECT, row, &mut r as *mut _ as isize);
        r
    };
    let (bounds, icon) = (rect_of(LVIR_BOUNDS), rect_of(LVIR_ICON));
    let x0 = bounds.left + level * TREE_STEP.get();
    (x0, icon.left.max(x0 + TREE_STEP.get() / 2))
}

/// The lines and fold button of a tree row, drawn over it once the list has drawn it. The marker (check box or
/// ▾ / ▸) of level l sits at the same x in every row, so a line at a parent's marker runs down past its children
/// and branches off to each of them.
fn draw_branch(list: HWND, hdc: HDC, row: usize, b: &Branch) {
    let level = b.more.len() as i32;
    let step = TREE_STEP.get();
    let (x0, x1) = marker_span(list, row, level);
    let sw = x1 - x0;
    let centre = |l: i32| x0 + (l - level) * step + sw / 2;
    let mut bounds = RECT { left: LVIR_BOUNDS as i32, ..Default::default() };
    send(list, LVM_GETITEMRECT, row, &mut bounds as *mut _ as isize);
    let (top, bottom, mid) = (bounds.top, bounds.bottom, (bounds.top + bounds.bottom) / 2);
    let pal = theme().0;
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, blend(pal.fg, pal.card, 0.6));
        let old = SelectObject(hdc, pen.into());
        let line = |a: (i32, i32), b: (i32, i32)| {
            let _ = MoveToEx(hdc, a.0, a.1, None);
            let _ = LineTo(hdc, b.0, b.1);
        };
        // ancestors with more below: their line runs through this row
        for k in 1..level {
            if b.more[k as usize - 1] {
                line((centre(k - 1), top), (centre(k - 1), bottom));
            }
        }
        if level >= 1 {
            // from the parent's line to this row's marker; on down when a sibling follows
            let px = centre(level - 1);
            line((px, top), (px, if b.more[level as usize - 1] { bottom } else { mid + 1 }));
            line((px, mid), (x0 + sw / 6, mid));
        }
        if b.fold == Some(true) {
            // an open node: its line starts under its button
            line((centre(level), mid + sw / 3), (centre(level), bottom));
        }
        SelectObject(hdc, old);
        let _ = DeleteObject(pen.into());
        if let Some(open) = b.fold {
            let mut glyph: Vec<u16> = (if open { "\u{E70D}" } else { "\u{E76C}" }).encode_utf16().collect();
            let f = SelectObject(hdc, HGDIOBJ(ICON_FONT.get() as *mut _));
            SetTextColor(hdc, pal.fg);
            SetBkMode(hdc, TRANSPARENT);
            let mut r = RECT { left: x0, top, right: x1, bottom };
            DrawTextW(hdc, &mut glyph, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(hdc, f);
        }
    }
}

/// The image list of a tree list: no images, 1 px wide, so the icon slot takes no room and the indent
/// (in image widths) is in pixels; one level = one text height, which puts a child's check box under its
/// parent's text
fn indent_unit(th: i32) -> HIMAGELIST {
    thread_local! {
        static IL: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    }
    TREE_STEP.set(th);
    IL.with(|c| {
        if c.get() == 0 {
            c.set(unsafe { ImageList_Create(1, 1, ILC_COLOR32, 0, 1) }.0);
        }
        HIMAGELIST(c.get())
    })
}

/// The page's stretch column takes whatever width the others leave (the list never needs a horizontal scrollbar
/// just because the window is narrower than the column plan)
fn fit_column(list: HWND, th: i32, col: usize) {
    let hd = HWND(send(list, LVM_GETHEADER, 0, 0) as *mut _);
    let n = send(hd, HDM_GETITEMCOUNT, 0, 0);
    if n < 1 || col as isize >= n {
        return;
    }
    let others: isize = (0..n).filter(|&i| i as usize != col).map(|i| send(list, LVM_GETCOLUMNWIDTH, i as usize, 0)).sum();
    let scroll = unsafe { GetSystemMetrics(SM_CXVSCROLL) } as isize;
    let w = (client_rect(list).right as isize - others - scroll - 2).max(th as isize * 6);
    send(list, LVM_SETCOLUMNWIDTH, col, w);
}

fn refresh_lists() {
    let Some((page, side, main)) = with(|s| (s.page, s.side, s.main)) else { return };
    for (l, w) in [(side, Which::Side), (main, Which::Main)] {
        let n = read_pages(|p| p.get(page).rows(w)).unwrap_or(0);
        send(l, LVM_SETITEMCOUNT, n, (LVSICF_NOSCROLL | LVSICF_NOINVALIDATEALL) as isize);
        invalidate(l);
    }
    // keep the side list's highlight on the row the page is showing
    if let Some(Some(r)) = read_pages(|p| p.get(page).side_selected())
        && crate::dlg::selected_rows(side) != [r]
    {
        let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        let on = LVITEMW { stateMask: both, state: both, ..Default::default() };
        let off = LVITEMW { stateMask: LVIS_SELECTED, ..Default::default() };
        send(side, LVM_SETITEMSTATE, usize::MAX, &off as *const _ as isize); // -1 = every row
        send(side, LVM_SETITEMSTATE, r, &on as *const _ as isize);
    }
    invalidate(hwnd());
}

// ───────────── layout ─────────────

fn nav_w(s: &St) -> i32 {
    let w = (0..pages::COUNT).filter_map(|i| read_pages(|p| text_width(s.fonts.body, p.get(i).title()))).max().unwrap_or(0);
    (w + s.fonts.th * 5).max(s.fonts.th * 12)
}

struct Geo {
    frame: Frame<Act>,
    side: Option<RECT>,
    main: Option<RECT>,
    search: Option<RECT>,
    /// Gap between side and main list (drag to resize)
    split: Option<RECT>,
}

fn layout(s: &St, cw: i32, ch: i32) -> Geo {
    let (pal, fonts) = (&s.pal, &s.fonts);
    let th = fonts.th;
    let mut f = Frame::new(s.hot, s.down);
    // ── nav ──
    let nw = nav_w(s);
    let item_h = th * 2;
    let mut y = th;
    for i in 0..pages::COUNT {
        let (icon, title) = read_pages(|p| (p.get(i).icon(), p.get(i).title())).unwrap_or((0, ""));
        let rc = if i == pages::SETTINGS { rect(th / 2, ch - th - item_h, nw - th / 2, ch - th) } else { rect(th / 2, y, nw - th / 2, y + item_h) };
        card::nav_item(&mut f, pal, fonts, rc, icon, title, pal.fg, Act::Nav(i), s.page == i);
        y += item_h + th / 6;
    }
    // ── page ──
    let x0 = nw + th;
    let x1 = cw - th;
    let mut geo = Geo { frame: f, side: None, main: None, search: None, split: None };
    let dragged = s.side_w[s.page];
    let ui = Ui { fonts, pal };
    let page = s.page;
    let res = read_pages(|p| {
        let pg = p.get(page);
        let f = &mut geo.frame;
        let (has_side, has_main) = (pg.columns(Which::Side).is_some(), pg.columns(Which::Main).is_some());
        let scroll = if has_side || has_main { 0 } else { s.scroll };
        let mut y = th - scroll;
        let title_h = text_height(fonts.title);
        f.text(rect(x0, y, x1, y + title_h), pg.title(), fonts.title, pal.fg, card::LEFT_MID);
        y += title_h;
        f.text(rect(x0, y, x1, y + fonts.sth + 4), pg.desc(), fonts.small, pal.dim, card::LEFT_MID);
        y += fonts.sth + th;
        let y2 = pg.header(&ui, f, x0, x1, y);
        if !(has_side || has_main) {
            f.content_h = y2 + scroll + th;
            card::scrollbar(f, pal, th, cw, ch, scroll, false);
        }
        let top = y2 + th / 2;
        let bottom = ch - th * 2;
        let mut side = None;
        let mut main = None;
        if bottom > top + th * 3 {
            let mut x = x0;
            if has_side {
                let want = if dragged > 0 { dragged } else { pg.side_width() * th };
                let r = rect(x0, top, x0 + want.clamp(th * 8, (x1 - x0 - th * 15).max(th * 8)), bottom);
                side = Some(r);
                x = r.right + th / 2;
            }
            if has_main {
                main = Some(rect(x, top, x1, bottom));
            }
        }
        for r in [side, main].into_iter().flatten() {
            f.rbox(r, th as f32 * 0.3, Some(pal.card), Some(pal.line));
        }
        // a clean / fix / uninstall running for this page: its count wins over the page's own line
        let running = if busy_here(s) { crate::exec::progress() } else { None };
        let status = match running {
            Some((done, total)) => crate::i18n::fill(t("common.running_n"), &[("done", &done.to_string()), ("total", &total.to_string())]),
            None => pg.status(),
        };
        let progress = running.map(|(done, total)| done as f32 / total as f32).or_else(|| pg.progress());
        let (sy0, sy1) = (ch - th * 7 / 4, ch - th / 2);
        let cy = (sy0 + sy1) / 2;
        let mut sx = x0;
        if busy_here(s) {
            spinner(f, pal, x0 + th / 2, cy, th * 2 / 5, s.spin);
            sx += th * 3 / 2;
        }
        let mut sx1 = x1;
        if let Some(p) = progress {
            let bar = rect(x1 - th * 12, cy - th / 6, x1, cy + th / 6);
            let r = (bar.bottom - bar.top) as f32 / 2.0;
            f.rbox(bar, r, Some(pal.line), None);
            let w = ((bar.right - bar.left) as f32 * p.clamp(0.0, 1.0)) as i32;
            if w > 0 {
                f.rbox(rect(bar.left, bar.top, bar.left + w.max(bar.bottom - bar.top), bar.bottom), r, Some(pal.accent), None);
            }
            sx1 = bar.left - th;
        }
        f.text(rect(sx, sy0, sx1, sy1), &status, fonts.body, pal.dim, card::LEFT_MID);
        let split = side.zip(main).map(|(a, b)| rect(a.right, top, b.left, bottom));
        (side, main, pg.search_rect(), split)
    });
    if let Some((side, main, search, split)) = res {
        geo.split = split;
        geo.side = side;
        geo.main = main;
        geo.search = search;
    }
    geo
}

/// Move the native children to where the last layout put them
fn place_children() {
    let rc = client_rect(hwnd());
    let Some(geo) = with(|s| layout(s, rc.right, rc.bottom)) else { return };
    // decide inside the borrow, move outside it: a moved / resized list repaints right away
    let Some((moves, th, page, side, main)) = with(|s| {
        let th = s.fonts.th;
        // lists sit a little inside their card (the card draws the border)
        let inset = |r: RECT| rect(r.left + th / 4, r.top + th / 4, r.right - th / 4, r.bottom - th / 4);
        // the search box: exactly one text line tall, centred in its field (a single-line EDIT draws its text,
        // cue banner and caret at the top, so any extra height pushes them above centre)
        let srch = geo.search.map(|r| {
            let top = r.top + (r.bottom - r.top - th) / 2;
            rect(r.left + th / 3, top, r.right - th / 3, top + th)
        });
        let mut moves: Vec<(HWND, Option<RECT>)> = Vec::new();
        if s.side_rc != geo.side {
            s.side_rc = geo.side;
            moves.push((s.side, geo.side.map(inset)));
        }
        if s.main_rc != geo.main {
            s.main_rc = geo.main;
            moves.push((s.main, geo.main.map(inset)));
        }
        if s.search_rc != srch {
            s.search_rc = srch;
            moves.push((s.search, srch));
        }
        s.split = geo.split;
        (moves, th, s.page, s.side, s.main)
    }) else {
        return;
    };
    for (h, r) in moves {
        match r {
            Some(r) => {
                move_window(h, r.left, r.top, r.right - r.left, r.bottom - r.top);
                show(h, true);
            }
            None => show(h, false),
        }
    }
    fit_column(side, th, stretch_of(page, Which::Side));
    fit_column(main, th, stretch_of(page, Which::Main));
}

/// Saved side-list widths, one per page (0 = default)
fn side_widths() -> [i32; pages::COUNT] {
    let mut w = [0; pages::COUNT];
    for (i, v) in crate::config::load().side_widths.into_iter().enumerate().take(pages::COUNT) {
        w[i] = v;
    }
    w
}

/// Scroll a list-less page by `dy` pixels (0 = just keep it in range after a resize)
fn scroll_by(hwnd: HWND, dy: i32) {
    let ch = client_rect(hwnd).bottom;
    if with(|s| {
        let v = (s.scroll + dy).clamp(0, (s.content_h - ch).max(0));
        std::mem::replace(&mut s.scroll, v) != v
    }) == Some(true)
    {
        invalidate(hwnd);
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let rc = client_rect(hwnd);
        if let Some(geo) = with(|s| layout(s, rc.right, rc.bottom)) {
            let bg = with(|s| s.pal.win).unwrap_or_default();
            let mut rt = with(|s| s.rt.take()).flatten();
            card::render(hdc, &rc, &geo.frame.ops, bg, &mut rt);
            let moved = with(|s| {
                s.rt = rt;
                s.hits = geo.frame.hits;
                s.content_h = geo.frame.content_h;
                s.side_rc.is_some() != geo.side.is_some() || s.main_rc.is_some() != geo.main.is_some() || s.search_rc.is_some() != geo.search.is_some() || s.side_rc.map(|r| r.top) != geo.side.map(|r| r.top) || s.main_rc.map(|r| (r.top, r.left)) != geo.main.map(|r| (r.top, r.left))
            })
            .unwrap_or(false);
            if moved {
                let h = hwnd.0 as isize;
                // after this paint, not inside it
                let _ = PostMessageW(Some(HWND(h as *mut _)), WM_APP + 2, WPARAM(0), LPARAM(0));
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}

// ───────────── list notifications ─────────────

fn which_of(id: usize) -> Option<Which> {
    match id as i32 {
        ID_SIDE => Some(Which::Side),
        ID_MAIN => Some(Which::Main),
        _ => None,
    }
}

fn list_notify(hdr: &NMHDR, lp: LPARAM) -> LRESULT {
    let Some(w) = which_of(hdr.idFrom) else { return LRESULT(0) };
    let page = CUR_PAGE.get();
    // rows in their tone: disabled grey, risky in the warning colour, headings bold
    if hdr.code == NM_CUSTOMDRAW {
        let cd = unsafe { &mut *(lp.0 as *mut NMLVCUSTOMDRAW) };
        if cd.nmcd.dwDrawStage == CDDS_PREPAINT {
            return LRESULT(CDRF_NOTIFYITEMDRAW as isize);
        }
        if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
            let (pal, dark) = theme();
            match read_pages(|p| p.get(page).tone(w, cd.nmcd.dwItemSpec)).unwrap_or(Tone::Normal) {
                Tone::Normal => {}
                Tone::Dim => cd.clrText = pal.dim,
                // orange, readable on both backgrounds
                Tone::Warn => cd.clrText = if dark { COLORREF(0x003BA9F2) } else { COLORREF(0x00005EC2) },
                Tone::Heading => unsafe {
                    SelectObject(cd.nmcd.hdc, HGDIOBJ(BOLD.get() as *mut _));
                },
            }
            // a tree draws its lines and fold buttons over the row once the list has drawn it
            let post = if read_pages(|p| p.get(page).tree(w)).unwrap_or(false) { CDRF_NOTIFYPOSTPAINT } else { 0 };
            return LRESULT((CDRF_NEWFONT | post) as isize);
        }
        if cd.nmcd.dwDrawStage == CDDS_ITEMPOSTPAINT {
            let row = cd.nmcd.dwItemSpec;
            if let Some(b) = read_pages(|p| p.get(page).branch(w, row)) {
                draw_branch(hdr.hwndFrom, cd.nmcd.hdc, row, &b);
            }
        }
        return LRESULT(CDRF_DODEFAULT as isize);
    }
    match hdr.code {
        LVN_GETDISPINFOW => {
            let di = unsafe { &mut *(lp.0 as *mut NMLVDISPINFOW) };
            let row = di.item.iItem as usize;
            read_pages(|p| {
                let pg = p.get(page);
                if row >= pg.rows(w) {
                    return;
                }
                if di.item.mask & LVIF_TEXT != LIST_VIEW_ITEM_FLAGS(0) {
                    let text: Vec<u16> = pg.cell(w, row, di.item.iSubItem as usize).encode_utf16().collect();
                    copy_text(di.item.pszText.0, di.item.cchTextMax, &text);
                }
                if let Some(c) = pg.checked(w, row) {
                    di.item.mask |= LVIF_STATE;
                    di.item.stateMask = LVIS_STATEIMAGEMASK;
                    di.item.state = LIST_VIEW_ITEM_STATE_FLAGS(if c { 2 } else { 1 } << 12);
                }
                if w == Which::Main
                    && di.item.mask & LVIF_IMAGE != LIST_VIEW_ITEM_FLAGS(0)
                    && let Some(i) = pg.icon_of(row)
                {
                    di.item.iImage = i;
                }
                if pg.tree(w) {
                    // indented by level; the image list is only there for its width, nothing is drawn
                    di.item.mask |= LVIF_INDENT;
                    di.item.iIndent = pg.branch(w, row).more.len() as i32 * TREE_STEP.get();
                    if di.item.mask & LVIF_IMAGE != LIST_VIEW_ITEM_FLAGS(0) {
                        di.item.iImage = I_IMAGENONE;
                    }
                }
            });
        }
        NM_CLICK => {
            let ia = unsafe { &*(lp.0 as *const NMITEMACTIVATE) };
            let mut ht = LVHITTESTINFO { pt: ia.ptAction, ..Default::default() };
            send(hdr.hwndFrom, LVM_HITTEST, 0, &mut ht as *mut _ as isize);
            if ht.iItem < 0 {
                return LRESULT(0);
            }
            let row = ht.iItem as usize;
            // a tree: a click on the ▾ / ▸ (in the check-box place) does what a double-click does: fold
            let fold = read_pages(|p| p.get(page).tree(w).then(|| p.get(page).branch(w, row))).flatten().filter(|b| b.fold.is_some());
            if let Some(b) = fold {
                let (x0, x1) = marker_span(hdr.hwndFrom, row, b.more.len() as i32);
                if (x0..x1).contains(&ia.ptAction.x) {
                    with_pages(|p, ctx| p.get_mut(page).activate(ctx, w, row));
                }
            } else if ht.flags & LVHT_ONITEMSTATEICON != LVHITTESTINFO_FLAGS(0) {
                toggle(page, w, &[row]);
            }
        }
        LVN_KEYDOWN => {
            let kd = unsafe { &*(lp.0 as *const NMLVKEYDOWN) };
            if kd.wVKey == VK_SPACE.0 {
                toggle(page, w, &crate::dlg::selected_rows(hdr.hwndFrom));
            } else if kd.wVKey == VK_DELETE.0 || kd.wVKey == VK_APPS.0 {
                let rows = crate::dlg::selected_rows(hdr.hwndFrom);
                with_pages(|p, ctx| p.get_mut(page).menu(ctx, w, rows));
            }
        }
        LVN_ITEMCHANGED | LVN_ODSTATECHANGED => {
            let rows = crate::dlg::selected_rows(hdr.hwndFrom);
            with_pages(|p, ctx| p.get_mut(page).selected(ctx, w, &rows));
        }
        LVN_COLUMNCLICK => {
            let nm = unsafe { &*(lp.0 as *const NMLISTVIEW) };
            with_pages(|p, ctx| p.get_mut(page).sort(ctx, w, nm.iSubItem as usize));
        }
        NM_RCLICK => {
            let rows = crate::dlg::selected_rows(hdr.hwndFrom);
            with_pages(|p, ctx| p.get_mut(page).menu(ctx, w, rows));
        }
        NM_DBLCLK => {
            let ia = unsafe { &*(lp.0 as *const NMITEMACTIVATE) };
            if ia.iItem >= 0 {
                with_pages(|p, ctx| p.get_mut(page).activate(ctx, w, ia.iItem as usize));
            }
        }
        _ => {}
    }
    LRESULT(0)
}

fn toggle(page: usize, w: Which, rows: &[usize]) {
    if rows.is_empty() {
        return;
    }
    with_pages(|p, ctx| {
        let pg = p.get_mut(page);
        let to = !pg.checked(w, rows[0]).unwrap_or(true);
        for &r in rows {
            if pg.checked(w, r).is_some() {
                pg.set_checked(ctx, w, r, to);
            }
        }
        ctx.refresh();
    });
}

fn dropped(hdrop: HDROP) -> Vec<PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
        }
        DragFinish(hdrop);
    }
    out
}

/// Paths handed over by another ObCleaner process (Explorer menu, second launch)
pub fn receive_unlock(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    switch(pages::UNLOCK);
    with_pages(|p, ctx| p.unlock.dropped(ctx, paths));
    unsafe {
        let h = hwnd();
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (loword(lp.0), hiword(lp.0));
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            scroll_by(hwnd, 0);
            place_children();
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let notches = (wp.0 >> 16) as u16 as i16 as i32;
            let th = with(|s| s.fonts.th).unwrap_or(16);
            scroll_by(hwnd, -notches * th * 3 / WHEEL_DELTA as i32);
            LRESULT(0)
        }
        m if m == WM_APP + 2 => {
            place_children();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            if let Some(th) = with(|s| s.fonts.th) {
                let mmi = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
                mmi.ptMinTrackSize = POINT { x: th * 50, y: th * 30 };
            }
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            let (fg, bg) = with(|s| (s.pal.fg, s.pal.field)).unwrap_or_default();
            unsafe {
                SetTextColor(HDC(wp.0 as *mut _), fg);
                SetBkColor(HDC(wp.0 as *mut _), bg);
            }
            LRESULT(ctl_brush(bg).0 as isize)
        }
        WM_SETCURSOR => {
            // ↔ over the gap between the two lists
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let (on_split, busy, search) = with(|s| (s.split_drag.is_some() || s.split.is_some_and(|r| card::inside(&r, pt.x, pt.y)), busy_here(s), s.search)).unwrap_or_default();
            if loword(lp.0) == HTCLIENT as i32 {
                // arrow + hourglass while the page waits for a task (the search box keeps its I-beam)
                let cur = if on_split { Some(IDC_SIZEWE) } else if busy && wp.0 != search.0 as usize { Some(IDC_APPSTARTING) } else { None };
                if let Some(c) = cur {
                    unsafe {
                        SetCursor(LoadCursorW(None, c).ok());
                    }
                    return LRESULT(1);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_MOUSEMOVE if with(|s| s.split_drag.is_some()).unwrap_or(false) => {
            with(|s| {
                if let Some((x0, w0)) = s.split_drag {
                    s.side_w[s.page] = (w0 + x - x0).max(s.fonts.th * 8);
                }
            });
            place_children();
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let a = with(|s| card::hit_at(&s.hits, x, y)).flatten();
            let (changed, track) = with(|s| (std::mem::replace(&mut s.hot, a) != a, !std::mem::replace(&mut s.tracking, true))).unwrap_or((false, false));
            if track {
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut tme) };
            }
            if changed {
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with(|s| {
                s.hot = None;
                s.tracking = false;
            });
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN if with(|s| s.split.is_some_and(|r| card::inside(&r, x, y))).unwrap_or(false) => {
            with(|s| {
                let w = s.side_rc.map_or(0, |r| r.right - r.left);
                s.split_drag = Some((x, w));
            });
            unsafe { SetCapture(hwnd) };
            LRESULT(0)
        }
        WM_LBUTTONUP if with(|s| s.split_drag.is_some()).unwrap_or(false) => {
            let _ = unsafe { ReleaseCapture() };
            // remember the widths (config.toml: side_widths = [page 0, page 1, …], 0 = default)
            if let Some(ws) = with(|s| {
                s.split_drag = None;
                s.side_w
            }) {
                let arr: toml_edit::Array = ws.iter().map(|&w| w as i64).collect();
                let _ = crate::config::set(&[("side_widths", Some(toml_edit::Value::Array(arr)))]);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            with(|s| s.down = card::hit_at(&s.hits, x, y));
            unsafe {
                let _ = SetFocus(Some(hwnd));
                SetCapture(hwnd);
            }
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
                match a {
                    Act::Nav(i) => switch(i),
                    Act::P(id, n) => {
                        let page = CUR_PAGE.get();
                        with_pages(|p, ctx| p.get_mut(page).act(ctx, id, n));
                    }
                }
            }
            LRESULT(0)
        }
        WM_NOTIFY => list_notify(unsafe { &*(lp.0 as *const NMHDR) }, lp),
        WM_COMMAND => {
            if loword(wp.0 as isize) == ID_SEARCH && hiword(wp.0 as isize) == EN_CHANGE as i32 {
                let text = crate::dlg::window_text(HWND(lp.0 as *mut _));
                let page = CUR_PAGE.get();
                with_pages(|p, ctx| p.get_mut(page).search(ctx, text));
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let paths = dropped(HDROP(wp.0 as *mut _));
            receive_unlock(paths);
            LRESULT(0)
        }
        WM_COPYDATA => {
            let cds = unsafe { &*(lp.0 as *const windows::Win32::System::DataExchange::COPYDATASTRUCT) };
            if cds.dwData == crate::brand::COPYDATA_ARGS && !cds.lpData.is_null() {
                let s = unsafe { std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2) };
                let text = String::from_utf16_lossy(s);
                let paths: Vec<PathBuf> = text.split('\n').filter(|l| !l.is_empty()).map(PathBuf::from).collect();
                receive_unlock(paths);
                return LRESULT(1);
            }
            LRESULT(0)
        }
        m if m == WM_APP_DONE => {
            drain_done();
            LRESULT(0)
        }
        WM_TIMER if wp.0 == SPIN_TIMER => {
            // only the status strip at the bottom repaints
            if let Some((true, th)) = with(|s| {
                s.spin = s.spin.wrapping_add(1);
                (busy_here(s), s.fonts.th)
            }) {
                let rc = client_rect(hwnd);
                let strip = rect(0, rc.bottom - th * 2, rc.right, rc.bottom);
                let _ = unsafe { InvalidateRect(Some(hwnd), Some(&strip), false) };
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if lp.0 != 0 {
                let s = unsafe { windows::core::PCWSTR(lp.0 as *const u16).to_string() }.unwrap_or_default();
                if s == "ImmersiveColorSet" && crate::config::load().theme.is_empty() {
                    restyle();
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let mut r = RECT::default();
            unsafe {
                let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                if GetWindowPlacement(hwnd, &mut wp).is_ok() {
                    r = wp.rcNormalPosition;
                }
            }
            let _ = crate::config::set(&[("width", Some(((r.right - r.left) as i64).into())), ("height", Some(((r.bottom - r.top) as i64).into()))]);
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Which column of this list takes the spare width
fn stretch_of(page: usize, w: Which) -> usize {
    read_pages(|p| p.get(page).stretch_col(w)).unwrap_or(0)
}
