//! Unlock page, made for someone who just can't delete a file: while empty it is one big "drop it here" card;
//! with files it shows the files on the left, who holds them on the right (in plain words), and one row of
//! actions: Unlock, Unlock and delete, More… (rename / move / copy after unlocking, end the programs, delete
//! on reboot, add more). The Explorer menu switch lives on the settings page.

use std::path::PathBuf;

use obui::card::{CENTER_MID, Frame, button_w, rect};

use super::{Act, Column, Ctx, Fx, Page, Pages, Ui, Which, buttons, col, row_h};
use crate::i18n::{fill, t};
use crate::unlock::After;

const ADD_FILES: u16 = 1;
const ADD_DIRS: u16 = 2;
const CLEAR: u16 = 3;
const UNLOCK: u16 = 4;
const UNLOCK_DELETE: u16 = 5;
const MORE: u16 = 6;

#[derive(Clone, Copy, PartialEq)]
enum Next {
    Nothing,
    Delete,
    Rename,
    Move,
    Copy,
}

pub struct UnlockPage {
    targets: Vec<PathBuf>,
    lockers: Vec<obunlock::Locker>,
    sel: Vec<usize>,
    scanning: bool,
    scanned: bool,
}

impl UnlockPage {
    pub fn new() -> Self {
        UnlockPage { targets: Vec::new(), lockers: Vec::new(), sel: Vec::new(), scanning: false, scanned: false }
    }

    fn scan(&mut self, ctx: &mut Ctx) {
        if self.targets.is_empty() {
            self.lockers.clear();
            self.scanned = false;
            ctx.refresh();
            return;
        }
        self.scanning = true;
        let targets = self.targets.clone();
        ctx.task(move || {
            let mut found = obunlock::find_lockers(&targets);
            found.sort_by_key(|l| (l.name.to_lowercase(), l.pid));
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                let pg = &mut p.unlock;
                pg.lockers = found;
                pg.scanning = false;
                pg.scanned = true;
                pg.sel.clear();
                ctx.refresh();
            })
        });
        ctx.refresh();
    }

    /// The target list changed between empty (the drop card) and not (the two lists): columns come and go
    fn set_targets(&mut self, ctx: &mut Ctx, targets: Vec<PathBuf>) {
        let was_empty = self.targets.is_empty();
        self.targets = targets;
        if was_empty != self.targets.is_empty() {
            ctx.fx.push(Fx::Columns);
        }
        self.scan(ctx);
    }

    fn add(&mut self, ctx: &mut Ctx, paths: Vec<PathBuf>) {
        let mut all = self.targets.clone();
        for p in paths {
            if !all.iter().any(|t| t.as_os_str().eq_ignore_ascii_case(p.as_os_str())) {
                all.push(p);
            }
        }
        self.set_targets(ctx, all);
    }

    /// Release (kill=false: close what can be closed, end what has to be) or end (kill=true) these lockers,
    /// then the follow-up on the targets
    fn run(&mut self, ctx: &mut Ctx, which: Vec<obunlock::Locker>, kill: bool, next: Next) {
        let mut actions = crate::unlock::release_actions(&which, kill);
        let targets = self.targets.clone();
        let ends = actions.iter().filter(|a| matches!(a, crate::exec::Action::Kill { .. })).count();
        let risky: Vec<String> = which.iter().filter(|l| crate::unlock::risky(l)).map(|l| format!("{} ({})", l.name, l.pid)).collect();
        ctx.modal(move |hwnd| {
            // the follow-up may need a name or a folder first
            let after = match next {
                Next::Nothing => After::Nothing,
                Next::Delete => After::Delete,
                Next::Rename => {
                    if targets.len() != 1 {
                        crate::dlg::note(hwnd, t("unlock.rename"), t("unlock.rename_one"));
                        return None;
                    }
                    let cur = targets[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let spec = crate::dlg::Spec { title: t("unlock.rename").into(), fields: vec![crate::dlg::Field { label: t("unlock.new_name").into(), value: cur, ..Default::default() }], ok: t("common.ok").into(), ..Default::default() };
                    let name = crate::dlg::show(hwnd, &spec)?.fields.into_iter().next().unwrap_or_default();
                    if name.trim().is_empty() || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
                        return None;
                    }
                    After::Rename(name.trim().to_string())
                }
                Next::Move => After::Move(crate::dlg::pick_folder(hwnd)?),
                Next::Copy => After::Copy(crate::dlg::pick_folder(hwnd)?),
            };
            actions.extend(crate::unlock::after_actions(&targets, &after));
            if actions.is_empty() {
                return None;
            }
            let mut summary = vec![fill(t("unlock.confirm_summary"), &[("n", &which.len().to_string()), ("kill", &ends.to_string())])];
            summary.extend(actions.iter().map(|a| format!("  · {}", a.describe())));
            let warn = (!risky.is_empty()).then(|| fill(t("unlock.warn_critical"), &[("names", &risky.join(", "))]));
            Some(Box::new(move |_p: &mut Pages, ctx: &mut Ctx| {
                super::confirm_and_run(ctx, "unlock", t("unlock.confirm_title").to_string(), summary, warn, actions, None, false, |p, ctx, _| {
                    // targets that were moved / deleted are gone: drop them, rescan the rest
                    let left = p.unlock.targets.iter().filter(|t| t.exists()).cloned().collect();
                    p.unlock.set_targets(ctx, left);
                });
            }))
        });
    }

    fn selected_lockers(&self) -> Vec<obunlock::Locker> {
        self.sel.iter().filter_map(|&i| self.lockers.get(i).cloned()).collect()
    }

    fn pick(ctx: &mut Ctx, dirs: bool) {
        ctx.modal(move |hwnd| {
            let paths = crate::dlg::open_files(hwnd, dirs);
            (!paths.is_empty()).then(|| Box::new(move |p: &mut Pages, ctx: &mut Ctx| p.unlock.add(ctx, paths)) as super::Done)
        });
    }

    /// Everything that is not one of the three main buttons
    fn more(&mut self, ctx: &mut Ctx) {
        let (has_lock, one) = (!self.lockers.is_empty(), self.targets.len() == 1);
        ctx.modal(move |hwnd| {
            let items = [
                (1, t("unlock.then_rename"), one),
                (2, t("unlock.then_move"), true),
                (3, t("unlock.then_copy"), true),
                (0, "", true),
                (4, t("unlock.kill_all"), has_lock),
                (5, t("unlock.reboot"), true),
                (0, "", true),
                (6, t("unlock.add_files"), true),
                (7, t("unlock.add_dirs"), true),
                (8, t("unlock.rescan"), true),
            ];
            let id = super::cursor_menu(hwnd, &items);
            (id != 0).then(|| {
                Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                    let pg = &mut p.unlock;
                    let all = pg.lockers.clone();
                    match id {
                        1 => pg.run(ctx, all, false, Next::Rename),
                        2 => pg.run(ctx, all, false, Next::Move),
                        3 => pg.run(ctx, all, false, Next::Copy),
                        4 => pg.run(ctx, all, true, Next::Nothing),
                        5 => {
                            let actions: Vec<_> = pg.targets.iter().map(|p| crate::exec::Action::DeleteOnReboot(p.clone())).collect();
                            let summary = std::iter::once(t("unlock.reboot_text").to_string()).chain(pg.targets.iter().map(|p| format!("  · {}", p.display()))).collect();
                            super::confirm_and_run(ctx, "unlock", t("unlock.reboot").to_string(), summary, None, actions, None, false, |_, _, _| {});
                        }
                        6 | 7 => Self::pick(ctx, id == 7),
                        _ => pg.scan(ctx),
                    }
                }) as super::Done
            })
        });
    }
}

impl Page for UnlockPage {
    fn icon(&self) -> u16 {
        0xE785
    }
    fn title(&self) -> &'static str {
        t("unlock.title")
    }
    fn desc(&self) -> &'static str {
        t("unlock.desc")
    }
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32) -> i32 {
        let (th, h) = (ui.fonts.th, row_h(ui.fonts));
        if self.targets.is_empty() {
            // nothing yet: one card that says what to do
            let card = rect(x0, y, x1, y + th * 15);
            f.rbox(card, th as f32 * 0.4, Some(ui.pal.card), Some(ui.pal.line));
            let mut cy = card.top + th * 2;
            f.glyph(rect(x0, cy, x1, cy + th * 2), 0xE785, ui.fonts.icon, ui.pal.accent);
            cy += th * 3;
            f.text(rect(x0, cy, x1, cy + th * 3 / 2), t("unlock.drop_title"), ui.fonts.strong, ui.pal.fg, CENTER_MID);
            cy += th * 3 / 2;
            f.text(rect(x0, cy, x1, cy + th * 3 / 2), t("unlock.drop_text"), ui.fonts.body, ui.pal.dim, CENTER_MID);
            cy += th * 5 / 2;
            let (a, b) = (t("unlock.add_files"), t("unlock.add_dirs"));
            let w = button_w(ui.fonts, a) + th / 2 + button_w(ui.fonts, b);
            buttons(ui, f, (x0 + x1 - w) / 2, cy, &[(a, Act::P(ADD_FILES, 0), true, true), (b, Act::P(ADD_DIRS, 0), false, true)]);
            cy += h + th;
            f.text(rect(x0, cy, x1, cy + th * 3 / 2), t("unlock.drop_menu"), ui.fonts.small, ui.pal.dim, CENTER_MID);
            return card.bottom;
        }
        let idle = !self.scanning;
        buttons(
            ui,
            f,
            x0,
            y,
            &[
                (t("unlock.unlock"), Act::P(UNLOCK, 0), true, idle && !self.lockers.is_empty()),
                (t("unlock.unlock_delete"), Act::P(UNLOCK_DELETE, 0), false, idle),
                (t("unlock.more"), Act::P(MORE, 0), false, idle),
                (t("unlock.clear"), Act::P(CLEAR, 0), false, true),
            ],
        );
        y + h
    }
    fn act(&mut self, ctx: &mut Ctx, id: u16, _n: u32) {
        match id {
            ADD_FILES | ADD_DIRS => Self::pick(ctx, id == ADD_DIRS),
            CLEAR => self.set_targets(ctx, Vec::new()),
            UNLOCK => {
                let l = self.lockers.clone();
                self.run(ctx, l, false, Next::Nothing);
            }
            UNLOCK_DELETE => {
                let l = self.lockers.clone();
                self.run(ctx, l, false, Next::Delete);
            }
            MORE => self.more(ctx),
            _ => {}
        }
    }
    fn dropped(&mut self, ctx: &mut Ctx, paths: Vec<PathBuf>) {
        self.add(ctx, paths);
    }
    fn status(&self) -> String {
        if self.scanning {
            return t("unlock.scanning").to_string();
        }
        if self.targets.is_empty() {
            return String::new();
        }
        if self.scanned && self.lockers.is_empty() {
            return t("unlock.free").to_string();
        }
        let procs = {
            let mut v: Vec<u32> = self.lockers.iter().map(|l| l.pid).collect();
            v.sort();
            v.dedup();
            v.len()
        };
        fill(t("unlock.status"), &[("procs", &procs.to_string())])
    }
    fn columns(&self, w: Which) -> Option<Vec<Column>> {
        // the drop card stands alone until there is something to show
        if self.targets.is_empty() {
            return None;
        }
        Some(match w {
            Which::Side => vec![col("unlock.col_target", 24)],
            Which::Main => vec![col("unlock.col_process", 11), col("unlock.col_kind", 13), col("unlock.col_file", 18)],
        })
    }
    fn stretch_col(&self, w: Which) -> usize {
        if w == Which::Main { 2 } else { 0 }
    }
    fn side_width(&self) -> i32 {
        19
    }
    fn rows(&self, w: Which) -> usize {
        match w {
            Which::Side => self.targets.len(),
            Which::Main => self.lockers.len(),
        }
    }
    fn cell(&self, w: Which, row: usize, col: usize) -> String {
        match w {
            // name first: long paths lose their end to the ellipsis
            Which::Side => self.targets.get(row).map(|p| format!("{}  ·  {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()), p.parent().map(|d| d.display().to_string()).unwrap_or_default())).unwrap_or_default(),
            Which::Main => {
                let Some(l) = self.lockers.get(row) else { return String::new() };
                match col {
                    0 => l.name.clone(),
                    // what unlocking will do follows from this: let go of the file, or end the program
                    1 => t(match l.kind {
                        obunlock::LockKind::Handle => "unlock.kind_handle",
                        obunlock::LockKind::Image => "unlock.kind_image",
                        obunlock::LockKind::InUse => "unlock.kind_inuse",
                    })
                    .to_string(),
                    _ => self.targets.get(l.target).map(|p| p.display().to_string()).unwrap_or_default(),
                }
            }
        }
    }
    fn selected(&mut self, ctx: &mut Ctx, w: Which, rows: &[usize]) {
        if w == Which::Main {
            self.sel = rows.to_vec();
            ctx.redraw();
        }
    }
    fn menu(&mut self, ctx: &mut Ctx, w: Which, rows: Vec<usize>) {
        if w == Which::Side {
            // take files off the list
            let keep = self.targets.iter().enumerate().filter(|(i, _)| !rows.contains(i)).map(|(_, p)| p.clone()).collect();
            return self.set_targets(ctx, keep);
        }
        self.sel = rows;
        let prog = self.sel.first().and_then(|&i| self.lockers.get(i)).and_then(|l| obunlock::process_image_path(l.pid)).map(PathBuf::from);
        ctx.modal(move |hwnd| {
            let id = super::cursor_menu(hwnd, &[(1, t("unlock.release"), true), (2, t("unlock.kill"), true), (0, "", true), (3, t("menu.open_folder"), prog.is_some())]);
            if id == 3 {
                super::open_in_explorer(prog.as_ref()?);
                return None;
            }
            (id > 0).then(|| {
                Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                    let l = p.unlock.selected_lockers();
                    p.unlock.run(ctx, l, id == 2, Next::Nothing);
                }) as super::Done
            })
        });
    }
}
