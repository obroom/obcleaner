//! Uninstall page: installed programs with icons, live search, sort by any column.
//! Uninstall = the program's own uninstaller, watched to the end, then a leftover scan reviewed by the
//! user. Force removal skips the uninstaller and goes straight to the leftovers (and the program's
//! running processes). Plus: remove dead entry, open folder, show in regedit, search the web, export.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use obui::card::{Frame, rect};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Controls::*;

use super::{Act, Column, Ctx, Page, Pages, Ui, Which, buttons, col, col_r, dropdown, row_h, toggle};
use crate::exec::Action;
use crate::i18n::{fill, t};
use crate::junk::size_text;
use crate::programs::Program;
use crate::residue::Level;

const UNINSTALL: u16 = 1;
const FORCE: u16 = 2;
const EXPORT: u16 = 3;
const REFRESH: u16 = 4;
const SYSTEM: u16 = 5;
const SKIP_WAIT: u16 = 6;

pub struct ProgramsPage {
    all: Vec<Program>,
    /// indices into `all`: filtered and sorted
    view: Vec<usize>,
    /// image index per program in `all`
    icons: Vec<i32>,
    il: Option<HIMAGELIST>,
    query: String,
    show_system: bool,
    sort: (usize, bool),
    sel: Vec<usize>,
    loading: bool,
    /// What is running ("Uninstalling X…")
    busy: Option<String>,
    skip: Arc<AtomicBool>,
    search_rc: Cell<Option<RECT>>,
}

impl ProgramsPage {
    pub fn new() -> Self {
        ProgramsPage {
            all: Vec::new(),
            view: Vec::new(),
            icons: Vec::new(),
            il: None,
            query: String::new(),
            show_system: crate::config::load().show_system_apps,
            sort: (0, true),
            sel: Vec::new(),
            loading: false,
            busy: None,
            skip: Arc::new(AtomicBool::new(false)),
            search_rc: Cell::new(None),
        }
    }

    fn image_list(&mut self) -> HIMAGELIST {
        if let Some(il) = self.il {
            return il;
        }
        let px = unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON) };
        let il = unsafe { ImageList_Create(px, px, ILC_COLOR32 | ILC_MASK, 64, 64) };
        // index 0: generic program icon
        unsafe {
            let mut small = windows::Win32::UI::WindowsAndMessaging::HICON::default();
            windows::Win32::UI::Shell::ExtractIconExW(windows::core::w!("shell32.dll"), 2, None, Some(&mut small), 1);
            ImageList_ReplaceIcon(il, -1, small);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(small);
        }
        self.il = Some(il);
        il
    }

    fn load(&mut self, ctx: &mut Ctx) {
        self.loading = true;
        ctx.task(|| {
            let list = crate::programs::list();
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                let pg = &mut p.programs;
                pg.all = list;
                pg.icons = vec![0; pg.all.len()];
                pg.loading = false;
                pg.sel.clear();
                pg.rebuild();
                pg.load_icons(ctx);
                pg.load_sizes(ctx);
                ctx.fx.push(super::Fx::Restyle); // image list on the list view
            })
        });
        ctx.refresh();
    }

    fn load_icons(&mut self, ctx: &mut Ctx) {
        let progs = self.all.clone();
        let px = unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON) };
        ctx.task(move || {
            let got: Vec<(usize, isize)> = progs.iter().enumerate().filter_map(|(i, p)| crate::programs::icon(p, px).map(|h| (i, h.0 as isize))).collect();
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                let pg = &mut p.programs;
                let il = pg.image_list();
                for (i, h) in got {
                    let icon = windows::Win32::UI::WindowsAndMessaging::HICON(h as *mut _);
                    let idx = unsafe { ImageList_ReplaceIcon(il, -1, icon) };
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon);
                    }
                    if let Some(slot) = pg.icons.get_mut(i)
                        && idx >= 0
                    {
                        *slot = idx;
                    }
                }
                ctx.refresh();
            })
        });
    }

    /// Folder sizes for programs that don't report one
    fn load_sizes(&mut self, ctx: &mut Ctx) {
        let todo: Vec<(usize, std::path::PathBuf)> = self.all.iter().enumerate().filter(|(_, p)| p.size == 0).filter_map(|(i, p)| p.folder().map(|f| (i, f))).collect();
        if todo.is_empty() {
            return;
        }
        ctx.task(move || {
            let c = AtomicBool::new(false);
            let sizes: Vec<(usize, u64)> = todo.into_iter().map(|(i, f)| (i, crate::programs::dir_size(&f, &c))).collect();
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                for (i, s) in sizes {
                    if let Some(x) = p.programs.all.get_mut(i) {
                        x.size = s;
                    }
                }
                ctx.refresh();
            })
        });
    }

    fn rebuild(&mut self) {
        let q = self.query.to_lowercase();
        let mut v: Vec<usize> = (0..self.all.len())
            .filter(|&i| {
                let p = &self.all[i];
                // a hidden component whose folder is gone is shown anyway: nothing else lists it, and an MSI
                // one keeps prompting for its installer until it is uninstalled
                (self.show_system || !p.system || p.gone) && (q.is_empty() || p.name.to_lowercase().contains(&q) || p.publisher.to_lowercase().contains(&q))
            })
            .collect();
        let (col, asc) = self.sort;
        let all = &self.all;
        v.sort_by(|&a, &b| {
            let (x, y) = (&all[a], &all[b]);
            let o = match col {
                1 => x.publisher.to_lowercase().cmp(&y.publisher.to_lowercase()),
                2 => x.size.cmp(&y.size),
                3 => x.version.cmp(&y.version),
                4 => x.date.cmp(&y.date),
                5 => (x.is_store(), !x.gone).cmp(&(y.is_store(), !y.gone)),
                _ => x.name.to_lowercase().cmp(&y.name.to_lowercase()),
            };
            if asc { o } else { o.reverse() }
        });
        self.view = v;
    }

    fn picked(&self) -> Option<Program> {
        self.sel.first().and_then(|&r| self.view.get(r)).map(|&i| self.all[i].clone())
    }

    fn others(&self, p: &Program) -> Vec<Program> {
        self.all.iter().filter(|o| o.key != p.key || o.store.as_ref().map(|s| &s.full_name) != p.store.as_ref().map(|s| &s.full_name)).cloned().collect()
    }

    fn uninstall(&mut self, ctx: &mut Ctx) {
        let Some(p) = self.picked() else { return };
        if self.busy.is_some() {
            return;
        }
        let cmd = crate::uninstall::command(&p);
        if !p.is_store() && cmd.is_none() {
            // nothing to run: offer force removal instead
            return self.force(ctx);
        }
        let others = self.others(&p);
        let skip = self.skip.clone();
        ctx.modal(move |hwnd| {
            let text = fill(t("programs.ask_uninstall"), &[("name", &p.name)]);
            if !crate::dlg::ask(hwnd, t("programs.uninstall"), &text, None, t("programs.uninstall")) {
                return None;
            }
            Some(Box::new(move |pg: &mut Pages, ctx: &mut Ctx| {
                pg.programs.busy = Some(fill(t("programs.uninstalling"), &[("name", &p.name)]));
                skip.store(false, Ordering::Relaxed);
                ctx.redraw();
                ctx.task(move || {
                    let err = match &p.store {
                        Some(s) => crate::programs::remove_store(&s.full_name).err(),
                        None => match crate::uninstall::start(cmd.as_deref().unwrap_or_default()) {
                            Ok(r) => {
                                r.wait(&skip);
                                None
                            }
                            Err(e) => Some(e),
                        },
                    };
                    // the uninstaller is done: look for what it left behind, unless the program is still installed
                    let kept = still_installed(&p, err.is_some());
                    let residues = if kept { Vec::new() } else { crate::residue::scan(&p, &others) };
                    Box::new(move |pg: &mut Pages, ctx: &mut Ctx| {
                        pg.programs.busy = None;
                        let failed = err.map(|e| fill(t("programs.uninstall_failed"), &[("err", &e)]));
                        // it points to Force remove, which Store apps don't have
                        let hint = (kept && !p.is_store()).then(|| fill(t("programs.not_uninstalled"), &[("name", &p.name)]));
                        let msg = failed.into_iter().chain(hint).collect::<Vec<_>>().join("\n\n");
                        if !msg.is_empty() {
                            ctx.modal(move |h| {
                                unsafe { obui::taskdlg::msgbox(Some(h), &windows::core::HSTRING::from(msg), &windows::core::HSTRING::from(crate::brand::DISPLAY), windows::Win32::UI::WindowsAndMessaging::MB_OK) };
                                None
                            });
                        }
                        if !kept {
                            review_leftovers(ctx, &p.name, residues, Vec::new(), false);
                        }
                        pg.programs.load(ctx);
                    })
                });
            }))
        });
    }

    fn force(&mut self, ctx: &mut Ctx) {
        let Some(p) = self.picked() else { return };
        if p.is_store() || self.busy.is_some() {
            return self.uninstall(ctx);
        }
        let others = self.others(&p);
        self.busy = Some(fill(t("programs.scanning_leftovers"), &[("name", &p.name)]));
        ctx.redraw();
        ctx.task(move || {
            let residues = crate::residue::scan(&p, &others);
            let procs = running_in(crate::residue::install_dir(&p).as_deref());
            Box::new(move |pg: &mut Pages, ctx: &mut Ctx| {
                pg.programs.busy = None;
                review_leftovers(ctx, &p.name, residues, procs, true);
                ctx.redraw();
            })
        });
    }

    fn export(&mut self, ctx: &mut Ctx) {
        let list: Vec<Program> = self.view.iter().map(|&i| self.all[i].clone()).collect();
        ctx.modal(move |hwnd| {
            let kind = super::cursor_menu(hwnd, &[(1, "CSV", true), (2, "HTML", true)]);
            if kind == 0 {
                return None;
            }
            let ext = if kind == 1 { "csv" } else { "html" };
            let path = crate::dlg::save_file(hwnd, &format!("{}-{}.{ext}", t("programs.export_name"), crate::brand::stamp()), ext)?;
            let heads = [t("programs.col_name"), t("programs.col_publisher"), t("programs.col_version"), t("programs.col_size"), t("programs.col_date"), t("programs.col_type")];
            let typ = |p: &Program| typ(p).to_string();
            let text = if kind == 1 { crate::programs::csv(&list, &heads, &typ) } else { crate::programs::html(&list, t("programs.title"), &heads, &typ) };
            if std::fs::write(&path, text).is_ok() {
                super::open_in_explorer(&path);
            }
            None
        });
    }
}

/// After its uninstaller: the uninstall entry is still there (cancelled, failed, closed half-way, no longer
/// waited for, MSI 1618 "another install in progress"), or Windows could not remove the Store app. Its folder
/// and entry would show up as pre-ticked leftovers of a program that still works
fn still_installed(p: &Program, failed: bool) -> bool {
    p.key.as_ref().map_or(failed, crate::reg::exists)
}

/// The Type column: store / desktop, or "no folder" for a leftover registration
fn typ(p: &Program) -> &'static str {
    t(if p.is_store() { "programs.store" } else if p.gone { "programs.gone" } else { "programs.desktop" })
}

/// Processes whose program file lies in `dir` (to end them before a force removal)
fn running_in(dir: Option<&std::path::Path>) -> Vec<(u32, u64, String, String)> {
    let Some(dir) = dir else { return Vec::new() };
    let d = dir.to_string_lossy().to_lowercase();
    let mut out = Vec::new();
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut pe).is_ok();
        while ok {
            let pid = pe.th32ProcessID;
            if let Some(path) = obunlock::process_image_path(pid)
                && path.to_lowercase().starts_with(&format!("{d}\\"))
            {
                let n = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                out.push((pid, obunlock::process_start_time(pid).unwrap_or(0), String::from_utf16_lossy(&pe.szExeFile[..n]), path));
            }
            ok = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

/// The leftover review: every item with its level; High / Medium ticked, Low not
fn review_leftovers(ctx: &mut Ctx, name: &str, residues: Vec<crate::residue::Residue>, procs: Vec<(u32, u64, String, String)>, force: bool) {
    if residues.is_empty() && procs.is_empty() {
        let msg = fill(t("programs.no_leftovers"), &[("name", name)]);
        ctx.modal(move |h| {
            unsafe { obui::taskdlg::msgbox(Some(h), &windows::core::HSTRING::from(msg), &windows::core::HSTRING::from(crate::brand::DISPLAY), windows::Win32::UI::WindowsAndMessaging::MB_OK) };
            None
        });
        return;
    }
    let mut actions = Vec::new();
    let mut rows = Vec::new();
    for (pid, start, exe, path) in procs {
        actions.push(Action::Kill { pid, start, name: exe.clone() });
        rows.push((fill(t("programs.end_process"), &[("name", &exe), ("pid", &pid.to_string())]), path, true));
    }
    for r in residues {
        let level = match r.level {
            Level::High => t("programs.level_high"),
            Level::Medium => t("programs.level_medium"),
            Level::Low => t("programs.level_low"),
        };
        let detail = if r.size > 0 { format!("{level} · {}", size_text(r.size)) } else { level.to_string() };
        rows.push((r.label.clone(), detail, r.level != Level::Low));
        actions.push(r.action);
    }
    let title = fill(t(if force { "programs.force_title" } else { "programs.leftovers_title" }), &[("name", name)]);
    let summary = vec![fill(t("programs.leftovers_summary"), &[("n", &rows.len().to_string())])];
    let warn = force.then(|| t("programs.force_warn").to_string());
    super::confirm_and_run(ctx, "uninstall", title, summary, warn, actions, Some(rows), false, |p, ctx, _| p.programs.load(ctx));
}

fn url_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

impl Page for ProgramsPage {
    fn icon(&self) -> u16 {
        0xE71D
    }
    fn title(&self) -> &'static str {
        t("programs.title")
    }
    fn desc(&self) -> &'static str {
        t("programs.desc")
    }
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, _x1: i32, y: i32) -> i32 {
        let th = ui.fonts.th;
        let h = row_h(ui.fonts);
        // search box (native EDIT placed over this card)
        let sb = rect(x0, y, x0 + th * 15, y + h);
        f.rbox(sb, th as f32 * 0.25, Some(ui.pal.field), Some(ui.pal.line));
        self.search_rc.set(Some(sb));
        let any = !self.sel.is_empty() && self.busy.is_none();
        let mut x = buttons(
            ui,
            f,
            sb.right + th / 2,
            y,
            &[
                (t("programs.uninstall"), Act::P(UNINSTALL, 0), true, any),
                (t("programs.force"), Act::P(FORCE, 0), false, any && self.picked().is_some_and(|p| !p.is_store())),
                (t("common.refresh"), Act::P(REFRESH, 0), false, !self.loading && self.busy.is_none()),
            ],
        );
        x = dropdown(ui, f, x, y, "", t("programs.export"), Act::P(EXPORT, 0));
        if self.busy.is_some() {
            buttons(ui, f, x + th / 2, y, &[(t("programs.skip_wait"), Act::P(SKIP_WAIT, 0), false, true)]);
        } else {
            toggle(ui, f, x + th / 2, y, t("programs.show_system"), self.show_system, Act::P(SYSTEM, 0));
        }
        y + h
    }
    fn search_rect(&self) -> Option<RECT> {
        self.search_rc.get()
    }
    fn act(&mut self, ctx: &mut Ctx, id: u16, _n: u32) {
        match id {
            UNINSTALL => self.uninstall(ctx),
            FORCE => self.force(ctx),
            EXPORT => self.export(ctx),
            REFRESH => self.load(ctx),
            SKIP_WAIT => self.skip.store(true, Ordering::Relaxed),
            SYSTEM => {
                self.show_system = !self.show_system;
                let _ = crate::config::set_bool("show_system_apps", self.show_system);
                self.rebuild();
                ctx.refresh();
            }
            _ => {}
        }
    }
    fn shown(&mut self, ctx: &mut Ctx) {
        self.image_list();
        self.load(ctx);
    }
    fn search_text(&self) -> String {
        self.query.clone()
    }
    fn search_hint(&self) -> &'static str {
        t("programs.search_hint")
    }
    fn search(&mut self, ctx: &mut Ctx, text: String) {
        if text == self.query {
            return;
        }
        self.query = text;
        self.sel.clear();
        self.rebuild();
        ctx.refresh();
    }
    fn status(&self) -> String {
        if let Some(b) = &self.busy {
            return b.clone();
        }
        if self.loading {
            return t("common.loading").to_string();
        }
        let size: u64 = self.view.iter().map(|&i| self.all[i].size).sum();
        fill(t("programs.status"), &[("n", &self.view.len().to_string()), ("size", &size_text(size))])
    }
    fn columns(&self, w: Which) -> Option<Vec<Column>> {
        (w == Which::Main).then(|| vec![col("programs.col_name", 22), col("programs.col_publisher", 14), col_r("programs.col_size", 6), col("programs.col_version", 9), col("programs.col_date", 7), col("programs.col_type", 5)])
    }
    fn rows(&self, w: Which) -> usize {
        if w == Which::Main { self.view.len() } else { 0 }
    }
    fn cell(&self, _w: Which, row: usize, col: usize) -> String {
        let Some(p) = self.view.get(row).map(|&i| &self.all[i]) else { return String::new() };
        match col {
            0 => p.name.clone(),
            1 => p.publisher.clone(),
            2 if p.size > 0 => size_text(p.size),
            2 => String::new(),
            3 => p.version.clone(),
            4 => p.date.clone(),
            _ => typ(p).to_string(),
        }
    }
    fn icon_of(&self, row: usize) -> Option<i32> {
        self.view.get(row).map(|&i| self.icons.get(i).copied().unwrap_or(0))
    }
    fn image_list(&self) -> Option<HIMAGELIST> {
        self.il
    }
    fn selected(&mut self, ctx: &mut Ctx, _w: Which, rows: &[usize]) {
        self.sel = rows.to_vec();
        ctx.redraw();
    }
    fn sort(&mut self, ctx: &mut Ctx, _w: Which, col: usize) {
        self.sort = if self.sort.0 == col { (col, !self.sort.1) } else { (col, col != 2 && col != 4) };
        self.rebuild();
        ctx.refresh();
    }
    fn activate(&mut self, ctx: &mut Ctx, _w: Which, row: usize) {
        self.sel = vec![row];
        self.uninstall(ctx);
    }
    fn menu(&mut self, ctx: &mut Ctx, _w: Which, rows: Vec<usize>) {
        self.sel = rows;
        let Some(p) = self.picked() else { return };
        let busy = self.busy.is_some();
        ctx.modal(move |hwnd| {
            let folder = p.folder();
            let items = [
                (1, t("programs.uninstall"), !busy),
                (2, t("programs.force"), !busy && !p.is_store()),
                (3, t("programs.remove_entry"), p.key.is_some()),
                (0, "", true),
                (4, t("menu.open_folder"), folder.is_some()),
                (5, t("menu.regedit"), p.key.is_some()),
                (6, t("programs.search_web"), true),
            ];
            let id = super::cursor_menu(hwnd, &items);
            match id {
                4 => super::open_folder(folder.as_ref()?),
                5 => crate::reg::jump(p.key.as_ref()?),
                6 => obui::taskdlg::open_url(&format!("https://www.bing.com/search?q={}", url_encode(&p.name))),
                1..=3 => {
                    return Some(Box::new(move |pg: &mut Pages, ctx: &mut Ctx| match id {
                        1 => pg.programs.uninstall(ctx),
                        2 => pg.programs.force(ctx),
                        _ => {
                            let Some(k) = p.key.clone() else { return };
                            let summary = vec![fill(t("programs.remove_entry_text"), &[("name", &p.name)]), k.short()];
                            super::confirm_and_run(ctx, "uninstall", t("programs.remove_entry").to_string(), summary, None, vec![Action::DeleteKey(k)], None, false, |p, ctx, _| p.programs.load(ctx));
                        }
                    }));
                }
                _ => {}
            }
            None
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reg::{self, Hive, Key};

    #[test]
    fn no_leftovers_while_still_installed() {
        let k = Key::new(Hive::Cu, format!(r"Software\ObcTestEntry{}", std::process::id()));
        reg::set_string(&k, "DisplayName", "x").unwrap();
        let p = Program { key: Some(k.clone()), ..Default::default() };
        assert!(still_installed(&p, false) && still_installed(&p, true));
        reg::delete_tree(&k).unwrap();
        assert!(!still_installed(&p, false) && !still_installed(&p, true));
        // a Store app has no entry: only what Windows says counts
        assert!(still_installed(&Program::default(), true) && !still_installed(&Program::default(), false));
    }
}
