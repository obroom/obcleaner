//! The pages behind the navigation column. Each page draws its header controls with obui cards and
//! feeds up to two virtual ListViews (a narrow "side" list on the left, the main list on the right).
//!
//! Pages never call into the window directly. They push effects ([`Fx`]) into a [`Ctx`]; the window
//! applies them after it has let go of the pages — so a dialog's nested message loop, or a ListView
//! asking for cell text in the middle of an update, never finds the pages already borrowed.

pub mod junk;
pub mod programs;
pub mod regp;
pub mod settings;
pub mod shellnew;
pub mod startup;
pub mod unlock;

use obui::card::{Fonts, Frame, Pal};
use windows::Win32::Foundation::{HWND, RECT};

use crate::i18n::t;

/// Something clickable in a page header: the page decides what the number means
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Nav(usize),
    /// Page control: (page-defined id, index)
    P(u16, u32),
}

/// A row of a tree list
#[derive(Clone, Debug, Default)]
pub struct Branch {
    /// One entry per level from the top down to this row (its length is the row's level): does the node at
    /// that level on the way to this row have a sibling further down? That is where the lines continue
    pub more: Vec<bool>,
    /// Some(open) = the row folds: a ▾ / ▸ in its check-box place (it has no check box)
    pub fold: Option<bool>,
}

/// How a list row is drawn
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    /// Grey: disabled entries
    Dim,
    /// Warning colour: risky entries
    Warn,
    /// Bold: a heading row
    Heading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Side,
    Main,
}

pub struct Column {
    pub title: &'static str,
    /// Width in text heights
    pub width: i32,
    pub right: bool,
}

pub fn col(title: &'static str, width: i32) -> Column {
    Column { title, width, right: false }
}

pub fn col_r(title: &'static str, width: i32) -> Column {
    Column { title, width, right: true }
}

/// Work finished on another thread (or after a dialog), applied to the pages on the UI thread
pub type Done = Box<dyn FnOnce(&mut Pages, &mut Ctx) + Send>;

pub enum Fx {
    /// List contents changed (row counts too)
    Refresh,
    /// Header changed
    Redraw,
    /// Run on a worker thread; the result is applied on the UI thread
    Task(Box<dyn FnOnce() -> Done + Send>),
    /// Run on the UI thread with no page borrowed (dialogs, menus, pickers)
    Modal(Box<dyn FnOnce(HWND) -> Option<Done>>),
    /// Theme or language changed: rebuild everything
    Restyle,
    /// The page's columns changed (another tab): reinstall them
    Columns,
}

pub struct Ctx {
    pub fx: Vec<Fx>,
}

impl Ctx {
    pub fn refresh(&mut self) {
        self.fx.push(Fx::Refresh);
    }
    pub fn redraw(&mut self) {
        self.fx.push(Fx::Redraw);
    }
    pub fn task(&mut self, f: impl FnOnce() -> Done + Send + 'static) {
        self.fx.push(Fx::Task(Box::new(f)));
    }
    pub fn modal(&mut self, f: impl FnOnce(HWND) -> Option<Done> + 'static) {
        self.fx.push(Fx::Modal(Box::new(f)));
    }
}

/// What a page header needs to draw itself
pub struct Ui<'a> {
    pub fonts: &'a Fonts,
    pub pal: &'a Pal,
}

pub trait Page {
    fn icon(&self) -> u16;
    fn title(&self) -> &'static str;
    fn desc(&self) -> &'static str;
    /// Draw the header controls from `y` down inside x0..x1; return the bottom
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32) -> i32;
    fn act(&mut self, ctx: &mut Ctx, id: u16, n: u32);
    /// First time the page is shown (start a scan, load the list)
    fn shown(&mut self, _ctx: &mut Ctx) {}
    /// The language (or theme) changed: text the page built and kept must be built again
    fn relabel(&mut self) {}
    /// Bottom line text
    fn status(&self) -> String {
        String::new()
    }
    /// Share of a long job done (0..1), drawn as a bar at the end of the bottom line; None = no bar
    fn progress(&self) -> Option<f32> {
        None
    }
    /// Lists: None = this page has no such list
    fn columns(&self, _w: Which) -> Option<Vec<Column>> {
        None
    }
    fn rows(&self, _w: Which) -> usize {
        0
    }
    fn cell(&self, w: Which, row: usize, col: usize) -> String;
    /// This list shows check boxes
    fn has_checks(&self, _w: Which) -> bool {
        false
    }
    /// None = no check box on this row
    fn checked(&self, _w: Which, _row: usize) -> Option<bool> {
        None
    }
    fn set_checked(&mut self, _ctx: &mut Ctx, _w: Which, _row: usize, _on: bool) {}
    /// Image-list index for the row's icon (main list only)
    fn icon_of(&self, _row: usize) -> Option<i32> {
        None
    }
    fn image_list(&self) -> Option<windows::Win32::UI::Controls::HIMAGELIST> {
        None
    }
    /// Selection moved in a list
    fn selected(&mut self, _ctx: &mut Ctx, _w: Which, _rows: &[usize]) {}
    fn sort(&mut self, _ctx: &mut Ctx, _w: Which, _col: usize) {}
    fn menu(&mut self, _ctx: &mut Ctx, _w: Which, _rows: Vec<usize>) {}
    fn activate(&mut self, _ctx: &mut Ctx, _w: Which, _row: usize) {}
    fn dropped(&mut self, _ctx: &mut Ctx, _paths: Vec<std::path::PathBuf>) {}
    /// Text typed in the header search box (pages that have one)
    fn search(&mut self, _ctx: &mut Ctx, _text: String) {}
    /// Where the search box goes (set during header()), None = no box
    fn search_rect(&self) -> Option<RECT> {
        None
    }
    /// The box is shared by the pages: what it shows on this page, and its grey hint
    fn search_text(&self) -> String {
        String::new()
    }
    fn search_hint(&self) -> &'static str {
        ""
    }
    /// Row of the side list the page is showing (highlighted in the list)
    fn side_selected(&self) -> Option<usize> {
        None
    }
    /// Draw this row in the dim colour (disabled entries)
    fn dim(&self, _w: Which, _row: usize) -> bool {
        false
    }
    /// This list is a tree: rows are indented by level, with lines and fold buttons ([`Page::branch`])
    fn tree(&self, _w: Which) -> bool {
        false
    }
    /// Where a row of a tree list sits
    fn branch(&self, _w: Which, _row: usize) -> Branch {
        Branch::default()
    }
    /// How a row is drawn (pages with more than dim rows override this)
    fn tone(&self, w: Which, row: usize) -> Tone {
        if self.dim(w, row) { Tone::Dim } else { Tone::Normal }
    }
    /// Column that takes the spare width of the list (the rest keep their planned widths)
    fn stretch_col(&self, _w: Which) -> usize {
        0
    }
    /// Width of the side list in text heights
    fn side_width(&self) -> i32 {
        20
    }
}

pub struct Pages {
    pub junk: junk::JunkPage,
    pub regp: regp::RegPage,
    pub startup: startup::StartupPage,
    pub programs: programs::ProgramsPage,
    pub unlock: unlock::UnlockPage,
    pub shellnew: shellnew::ShellNewPage,
    pub settings: settings::SettingsPage,
}

/// Navigation order (most used first; the unlocker, mostly reached from Explorer's menu, last):
/// 0 junk, 1 programs, 2 startup, 3 registry, 4 New menu, 5 unlock, 6 settings
pub const COUNT: usize = 7;
pub const UNLOCK: usize = 5;
pub const SETTINGS: usize = 6;

impl Pages {
    pub fn new() -> Pages {
        Pages {
            junk: junk::JunkPage::new(),
            regp: regp::RegPage::new(),
            startup: startup::StartupPage::new(),
            programs: programs::ProgramsPage::new(),
            unlock: unlock::UnlockPage::new(),
            shellnew: shellnew::ShellNewPage::new(),
            settings: settings::SettingsPage::new(),
        }
    }
    pub fn get(&self, i: usize) -> &dyn Page {
        match i {
            0 => &self.junk,
            1 => &self.programs,
            2 => &self.startup,
            3 => &self.regp,
            4 => &self.shellnew,
            5 => &self.unlock,
            _ => &self.settings,
        }
    }
    pub fn get_mut(&mut self, i: usize) -> &mut dyn Page {
        match i {
            0 => &mut self.junk,
            1 => &mut self.programs,
            2 => &mut self.startup,
            3 => &mut self.regp,
            4 => &mut self.shellnew,
            5 => &mut self.unlock,
            _ => &mut self.settings,
        }
    }
}

// ───────────── shared header pieces ─────────────

/// Height of one row of header controls
pub fn row_h(fonts: &Fonts) -> i32 {
    fonts.th * 8 / 5
}

/// A row of buttons from the left: (label, act, primary, enabled); returns the x after the last one
pub fn buttons(ui: &Ui, f: &mut Frame<Act>, x: i32, y: i32, items: &[(&str, Act, bool, bool)]) -> i32 {
    let h = row_h(ui.fonts);
    let mut x = x;
    for &(label, a, primary, enabled) in items {
        let w = obui::card::button_w(ui.fonts, label);
        obui::card::button(f, ui.pal, ui.fonts, obui::card::rect(x, y, x + w, y + h), label, a, primary, enabled);
        x += w + ui.fonts.th / 2;
    }
    x
}

/// [toggle] label, from x; returns the x after it
pub fn toggle(ui: &Ui, f: &mut Frame<Act>, x: i32, y: i32, label: &str, on: bool, a: Act) -> i32 {
    let th = ui.fonts.th;
    let h = row_h(ui.fonts);
    let cy = y + h / 2;
    let track = obui::card::toggle(f, ui.pal, th, x + th * 2, cy, on, a);
    let lw = obui::win::text_width(ui.fonts.body, label);
    f.text(obui::card::rect(track.right + th / 2, y, track.right + th / 2 + lw + 2, y + h), label, ui.fonts.body, ui.pal.fg, obui::card::LEFT_MID);
    let rc = obui::card::rect(x, y, track.right + th / 2 + lw, y + h);
    f.hit(rc, a);
    rc.right + th
}

/// [label ▾] dropdown field; returns the x after it
pub fn dropdown(ui: &Ui, f: &mut Frame<Act>, x: i32, y: i32, prefix: &str, value: &str, a: Act) -> i32 {
    let th = ui.fonts.th;
    let h = row_h(ui.fonts);
    let text = if prefix.is_empty() { value.to_string() } else { format!("{prefix}{value}") };
    let w = obui::win::text_width(ui.fonts.body, &text) + th * 3;
    let b = obui::card::rect(x, y, x + w, y + h);
    obui::card::field(f, ui.pal, th, b, a);
    f.text(obui::card::rect(b.left + th / 2, b.top, b.right - th * 3 / 2, b.bottom), &text, ui.fonts.body, ui.pal.fg, obui::card::LEFT_MID);
    f.glyph(obui::card::rect(b.right - th * 3 / 2, b.top, b.right - th / 4, b.bottom), 0xE70D, ui.fonts.icon_small, ui.pal.dim);
    b.right + th / 2
}

/// Delete mode text
pub fn mode_text(m: crate::exec::DeleteMode) -> &'static str {
    match m {
        crate::exec::DeleteMode::Recycle => t("common.recycle"),
        crate::exec::DeleteMode::Permanent => t("common.permanent"),
    }
}

/// Where the default delete mode lives: junk / everything else
pub fn delete_mode(junk: bool) -> crate::exec::DeleteMode {
    use crate::exec::DeleteMode;
    let c = crate::config::load();
    if junk { DeleteMode::from_config(&c.junk_delete, DeleteMode::Permanent) } else { DeleteMode::from_config(&c.other_delete, DeleteMode::Recycle) }
}

/// FILETIME → "yyyy-mm-dd HH:mm"
pub fn time_text(ft: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    if ft == 0 {
        return String::new();
    }
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let (mut u, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        if FileTimeToSystemTime(&f, &mut u).is_err() || SystemTimeToTzSpecificLocalTime(None, &u, &mut l).is_err() {
            return String::new();
        }
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", l.wYear, l.wMonth, l.wDay, l.wHour, l.wMinute)
}

/// Run `actions` after the review dialog: the shared "show → confirm → execute → report" path.
/// `rows` = (label, detail, checked) to show and let the user untick, None = summary only.
#[allow(clippy::too_many_arguments)]
pub fn confirm_and_run(
    ctx: &mut Ctx,
    module: &'static str,
    title: String,
    summary: Vec<String>,
    warn: Option<String>,
    actions: Vec<crate::exec::Action>,
    rows: Option<Vec<(String, String, bool)>>,
    junk: bool,
    after: impl FnOnce(&mut Pages, &mut Ctx, &crate::exec::Report) + Send + 'static,
) {
    ctx.modal(move |hwnd| {
        let spec = crate::dlg::Spec {
            title,
            lines: summary,
            warn,
            items: rows,
            mode: Some(delete_mode(junk)),
            dry: Some(false),
            export: Some(actions.clone()),
            ok: t("common.run").to_string(),
            ..Default::default()
        };
        let out = crate::dlg::show(hwnd, &spec)?;
        let chosen: Vec<crate::exec::Action> = match &out.checked {
            Some(c) => actions.into_iter().zip(c.iter()).filter(|(_, on)| **on).map(|(a, _)| a).collect(),
            None => actions,
        };
        if chosen.is_empty() {
            return None;
        }
        let mode = out.mode.unwrap_or(crate::exec::DeleteMode::Recycle);
        let dry = out.dry.unwrap_or(false);
        Some(Box::new(move |_p: &mut Pages, ctx: &mut Ctx| {
            ctx.task(move || {
                let rep = crate::exec::run(&chosen, mode, dry, module);
                Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                    after(p, ctx, &rep);
                    // the page shows what a clean run did; only a dry run, or what did not go through, is reported
                    if rep.dry || rep.count(crate::exec::Status::Done) < rep.outcomes.len() {
                        ctx.modal(move |hwnd| {
                            crate::dlg::report(hwnd, &rep);
                            None
                        });
                    }
                })
            });
        }))
    });
}

/// Show a file / folder selected in Explorer
pub fn open_in_explorer(p: &std::path::Path) {
    let args = obui::win::wide(&format!("/select,\"{}\"", p.display()));
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), windows::core::w!("explorer.exe"), windows::core::PCWSTR(args.as_ptr()), None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
    }
}

/// Popup menu at the mouse: (id, text, enabled), id 0 = separator; returns the chosen id (0 = none)
pub fn cursor_menu(hwnd: HWND, items: &[(usize, &str, bool)]) -> usize {
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
    }
    obui::card::popup_menu(hwnd, obui::card::rect(pt.x, pt.y, pt.x, pt.y - 2), false, items, 0)
}

/// Open a folder (or a file with its program)
pub fn open_folder(p: &std::path::Path) {
    let w = obui::win::wide(&p.display().to_string());
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), windows::core::PCWSTR(w.as_ptr()), None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
    }
}

/// Tab bar (Win11 selector-bar look): the chosen tab in bold with an accent bar under it.
/// Clicking tab i sends Act::P(id, i). Returns the bottom
#[allow(clippy::too_many_arguments)]
pub fn tabs(ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32, labels: &[String], cur: usize, id: u16) -> i32 {
    use obui::card::{CENTER_MID, rect};
    let th = ui.fonts.th;
    let h = th * 2;
    let mut x = x0;
    for (i, l) in labels.iter().enumerate() {
        let font = if i == cur { ui.fonts.strong } else { ui.fonts.body };
        let w = obui::win::text_width(font, l) + th * 2;
        let rc = rect(x, y, x + w, y + h);
        let a = Act::P(id, i as u32);
        if f.is_hot(a) && i != cur {
            f.rbox(rc, th as f32 * 0.25, Some(ui.pal.hover), None);
        }
        f.text(rc, l, font, if i == cur { ui.pal.fg } else { ui.pal.dim }, CENTER_MID);
        if i == cur {
            let bw = (w - th * 2).max(th);
            f.rbox(rect(rc.left + (w - bw) / 2, rc.bottom - 3, rc.left + (w + bw) / 2, rc.bottom), 1.5, Some(ui.pal.accent), None);
        }
        f.hit(rc, a);
        x += w + th / 4;
    }
    // thin line under the whole bar
    f.rbox(rect(x0, y + h, x1, y + h + 1), 0.0, Some(ui.pal.line), None);
    y + h + 1
}
