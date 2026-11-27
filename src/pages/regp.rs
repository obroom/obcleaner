//! Registry page: on the left "All" plus the five kinds of dead entries (tick = scan and fix that kind),
//! on the right what was found — everything, or one kind when it is selected on the left.
//! Every fix is backed up to a .reg first (exec.rs); the review dialog can also export one anywhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use obui::card::Frame;

use super::{Act, Column, Ctx, Page, Pages, Ui, Which, buttons, col, row_h};
use crate::i18n::{fill, t, ts};
use crate::regclean::{KINDS, Problem};

const SCAN: u16 = 1;
const FIX: u16 = 2;
const BACKUPS: u16 = 3;

struct Group {
    on: bool,
    found: Option<Vec<(Problem, bool)>>,
    scanning: bool,
}

pub struct RegPage {
    groups: Vec<Group>,
    /// Side row: 0 = all, k = KINDS[k - 1]
    sel: usize,
    /// Main list rows: (group, index in its found list)
    view: Vec<(usize, usize)>,
    cancel: Arc<AtomicBool>,
}

impl RegPage {
    pub fn new() -> Self {
        RegPage { groups: KINDS.iter().map(|_| Group { on: true, found: None, scanning: false }).collect(), sel: 0, view: Vec::new(), cancel: Arc::new(AtomicBool::new(false)) }
    }

    fn rebuild(&mut self) {
        self.view = self
            .groups
            .iter()
            .enumerate()
            .filter(|(g, grp)| grp.on && (self.sel == 0 || self.sel == g + 1))
            .flat_map(|(g, grp)| (0..grp.found.as_ref().map_or(0, |v| v.len())).map(move |i| (g, i)))
            .collect();
    }

    fn scan(&mut self, ctx: &mut Ctx) {
        self.cancel.store(false, Ordering::Relaxed);
        for (i, g) in self.groups.iter_mut().enumerate() {
            if !g.on || g.scanning {
                continue;
            }
            g.scanning = true;
            g.found = None;
            let cancel = self.cancel.clone();
            let kind = KINDS[i];
            ctx.task(move || {
                let found = crate::regclean::scan(kind, &cancel);
                Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                    let g = &mut p.regp.groups[i];
                    g.scanning = false;
                    g.found = Some(found.into_iter().map(|x| (x, true)).collect());
                    p.regp.rebuild();
                    ctx.refresh();
                })
            });
        }
        self.rebuild();
        ctx.refresh();
    }

    fn picked(&self) -> Vec<&Problem> {
        self.groups.iter().filter(|g| g.on).flat_map(|g| g.found.iter().flatten().filter(|(_, on)| *on).map(|(p, _)| p)).collect()
    }

    fn fix(&mut self, ctx: &mut Ctx) {
        let picked = self.picked();
        if picked.is_empty() {
            return;
        }
        let actions: Vec<_> = picked.iter().map(|p| p.action.clone()).collect();
        let summary = vec![fill(t("reg.confirm_summary"), &[("n", &actions.len().to_string())]), t("reg.backup_note").to_string()];
        super::confirm_and_run(ctx, "registry", t("reg.confirm_title").to_string(), summary, None, actions, None, false, |p, ctx, _| {
            // file associations / what opens a folder may have changed: Explorer drops its cached copy
            crate::shellnew::refresh_explorer();
            p.regp.scan(ctx)
        });
    }

    fn row(&self, r: usize) -> Option<(usize, &(Problem, bool))> {
        let &(g, i) = self.view.get(r)?;
        Some((g, self.groups[g].found.as_ref()?.get(i)?))
    }

    fn count(&self, g: usize) -> String {
        let grp = &self.groups[g];
        if grp.scanning { "…".into() } else { grp.found.as_ref().map_or("-".into(), |v| v.len().to_string()) }
    }
}

impl Page for RegPage {
    fn icon(&self) -> u16 {
        0xE90F
    }
    fn title(&self) -> &'static str {
        t("reg.title")
    }
    fn desc(&self) -> &'static str {
        t("reg.desc")
    }
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, _x1: i32, y: i32) -> i32 {
        let busy = self.groups.iter().any(|g| g.scanning);
        let n = self.picked().len();
        let scanned = self.groups.iter().any(|g| g.found.is_some());
        let fix = fill(t("reg.fix_n"), &[("n", &n.to_string())]);
        buttons(ui, f, x0, y, &[(t("reg.scan"), Act::P(SCAN, 0), !scanned, !busy), (fix.as_str(), Act::P(FIX, 0), scanned, !busy && n > 0), (t("reg.open_backups"), Act::P(BACKUPS, 0), false, true)]);
        y + row_h(ui.fonts)
    }
    fn act(&mut self, ctx: &mut Ctx, id: u16, _n: u32) {
        match id {
            SCAN => self.scan(ctx),
            FIX => self.fix(ctx),
            BACKUPS => {
                let d = crate::brand::backup_dir();
                let _ = std::fs::create_dir_all(&d);
                super::open_folder(&d);
            }
            _ => {}
        }
    }
    fn status(&self) -> String {
        if self.groups.iter().any(|g| g.scanning) {
            return t("reg.scanning").to_string();
        }
        if self.sel == 0 {
            if self.groups.iter().all(|g| g.found.is_none()) {
                return t("reg.hint").to_string();
            }
            return fill(t("reg.status_all"), &[("n", &self.view.len().to_string()), ("picked", &self.picked().len().to_string())]);
        }
        ts(&format!("reg.desc_{}", KINDS[self.sel - 1].id()))
    }
    fn columns(&self, w: Which) -> Option<Vec<Column>> {
        Some(match w {
            Which::Side => vec![col("reg.col_kind", 13), super::col_r("reg.col_count", 5)],
            Which::Main => vec![col("reg.col_entry", 28), col("reg.col_kind", 7), col("reg.col_target", 14)],
        })
    }
    fn side_width(&self) -> i32 {
        20
    }
    fn has_checks(&self, _w: Which) -> bool {
        true
    }
    fn side_selected(&self) -> Option<usize> {
        Some(self.sel)
    }
    fn rows(&self, w: Which) -> usize {
        match w {
            Which::Side => self.groups.len() + 1,
            Which::Main => self.view.len(),
        }
    }
    fn cell(&self, w: Which, row: usize, col: usize) -> String {
        match w {
            Which::Side if row == 0 => {
                if col == 0 {
                    t("reg.all").to_string()
                } else if self.groups.iter().all(|g| g.found.is_none() && !g.scanning) {
                    "-".into()
                } else {
                    self.groups.iter().filter(|g| g.on).map(|g| g.found.as_ref().map_or(0, |v| v.len())).sum::<usize>().to_string()
                }
            }
            Which::Side => match col {
                0 => ts(&format!("reg.kind_{}", KINDS[row - 1].id())),
                _ => self.count(row - 1),
            },
            Which::Main => self
                .row(row)
                .map(|(g, (p, _))| match col {
                    0 => p.label.clone(),
                    1 => ts(&format!("reg.kind_{}", KINDS[g].id())),
                    _ => p.detail.clone(),
                })
                .unwrap_or_default(),
        }
    }
    fn checked(&self, w: Which, row: usize) -> Option<bool> {
        match w {
            Which::Side if row == 0 => None,
            Which::Side => self.groups.get(row - 1).map(|g| g.on),
            Which::Main => self.row(row).map(|(_, (_, on))| *on),
        }
    }
    fn set_checked(&mut self, _ctx: &mut Ctx, w: Which, row: usize, on: bool) {
        match w {
            Which::Side if row == 0 => {}
            Which::Side => {
                if let Some(g) = self.groups.get_mut(row - 1) {
                    g.on = on;
                }
                self.rebuild();
            }
            Which::Main => {
                if let Some(&(g, i)) = self.view.get(row)
                    && let Some((_, o)) = self.groups[g].found.as_mut().and_then(|v| v.get_mut(i))
                {
                    *o = on;
                }
            }
        }
    }
    fn selected(&mut self, ctx: &mut Ctx, w: Which, rows: &[usize]) {
        if w == Which::Side
            && let Some(&r) = rows.first()
            && r != self.sel
        {
            self.sel = r;
            self.rebuild();
            ctx.refresh();
        }
    }
    fn menu(&mut self, ctx: &mut Ctx, w: Which, rows: Vec<usize>) {
        if w != Which::Main || rows.is_empty() {
            return;
        }
        let Some((_, (p, _))) = self.row(rows[0]) else { return };
        let target = match &p.action {
            crate::exec::Action::DeleteKey(k) | crate::exec::Action::DeleteValue(k, _) => Some(k.clone()),
            _ => None,
        };
        let file = match &p.action {
            crate::exec::Action::Delete { path, .. } => Some(path.clone()),
            _ => None,
        };
        ctx.modal(move |hwnd| {
            let items = [(1, t("menu.regedit"), target.is_some()), (2, t("menu.open_folder"), file.is_some())];
            match super::cursor_menu(hwnd, &items) {
                1 => crate::reg::jump(target.as_ref()?),
                2 => super::open_in_explorer(file.as_ref()?),
                _ => {}
            }
            None
        });
    }
}
