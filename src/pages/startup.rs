//! Startup page, laid out like CCleaner's: a tab per source (Windows = Run keys + Startup folders,
//! scheduled tasks, Explorer's right-click menu, Windows services, browser extensions), a search box,
//! disabled entries in grey.
//! Enable / disable and the service controls act at once (reversible); delete goes through the review dialog.

use std::cell::Cell;

use obui::card::{Frame, rect};
use windows::Win32::Foundation::RECT;

use super::{Act, Column, Ctx, Fx, Page, Pages, Ui, Which, buttons, col, row_h, tabs, toggle};
use crate::cmdline::Check;
use crate::extensions::{Ext, Origin};
use crate::exec::Action;
use crate::i18n::{fill, t};
use crate::reg::Hive;
use crate::services::{Start, Svc};
use crate::startup::{Item, Source};

const REFRESH: u16 = 1;
const ENABLE: u16 = 2;
const DISABLE: u16 = 3;
const DELETE: u16 = 4;
const SHOW_MS: u16 = 5;
const TAB: u16 = 6;
/// Service buttons: start type (n = 0 auto, 1 manual, 2 disabled), start, stop
const SVC_START_TYPE: u16 = 7;
const SVC_RUN: u16 = 8;
const SVC_STOP: u16 = 9;
/// Open the browser's extensions page for the selected extension
const EXT_PAGE: u16 = 10;

const WINDOWS: usize = 0;
const TASKS: usize = 1;
const MENU: usize = 2;
const SERVICES: usize = 3;
const EXT: usize = 4;

/// What a service command does
#[derive(Clone, Copy)]
enum Op {
    Set(Start),
    Run(bool),
    Restart,
}

pub struct StartupPage {
    items: Vec<Item>,
    /// Rows of the current tab after the search filter, sorted: indices into `items`
    view: Vec<usize>,
    /// Selected rows (of `view`)
    sel: Vec<usize>,
    loading: bool,
    show_ms: bool,
    tab: usize,
    query: String,
    /// (column, ascending)
    sort: (usize, bool),
    search_rc: Cell<Option<RECT>>,
}

fn tab_of(it: &Item) -> usize {
    match it.source {
        Source::Task { .. } => TASKS,
        Source::Menu { .. } => MENU,
        Source::Service(_) => SERVICES,
        Source::Ext(_) => EXT,
        _ => WINDOWS,
    }
}

fn ext(it: &Item) -> Option<&Ext> {
    match &it.source {
        Source::Ext(e) => Some(e),
        _ => None,
    }
}

fn origin_text(o: Origin) -> &'static str {
    t(match o {
        Origin::Store => "startup.ext_store",
        Origin::Manual => "startup.ext_manual",
        Origin::Dev => "startup.ext_dev",
        Origin::External => "startup.ext_external",
        Origin::Policy => "startup.ext_policy",
    })
}

fn svc(it: &Item) -> Option<&Svc> {
    match &it.source {
        Source::Service(s) => Some(s),
        _ => None,
    }
}

/// "HKCU\Run", "HKLM 32-bit\RunOnce", "Startup folder", "HKLM\Directory"
fn place(it: &Item) -> String {
    match &it.source {
        Source::Reg { key, .. } => {
            let wow = if key.path.to_lowercase().contains("wow6432node") { t("startup.bit32") } else { "" };
            format!("{}{wow}\\{}", key.hive.short(), key.leaf())
        }
        Source::Folder { .. } => t("startup.folder").to_string(),
        Source::Task { path } => path.rsplit_once('\\').map_or("\\".to_string(), |(d, _)| if d.is_empty() { "\\".to_string() } else { d.to_string() }),
        Source::Menu { class, .. } => where_text(class),
        Source::Service(s) => s.name.clone(),
        Source::Ext(e) => e.place_text(),
    }
}

/// Where a right-click menu entry shows ("right-click a folder")
fn where_text(class: &str) -> String {
    crate::i18n::ts(&format!("startup.where_{class}"))
}

/// Whose it is: the current user, or everyone
fn user(it: &Item) -> String {
    let mine = match &it.source {
        Source::Reg { key, .. } | Source::Menu { key, .. } => key.hive == Hive::Cu,
        Source::Folder { approved, .. } => approved.hive == Hive::Cu,
        Source::Task { .. } | Source::Service(_) | Source::Ext(_) => false,
    };
    if mine { std::env::var("USERNAME").unwrap_or_default() } else { t("startup.all_users").to_string() }
}

fn trigger(it: &Item) -> &'static str {
    match it.trigger {
        1 => t("startup.at_logon"),
        2 => t("startup.at_boot"),
        3 => t("startup.at_both"),
        _ => "",
    }
}

fn file_text(c: Check) -> &'static str {
    match c {
        Check::Exists => "",
        Check::Missing => t("startup.missing"),
        Check::Unknown => "?",
    }
}

fn start_text(s: Start) -> &'static str {
    t(match s {
        Start::Auto => "startup.start_auto",
        Start::Delayed => "startup.start_delayed",
        Start::Manual => "startup.start_manual",
        Start::Disabled => "startup.start_disabled",
        Start::Other => "startup.start_other",
    })
}

fn state_text(state: u32) -> &'static str {
    t(match state {
        1 => "startup.state_stopped",
        2 => "startup.state_starting",
        3 => "startup.state_stopping",
        4 => "startup.state_running",
        _ => "startup.state_paused",
    })
}

impl StartupPage {
    pub fn new() -> Self {
        StartupPage { items: Vec::new(), view: Vec::new(), sel: Vec::new(), loading: false, show_ms: crate::config::load().show_ms_tasks, tab: WINDOWS, query: String::new(), sort: (0, true), search_rc: Cell::new(None) }
    }

    fn load(&mut self, ctx: &mut Ctx) {
        self.loading = true;
        let ms = self.show_ms;
        ctx.task(move || {
            // the sources side by side: the tasks alone take a second
            let items = std::thread::scope(|s| {
                let menu = s.spawn(crate::ctxmenu::list);
                let svcs = s.spawn(crate::services::list);
                let exts = s.spawn(crate::extensions::list);
                let mut v = crate::startup::list(ms);
                v.extend(menu.join().unwrap_or_default());
                v.extend(svcs.join().unwrap_or_default());
                v.extend(exts.join().unwrap_or_default());
                v
            });
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                let pg = &mut p.startup;
                pg.items = items;
                pg.loading = false;
                pg.sel.clear();
                pg.rebuild();
                ctx.refresh();
            })
        });
        ctx.refresh();
    }

    /// Microsoft's own menu entries and services are hidden unless asked for (like CCleaner)
    fn visible(&self, it: &Item) -> bool {
        self.show_ms || !matches!(tab_of(it), MENU | SERVICES) || !it.publisher.starts_with("Microsoft")
    }

    /// Cell text for (item, column) on the current tab: also what the columns sort by
    fn text(&self, it: &Item, col: usize) -> String {
        if let Some(s) = svc(it) {
            return match col {
                0 => it.name.clone(),
                1 => start_text(s.start).to_string(),
                2 => state_text(s.state).to_string(),
                3 => it.publisher.clone(),
                4 => s.desc.clone(),
                _ => s.name.clone(),
            };
        }
        let on = t(if it.enabled { "startup.yes" } else { "startup.no" }).to_string();
        if let Some(e) = ext(it) {
            return match col {
                0 => it.name.clone(),
                1 => on,
                2 => it.publisher.clone(),
                3 => origin_text(e.origin).to_string(),
                4 => e.version.clone(),
                5 => it.command.clone(),
                _ => e.id.clone(),
            };
        }
        match (self.tab, col) {
            (_, 0) => it.name.clone(),
            (_, 1) => on,
            (WINDOWS, 2) => place(it),
            (_, 3) => it.publisher.clone(),
            (WINDOWS | MENU, 4) => user(it),
            (WINDOWS | MENU, 5) => it.command.clone(),
            (TASKS, 2) => trigger(it).to_string(),
            (TASKS, 4) => it.command.clone(),
            (TASKS, 5) => place(it),
            (MENU, 2) => match &it.source {
                Source::Menu { class, .. } => where_text(class),
                _ => String::new(),
            },
            _ => file_text(it.check).to_string(),
        }
    }

    fn rebuild(&mut self) {
        let q = self.query.to_lowercase();
        let hit = |it: &Item| {
            let svc_text = svc(it).map(|s| format!("{} {}", s.name, s.desc)).or_else(|| ext(it).map(|e| e.id.clone())).unwrap_or_default();
            [&it.name, &it.publisher, &it.command, &svc_text].iter().any(|s| s.to_lowercase().contains(&q))
        };
        let mut v: Vec<usize> = (0..self.items.len())
            .filter(|&i| {
                let it = &self.items[i];
                tab_of(it) == self.tab && self.visible(it) && (q.is_empty() || hit(it))
            })
            .collect();
        let (c, asc) = self.sort;
        v.sort_by_cached_key(|&i| self.text(&self.items[i], c).to_lowercase());
        if !asc {
            v.reverse();
        }
        self.view = v;
    }

    fn selected_items(&self) -> Vec<Item> {
        self.sel.iter().filter_map(|&r| self.view.get(r)).map(|&i| self.items[i].clone()).collect()
    }

    fn switch(&mut self, ctx: &mut Ctx, on: bool) {
        // (item, its actions): only the rows whose actions all went through change, nothing is reloaded
        let todo: Vec<(Source, Vec<Action>)> = self.selected_items().into_iter().filter(|i| i.can_toggle() && i.enabled != on).map(|i| (i.source.clone(), crate::startup::toggle_actions(&i, on))).collect();
        if todo.is_empty() {
            return;
        }
        ctx.task(move || {
            let acts: Vec<_> = todo.iter().flat_map(|(_, a)| a.clone()).collect();
            let rep = crate::exec::run(&acts, crate::exec::DeleteMode::Recycle, false, "startup");
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                let ok = rep.all_done(&todo.iter().map(|(_, a)| a.len()).collect::<Vec<_>>());
                for ((src, _), _) in todo.iter().zip(ok).filter(|(_, ok)| *ok) {
                    if let Some(it) = p.startup.items.iter_mut().find(|i| &i.source == src) {
                        it.enabled = on;
                        // a registry extension now lives at (or back from) its parking place
                        if let Source::Ext(e) = &mut it.source {
                            e.parked = !on;
                            it.command = e.place_text();
                        }
                    }
                }
                if rep.count(crate::exec::Status::Failed) > 0 {
                    ctx.modal(move |h| {
                        crate::dlg::report(h, &rep);
                        None
                    });
                }
                ctx.refresh();
            })
        });
    }

    /// Start type / start / stop the selected services; the rows are read again afterwards
    fn service(&mut self, ctx: &mut Ctx, op: Op) {
        let picked: Vec<Svc> = self.selected_items().iter().filter_map(svc).cloned().collect();
        let acts: Vec<Action> = picked
            .iter()
            .flat_map(|s| {
                let (name, run) = (s.name.clone(), |r| Action::ServiceRun { name: s.name.clone(), run: r });
                match op {
                    Op::Set(st) if s.start != st => vec![Action::ServiceStart { name, start: st }],
                    Op::Run(r) if s.running() != r => vec![run(r)],
                    Op::Restart => vec![run(false), run(true)],
                    _ => Vec::new(),
                }
            })
            .collect();
        if acts.is_empty() {
            return;
        }
        ctx.task(move || {
            let rep = crate::exec::run(&acts, crate::exec::DeleteMode::Recycle, false, "services");
            let fresh: Vec<Item> = picked.iter().filter_map(|s| crate::services::query(&s.name)).collect();
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                for f in fresh {
                    let name = svc(&f).map(|s| s.name.clone());
                    if let Some(it) = p.startup.items.iter_mut().find(|i| svc(i).map(|s| &s.name) == name.as_ref()) {
                        *it = f;
                    }
                }
                if rep.count(crate::exec::Status::Done) < rep.outcomes.len() {
                    ctx.modal(move |h| {
                        crate::dlg::report(h, &rep);
                        None
                    });
                }
                ctx.refresh();
            })
        });
    }

    fn delete(&mut self, ctx: &mut Ctx) {
        // services are never deleted here, profile extensions only in their browser
        let items: Vec<Item> = self.selected_items().into_iter().filter(|i| svc(i).is_none() && ext(i).is_none_or(Ext::in_registry)).collect();
        if items.is_empty() {
            return;
        }
        let actions: Vec<_> = items.iter().flat_map(crate::startup::delete_actions).collect();
        let summary = std::iter::once(fill(t("startup.confirm_summary"), &[("n", &items.len().to_string())])).chain(items.iter().map(|i| format!("  · {}  ({})", i.name, place(i)))).collect();
        super::confirm_and_run(ctx, "startup", t("startup.confirm_title").to_string(), summary, None, actions, None, false, |p, ctx, _| p.startup.load(ctx));
    }

    /// The browser's own extensions page for this extension; says where to go when the browser won't start
    fn open_page(&self, ctx: &mut Ctx, e: Ext) {
        ctx.modal(move |hwnd| {
            if !crate::extensions::open_page(&e) {
                crate::dlg::note(hwnd, t("startup.ext_page"), &fill(t("startup.ext_no_page"), &[("url", &crate::extensions::page_url(&e))]));
            }
            None
        });
    }

    fn ext_menu(&self, ctx: &mut Ctx, it: Item) {
        let Some(e) = ext(&it).cloned() else { return };
        ctx.modal(move |hwnd| {
            let reg = e.in_registry();
            let (folder, key) = (e.folder(), e.reg_key());
            let items = [
                (1, t("startup.enable"), reg && !it.enabled),
                (2, t("startup.disable"), reg && it.enabled),
                (3, t("common.delete"), reg),
                (0, "", true),
                (4, t("startup.ext_page"), true),
                (5, t("menu.open_folder"), folder.is_some()),
                (6, t("menu.regedit"), key.is_some()),
            ];
            let id = super::cursor_menu(hwnd, &items);
            match id {
                4 => {
                    if !crate::extensions::open_page(&e) {
                        crate::dlg::note(hwnd, t("startup.ext_page"), &fill(t("startup.ext_no_page"), &[("url", &crate::extensions::page_url(&e))]));
                    }
                }
                5 => super::open_folder(folder.as_ref()?),
                6 => crate::reg::jump(key.as_ref()?),
                1..=3 => {
                    return Some(Box::new(move |p: &mut Pages, ctx: &mut Ctx| match id {
                        1 => p.startup.switch(ctx, true),
                        2 => p.startup.switch(ctx, false),
                        _ => p.startup.delete(ctx),
                    }) as super::Done);
                }
                _ => {}
            }
            None
        });
    }

    fn service_menu(&self, ctx: &mut Ctx, it: Item) {
        let Some(s) = svc(&it).cloned() else { return };
        ctx.modal(move |hwnd| {
            let prog = it.program().filter(|p| p.exists());
            let items = [
                (1, t("startup.start_auto"), s.start != Start::Auto),
                (2, t("startup.start_delayed"), s.start != Start::Delayed),
                (3, t("startup.start_manual"), s.start != Start::Manual),
                (4, t("startup.start_disabled"), s.start != Start::Disabled),
                (0, "", true),
                (5, t("startup.svc_start"), !s.running()),
                (6, t("startup.svc_stop"), s.running()),
                (7, t("startup.svc_restart"), s.running()),
                (0, "", true),
                (8, t("menu.open_folder"), prog.is_some()),
                (9, t("menu.regedit"), true),
                (10, t("startup.services_msc"), true),
            ];
            let op = match super::cursor_menu(hwnd, &items) {
                1 => Op::Set(Start::Auto),
                2 => Op::Set(Start::Delayed),
                3 => Op::Set(Start::Manual),
                4 => Op::Set(Start::Disabled),
                5 => Op::Run(true),
                6 => Op::Run(false),
                7 => Op::Restart,
                8 => {
                    super::open_in_explorer(prog.as_ref()?);
                    return None;
                }
                9 => {
                    crate::reg::jump(&crate::services::key(&s.name));
                    return None;
                }
                10 => {
                    super::open_folder(std::path::Path::new("services.msc"));
                    return None;
                }
                _ => return None,
            };
            Some(Box::new(move |p: &mut Pages, ctx: &mut Ctx| p.startup.service(ctx, op)) as super::Done)
        });
    }
}

impl Page for StartupPage {
    fn icon(&self) -> u16 {
        0xE7E8
    }
    fn title(&self) -> &'static str {
        t("startup.title")
    }
    fn desc(&self) -> &'static str {
        t("startup.desc")
    }
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32) -> i32 {
        let th = ui.fonts.th;
        let n = |tab: usize| self.items.iter().filter(|i| tab_of(i) == tab && self.visible(i)).count();
        let labels = [
            format!("Windows ({})", n(WINDOWS)),
            format!("{} ({})", t("startup.task"), n(TASKS)),
            format!("{} ({})", t("startup.tab_menu"), n(MENU)),
            format!("{} ({})", t("startup.tab_services"), n(SERVICES)),
            format!("{} ({})", t("startup.tab_ext"), n(EXT)),
        ];
        let y = tabs(ui, f, x0, x1, y, &labels, self.tab, TAB) + th / 2;
        let h = row_h(ui.fonts);
        let sb = rect(x0, y, x0 + th * 15, y + h);
        f.rbox(sb, th as f32 * 0.25, Some(ui.pal.field), Some(ui.pal.line));
        self.search_rc.set(Some(sb));
        let any = !self.sel.is_empty() && !self.loading;
        let btns: Vec<(&str, Act, bool, bool)> = if self.tab == SERVICES {
            vec![
                (t("startup.start_auto"), Act::P(SVC_START_TYPE, 0), false, any),
                (t("startup.start_manual"), Act::P(SVC_START_TYPE, 1), false, any),
                (t("startup.start_disabled"), Act::P(SVC_START_TYPE, 2), false, any),
                (t("startup.svc_start"), Act::P(SVC_RUN, 0), false, any),
                (t("startup.svc_stop"), Act::P(SVC_STOP, 0), false, any),
                (t("common.refresh"), Act::P(REFRESH, 0), false, !self.loading),
            ]
        } else if self.tab == EXT {
            // only registry rows can be switched or deleted here; every row can open its browser's page
            let reg = !self.loading && self.selected_items().iter().any(|i| ext(i).is_some_and(Ext::in_registry));
            vec![
                (t("startup.enable"), Act::P(ENABLE, 0), false, reg),
                (t("startup.disable"), Act::P(DISABLE, 0), false, reg),
                (t("common.delete"), Act::P(DELETE, 0), false, reg),
                (t("startup.ext_page"), Act::P(EXT_PAGE, 0), false, any),
                (t("common.refresh"), Act::P(REFRESH, 0), false, !self.loading),
            ]
        } else {
            vec![
                (t("startup.enable"), Act::P(ENABLE, 0), false, any),
                (t("startup.disable"), Act::P(DISABLE, 0), false, any),
                (t("common.delete"), Act::P(DELETE, 0), false, any),
                (t("common.refresh"), Act::P(REFRESH, 0), false, !self.loading),
            ]
        };
        let x = buttons(ui, f, sb.right + th / 2, y, &btns);
        if !matches!(self.tab, WINDOWS | EXT) {
            toggle(ui, f, x + th / 2, y, t("startup.show_ms"), self.show_ms, Act::P(SHOW_MS, 0));
        }
        y + h
    }
    fn search_rect(&self) -> Option<RECT> {
        self.search_rc.get()
    }
    fn search_text(&self) -> String {
        self.query.clone()
    }
    fn search_hint(&self) -> &'static str {
        t("startup.search_hint")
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
    fn act(&mut self, ctx: &mut Ctx, id: u16, n: u32) {
        match id {
            REFRESH => self.load(ctx),
            ENABLE => self.switch(ctx, true),
            DISABLE => self.switch(ctx, false),
            DELETE => self.delete(ctx),
            SVC_START_TYPE => self.service(ctx, Op::Set([Start::Auto, Start::Manual, Start::Disabled][n as usize % 3])),
            SVC_RUN => self.service(ctx, Op::Run(true)),
            SVC_STOP => self.service(ctx, Op::Run(false)),
            EXT_PAGE => {
                if let Some(e) = self.selected_items().first().and_then(ext).cloned() {
                    self.open_page(ctx, e);
                }
            }
            SHOW_MS => {
                self.show_ms = !self.show_ms;
                let _ = crate::config::set_bool("show_ms_tasks", self.show_ms);
                // tasks are filtered while reading them; menu entries and services only in the view
                if self.tab == TASKS {
                    self.load(ctx);
                } else {
                    self.sel.clear();
                    self.rebuild();
                    ctx.refresh();
                }
            }
            TAB if n as usize != self.tab => {
                self.tab = n as usize;
                self.sel.clear();
                self.sort = (0, true);
                self.rebuild();
                ctx.fx.push(Fx::Columns);
            }
            _ => {}
        }
    }
    fn shown(&mut self, ctx: &mut Ctx) {
        self.load(ctx);
    }
    fn status(&self) -> String {
        if self.loading {
            return t("common.loading").to_string();
        }
        let off = self.view.iter().filter(|&&i| !self.items[i].enabled).count();
        if self.tab == SERVICES {
            let run = self.view.iter().filter(|&&i| svc(&self.items[i]).is_some_and(Svc::running)).count();
            return fill(t("startup.svc_status"), &[("n", &self.view.len().to_string()), ("run", &run.to_string()), ("off", &off.to_string())]);
        }
        if self.tab == EXT {
            let reg = self.view.iter().filter(|&&i| ext(&self.items[i]).is_some_and(Ext::in_registry)).count();
            return fill(t("startup.ext_status"), &[("n", &self.view.len().to_string()), ("reg", &reg.to_string())]);
        }
        // the right-click menu tab says what a row is and how to manage it
        let key = if self.tab == MENU { "startup.menu_status" } else { "startup.status" };
        fill(t(key), &[("n", &self.view.len().to_string()), ("off", &off.to_string())])
    }
    fn columns(&self, w: Which) -> Option<Vec<Column>> {
        (w == Which::Main).then(|| match self.tab {
            WINDOWS => vec![col("startup.col_name", 12), col("startup.col_enabled", 4), col("startup.col_location", 8), col("startup.col_publisher", 9), col("startup.col_user", 5), col("startup.col_command", 24), col("startup.col_file", 4)],
            TASKS => vec![col("startup.col_name", 12), col("startup.col_enabled", 4), col("startup.col_trigger", 5), col("startup.col_publisher", 9), col("startup.col_command", 24), col("startup.col_folder", 8), col("startup.col_file", 4)],
            MENU => vec![col("startup.col_name", 12), col("startup.col_enabled", 4), col("startup.col_type", 11), col("startup.col_publisher", 9), col("startup.col_user", 5), col("startup.col_command", 24), col("startup.col_file", 4)],
            EXT => vec![col("startup.col_name", 13), col("startup.col_enabled", 4), col("startup.col_browser", 7), col("startup.col_origin", 7), col("startup.col_version", 5), col("startup.col_location", 16), col("startup.col_id", 12)],
            // the command is one right-click away ("Open file location"): the description gets the room
            _ => vec![col("startup.col_name", 13), col("startup.col_start", 7), col("startup.col_state", 5), col("startup.col_publisher", 9), col("startup.col_desc", 22), col("startup.col_service", 8)],
        })
    }
    fn stretch_col(&self, _w: Which) -> usize {
        // the long one takes the spare width (command; a service's description), the name keeps its own
        match self.tab {
            TASKS | SERVICES => 4,
            _ => 5,
        }
    }
    fn rows(&self, w: Which) -> usize {
        if w == Which::Main { self.view.len() } else { 0 }
    }
    fn cell(&self, _w: Which, row: usize, col: usize) -> String {
        self.view.get(row).map(|&i| self.text(&self.items[i], col)).unwrap_or_default()
    }
    fn dim(&self, _w: Which, row: usize) -> bool {
        self.view.get(row).is_some_and(|&i| !self.items[i].enabled)
    }
    fn selected(&mut self, ctx: &mut Ctx, _w: Which, rows: &[usize]) {
        self.sel = rows.to_vec();
        ctx.redraw();
    }
    fn sort(&mut self, ctx: &mut Ctx, _w: Which, col: usize) {
        self.sort = if self.sort.0 == col { (col, !self.sort.1) } else { (col, true) };
        self.sel.clear();
        self.rebuild();
        ctx.refresh();
    }
    fn activate(&mut self, ctx: &mut Ctx, _w: Which, row: usize) {
        // double-click flips enabled / disabled (services: nothing, their start type is a choice of four;
        // a profile's extension: its browser's page, the only place it can be switched)
        if self.tab == SERVICES {
            return;
        }
        self.sel = vec![row];
        if let Some(e) = self.view.get(row).and_then(|&i| ext(&self.items[i])).filter(|e| !e.in_registry()).cloned() {
            return self.open_page(ctx, e);
        }
        let on = !self.view.get(row).is_some_and(|&i| self.items[i].enabled);
        self.switch(ctx, on);
    }
    fn menu(&mut self, ctx: &mut Ctx, _w: Which, rows: Vec<usize>) {
        self.sel = rows.clone();
        let Some(it) = rows.first().and_then(|&r| self.view.get(r)).map(|&i| self.items[i].clone()) else { return };
        if svc(&it).is_some() {
            return self.service_menu(ctx, it);
        }
        if ext(&it).is_some() {
            return self.ext_menu(ctx, it);
        }
        ctx.modal(move |hwnd| {
            let reg_key = match &it.source {
                Source::Reg { key, .. } | Source::Menu { key, .. } => Some(key.clone()),
                _ => None,
            };
            let prog = it.program().filter(|p| p.exists());
            let items = [
                (1, t("startup.enable"), !it.enabled && it.can_toggle()),
                (2, t("startup.disable"), it.enabled && it.can_toggle()),
                (3, t("common.delete"), true),
                (0, "", true),
                (4, t("menu.open_folder"), prog.is_some()),
                (5, t("menu.regedit"), reg_key.is_some()),
            ];
            let id = super::cursor_menu(hwnd, &items);
            match id {
                4 => super::open_in_explorer(prog.as_ref()?),
                5 => crate::reg::jump(reg_key.as_ref()?),
                1..=3 => {
                    return Some(Box::new(move |p: &mut Pages, ctx: &mut Ctx| match id {
                        1 => p.startup.switch(ctx, true),
                        2 => p.startup.switch(ctx, false),
                        _ => p.startup.delete(ctx),
                    }));
                }
                _ => {}
            }
            None
        });
    }
}
