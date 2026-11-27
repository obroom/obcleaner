//! New-menu page: the entries of Explorer's right-click "New" menu, sorted by name like the menu itself.
//! Disable / enable mark the ShellNew values the way ShellMenuNew does (lossless, applied at once, Explorer
//! refreshed); add puts a new type in the menu for the current user. ShellNew keys Explorer would never
//! show (empty ones, ones under a file type not in effect or missing) are hidden unless asked for.

use obui::card::Frame;

use super::{Act, Column, Ctx, Page, Pages, Ui, Which, buttons, col, row_h, toggle};
use crate::exec::{Action, Report, Status};
use crate::i18n::{fill, t};
use crate::reg::Key;
use crate::shellnew::{Item, Kind};

const ENABLE: u16 = 1;
const DISABLE: u16 = 2;
const ADD: u16 = 3;
const EXPLORER: u16 = 4;
const RELOAD: u16 = 5;
const SHOW_ALL: u16 = 6;
const EDIT: u16 = 7;
const DELETE: u16 = 8;

pub struct ShellNewPage {
    items: Vec<Item>,
    /// Shown rows: indices into `items`
    view: Vec<usize>,
    /// Selected rows (of `view`)
    sel: Vec<usize>,
    loading: bool,
    /// (column, ascending); starts on the menu name, the order the menu itself uses
    sort: (usize, bool),
    show_all: bool,
}

impl ShellNewPage {
    pub fn new() -> Self {
        ShellNewPage { items: Vec::new(), view: Vec::new(), sel: Vec::new(), loading: false, sort: (1, true), show_all: false }
    }

    fn load(&mut self, ctx: &mut Ctx) {
        self.loading = true;
        ctx.task(|| {
            let items = crate::shellnew::list();
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                let pg = &mut p.shellnew;
                pg.items = items;
                pg.loading = false;
                pg.sel.clear();
                pg.rebuild();
                ctx.refresh();
            })
        });
        ctx.refresh();
    }

    fn text(&self, it: &Item, col: usize) -> String {
        match col {
            0 => it.name.clone(),
            1 => it.ext.clone(),
            2 => it.kind_text(),
            3 => it.program.clone(),
            4 if it.packaged => t("shellnew.packaged").to_string(),
            4 if !it.in_menu => t("shellnew.not_shown").to_string(),
            5 if it.packaged => t("shellnew.package").to_string(),
            4 => t(if it.enabled { "startup.on" } else { "startup.off" }).to_string(),
            _ => it.location(),
        }
    }

    fn rebuild(&mut self) {
        let mut v: Vec<usize> = (0..self.items.len()).filter(|&i| self.show_all || self.items[i].in_menu).collect();
        let (c, asc) = self.sort;
        v.sort_by_cached_key(|&i| self.text(&self.items[i], c).to_lowercase());
        if !asc {
            v.reverse();
        }
        self.view = v;
    }

    fn picked(&self) -> Vec<&Item> {
        self.sel.iter().filter_map(|&r| self.view.get(r)).map(|&i| &self.items[i]).collect()
    }

    fn switch(&mut self, ctx: &mut Ctx, on: bool) {
        // entries Explorer never shows have nothing to switch
        let todo: Vec<(Vec<Key>, Vec<Action>)> = self.picked().into_iter().filter(|i| i.in_menu && !i.packaged && i.enabled != on).map(|i| (i.keys.clone(), crate::shellnew::toggle_actions(i, on))).collect();
        if todo.is_empty() {
            return;
        }
        let counts: Vec<usize> = todo.iter().map(|(_, a)| a.len()).collect();
        let acts = todo.iter().flat_map(|(_, a)| a.clone()).collect();
        // only the rows whose renames all went through change; no reload (that takes a second or two)
        run(ctx, acts, move |pg, _ctx, rep| {
            for ((keys, _), _) in todo.iter().zip(rep.all_done(&counts)).filter(|(_, ok)| *ok) {
                if let Some(it) = pg.items.iter_mut().find(|i| &i.keys == keys) {
                    it.enabled = on;
                }
            }
        });
    }

    /// The first selected entry, when it is one this page can edit or delete
    fn first(&self) -> Option<&Item> {
        self.picked().into_iter().next().filter(|i| !i.packaged)
    }

    fn edit(&mut self, ctx: &mut Ctx) {
        let Some(it) = self.first().filter(|i| i.in_menu).cloned() else { return };
        ctx.modal(move |hwnd| {
            let cur = match &it.kind {
                Kind::FileName(f) => f.clone(),
                Kind::NullFile => String::new(),
                _ => {
                    crate::dlg::note(hwnd, t("shellnew.edit_title"), &fill(t("shellnew.edit_fixed"), &[("name", &it.name), ("kind", &it.kind_text())]));
                    return None;
                }
            };
            let own = crate::shellnew::own_type(&it.ext);
            let mut fields = vec![crate::dlg::Field { label: t("shellnew.template").into(), value: cur.clone(), browse: crate::dlg::Browse::File }];
            let mut lines = vec![fill(t("shellnew.edit_text"), &[("name", &it.name), ("ext", &it.ext)])];
            if own.is_some() {
                fields.insert(0, crate::dlg::Field { label: t("shellnew.edit_name").into(), value: it.name.clone(), ..Default::default() });
            } else {
                lines.push(t("shellnew.name_fixed").into());
            }
            let spec = crate::dlg::Spec { title: t("shellnew.edit_title").into(), lines, fields, ok: t("shellnew.edit_ok").into(), ..Default::default() };
            let out = crate::dlg::show(hwnd, &spec)?;
            let tpl = out.fields.last()?.trim().to_string();
            let name = own.as_ref().map(|_| out.fields[0].trim().to_string()).filter(|n| !n.is_empty() && *n != it.name);
            let mut acts = Vec::new();
            if tpl != cur {
                acts.extend(crate::shellnew::edit_actions(&it, &tpl));
            }
            if let (Some(k), Some(n)) = (&own, &name) {
                acts.extend(crate::shellnew::rename_actions(k, n));
            }
            if acts.is_empty() {
                return None;
            }
            Some(Box::new(move |_p: &mut Pages, ctx: &mut Ctx| {
                run(ctx, acts, move |pg, ctx, rep| {
                    if rep.count(Status::Done) < rep.outcomes.len() {
                        return pg.load(ctx);
                    }
                    if let Some(x) = pg.items.iter_mut().find(|i| i.keys == it.keys) {
                        x.kind = if tpl.is_empty() { Kind::NullFile } else { Kind::FileName(tpl) };
                        if let Some(n) = name {
                            x.name = n;
                        }
                    }
                    pg.rebuild();
                });
            }) as super::Done)
        });
    }

    fn delete(&mut self, ctx: &mut Ctx) {
        let Some(it) = self.first().cloned() else { return };
        ctx.modal(move |hwnd| {
            if !crate::dlg::ask(hwnd, t("shellnew.delete_title"), &fill(t("shellnew.delete_text"), &[("name", &it.name), ("ext", &it.ext)]), None, t("common.delete")) {
                return None;
            }
            let acts = crate::shellnew::delete_actions(&it);
            Some(Box::new(move |_p: &mut Pages, ctx: &mut Ctx| {
                run(ctx, acts, move |pg, _ctx, rep| {
                    if rep.count(Status::Done) == rep.outcomes.len() {
                        pg.items.retain(|i| i.keys != it.keys);
                        pg.sel.clear();
                        pg.rebuild();
                    }
                });
            }) as super::Done)
        });
    }

    fn add(&mut self, ctx: &mut Ctx) {
        ctx.modal(|hwnd| {
            let spec = crate::dlg::Spec {
                title: t("shellnew.add_title").into(),
                lines: vec![t("shellnew.add_text").into()],
                fields: vec![
                    crate::dlg::Field { label: t("shellnew.ext").into(), ..Default::default() },
                    crate::dlg::Field { label: t("shellnew.name").into(), ..Default::default() },
                    crate::dlg::Field { label: t("shellnew.template").into(), browse: crate::dlg::Browse::File, ..Default::default() },
                ],
                ok: t("shellnew.add_ok").into(),
                ..Default::default()
            };
            let out = crate::dlg::show(hwnd, &spec)?;
            let ext = out.fields[0].trim().trim_start_matches('.').to_string();
            if ext.is_empty() || ext.contains(['\\', '/', ' ', '.', '*', '?']) {
                crate::dlg::note(hwnd, t("shellnew.add_title"), t("shellnew.bad_ext"));
                return None;
            }
            let name = out.fields[1].trim().to_string();
            let tpl = out.fields[2].trim().to_string();
            let tpl = (!tpl.is_empty()).then(|| std::path::PathBuf::from(tpl));
            let acts = crate::shellnew::add_actions(&ext, &name, tpl.as_deref());
            Some(Box::new(move |_p: &mut Pages, ctx: &mut Ctx| run(ctx, acts, |pg, ctx, _| pg.load(ctx))) as super::Done)
        });
    }
}

/// Carry out `acts` on a worker, have Explorer rebuild its menu, then update the page with `then`;
/// anything that did not go through is reported
fn run(ctx: &mut Ctx, acts: Vec<Action>, then: impl FnOnce(&mut ShellNewPage, &mut Ctx, &Report) + Send + 'static) {
    ctx.task(move || {
        let rep = crate::exec::run(&acts, crate::exec::DeleteMode::Recycle, false, "shellnew");
        crate::shellnew::refresh_explorer();
        Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
            then(&mut p.shellnew, ctx, &rep);
            if rep.count(Status::Done) < rep.outcomes.len() {
                ctx.modal(move |h| {
                    crate::dlg::report(h, &rep);
                    None
                });
            }
            ctx.refresh();
        })
    });
}

impl Page for ShellNewPage {
    fn icon(&self) -> u16 {
        0xE8A5
    }
    fn title(&self) -> &'static str {
        t("shellnew.title")
    }
    fn desc(&self) -> &'static str {
        t("shellnew.desc")
    }
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, _x1: i32, y: i32) -> i32 {
        let any = !self.sel.is_empty() && !self.loading;
        let one = !self.loading && self.first().is_some_and(|i| i.in_menu);
        let x = buttons(
            ui,
            f,
            x0,
            y,
            &[
                (t("startup.disable"), Act::P(DISABLE, 0), false, any),
                (t("startup.enable"), Act::P(ENABLE, 0), false, any),
                (t("shellnew.edit"), Act::P(EDIT, 0), false, one),
                (t("shellnew.add"), Act::P(ADD, 0), false, true),
                (t("shellnew.refresh_explorer"), Act::P(EXPLORER, 0), false, true),
                (t("common.refresh"), Act::P(RELOAD, 0), false, !self.loading),
            ],
        );
        let hidden = self.items.iter().filter(|i| !i.in_menu).count();
        toggle(ui, f, x + ui.fonts.th / 2, y, &fill(t("shellnew.show_all"), &[("n", &hidden.to_string())]), self.show_all, Act::P(SHOW_ALL, 0));
        y + row_h(ui.fonts)
    }
    fn act(&mut self, ctx: &mut Ctx, id: u16, _n: u32) {
        match id {
            ENABLE => self.switch(ctx, true),
            DISABLE => self.switch(ctx, false),
            ADD => self.add(ctx),
            EDIT => self.edit(ctx),
            DELETE => self.delete(ctx),
            EXPLORER => crate::shellnew::refresh_explorer(),
            RELOAD => self.load(ctx),
            SHOW_ALL => {
                self.show_all = !self.show_all;
                self.sel.clear();
                self.rebuild();
                ctx.refresh();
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
        if let Some(p) = self.picked().into_iter().find(|i| i.packaged) {
            return fill(t("shellnew.packaged_note"), &[("name", &p.name)]);
        }
        let menu: Vec<&Item> = self.items.iter().filter(|i| i.in_menu).collect();
        let off = menu.iter().filter(|i| !i.enabled).count();
        fill(t("shellnew.status"), &[("n", &menu.len().to_string()), ("off", &off.to_string())])
    }
    fn columns(&self, w: Which) -> Option<Vec<Column>> {
        (w == Which::Main).then(|| vec![col("shellnew.col_name", 15), col("shellnew.col_ext", 6), col("shellnew.col_kind", 14), col("shellnew.col_program", 18), col("shellnew.col_state", 5), col("shellnew.col_where", 7)])
    }
    fn stretch_col(&self, _w: Which) -> usize {
        3
    }
    fn rows(&self, w: Which) -> usize {
        if w == Which::Main { self.view.len() } else { 0 }
    }
    fn cell(&self, _w: Which, row: usize, col: usize) -> String {
        self.view.get(row).map(|&i| self.text(&self.items[i], col)).unwrap_or_default()
    }
    fn dim(&self, _w: Which, row: usize) -> bool {
        self.view.get(row).is_some_and(|&i| !self.items[i].enabled || !self.items[i].in_menu)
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
    fn menu(&mut self, ctx: &mut Ctx, _w: Which, rows: Vec<usize>) {
        self.sel = rows.clone();
        let Some(it) = rows.first().and_then(|&r| self.view.get(r)).map(|&i| self.items[i].clone()) else { return };
        ctx.modal(move |hwnd| {
            let fixed = it.packaged || !it.in_menu;
            let items = [
                (4, t("shellnew.edit"), !fixed),
                (2, t("startup.disable"), !fixed && it.enabled),
                (1, t("startup.enable"), !fixed && !it.enabled),
                (0, "", true),
                (5, t("shellnew.delete"), !it.packaged),
                (0, "", true),
                (3, t("menu.regedit"), !it.keys.is_empty()),
            ];
            let id = super::cursor_menu(hwnd, &items);
            let act: fn(&mut ShellNewPage, &mut Ctx) = match id {
                3 => {
                    crate::reg::jump(it.keys.first()?);
                    return None;
                }
                1 => |pg, ctx| pg.switch(ctx, true),
                2 => |pg, ctx| pg.switch(ctx, false),
                4 => ShellNewPage::edit,
                5 => ShellNewPage::delete,
                _ => return None,
            };
            Some(Box::new(move |p: &mut Pages, ctx: &mut Ctx| act(&mut p.shellnew, ctx)) as super::Done)
        });
    }
    /// Double-click: edit (switching is a button / menu away; a stray double-click shouldn't change the menu)
    fn activate(&mut self, ctx: &mut Ctx, _w: Which, row: usize) {
        self.sel = vec![row];
        self.edit(ctx);
    }
}
