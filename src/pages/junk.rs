//! Junk page: "All" plus the categories (system + browsers) on the left with check boxes; on the right
//! everything found, or one category when it is selected. Scan → untick what to keep → Clean (review
//! dialog) → report → rescan.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use obui::card::{Frame, LEFT_MID, RIGHT_MID, rect};
use obui::win::blend;
use windows::Win32::Foundation::{COLORREF, RECT};

use super::{Act, Branch, Column, Ctx, Page, Pages, Tone, Ui, Which, buttons, col, col_r, row_h};
use crate::i18n::{fill, t};
use crate::junk::{Category, Drive, Entry, GROUPS, Group, size_text};

/// Explorer's colour for a nearly full drive
const FULL: COLORREF = COLORREF(0x002626DA);

const SCAN: u16 = 1;
const CLEAN: u16 = 2;
const STOP: u16 = 3;
const ALL: u16 = 4;
const RECOMMEND: u16 = 5;

/// "· Cookies (Chrome, Edge): what it costs", one line per risky kind of data
fn risk_lines<'a>(cats: impl Iterator<Item = &'a Category>) -> Vec<String> {
    // (name, risk, browsers it is ticked for)
    let mut groups: Vec<(&str, &str, Vec<&str>)> = Vec::new();
    for c in cats.filter(|c| !c.risk.is_empty()) {
        match groups.iter_mut().find(|(n, r, _)| *n == c.name && *r == c.risk) {
            Some((_, _, subs)) => subs.push(&c.sub),
            None => groups.push((&c.name, &c.risk, vec![&c.sub])),
        }
    }
    groups
        .into_iter()
        .map(|(name, risk, subs)| {
            let subs: Vec<&str> = subs.into_iter().filter(|s| !s.is_empty()).collect();
            let what = if subs.is_empty() { name.to_string() } else { fill(t("junk.risk_group"), &[("item", name), ("names", &subs.join(t("junk.list_sep")))]) };
            fill(t("junk.risk_line"), &[("names", &what), ("risk", risk)])
        })
        .collect()
}

/// A row of the side list (a tree: group → browser → category)
#[derive(Clone, PartialEq)]
enum Side {
    All,
    /// Heading of a group: selecting it shows that group, double-click folds it
    Head(Group),
    /// A browser inside its group
    Sub(Group, String),
    /// Category (index into `cats`) and its level in the tree
    Cat(usize, i32),
}

impl Side {
    /// Key of a folded node
    fn fold_key(&self) -> Option<String> {
        match self {
            Side::Head(g) => Some(format!("{g:?}")),
            Side::Sub(g, b) => Some(format!("{g:?}/{b}")),
            _ => None,
        }
    }
}

struct Cat {
    c: Category,
    on: bool,
    /// None = not scanned (yet)
    found: Option<Vec<(Entry, bool)>>,
    scanning: bool,
}

impl Cat {
    fn total(&self) -> u64 {
        self.found.as_ref().map_or(0, |v| v.iter().filter(|(_, on)| *on).map(|(e, _)| e.size).sum())
    }
    fn picked(&self) -> usize {
        self.found.as_ref().map_or(0, |v| v.iter().filter(|(_, on)| *on).count())
    }
}

pub struct JunkPage {
    cats: Vec<Cat>,
    /// The side list: all, then each group's heading and categories
    side: Vec<Side>,
    /// Selected side row
    sel: usize,
    /// Per side row: where the tree lines continue (`Branch::more`)
    side_more: Vec<Vec<bool>>,
    /// Folded nodes of the tree (`Side::fold_key`), kept in config.toml
    folded: Vec<String>,
    /// Main list rows: (category, index in its found list)
    view: Vec<(usize, usize)>,
    /// Column the main list is sorted by
    sort: Option<usize>,
    /// Categories in the scan that is running (for the progress bar)
    scan_total: usize,
    cancel: Arc<AtomicBool>,
    /// The local disks, shown as cards above the lists
    drives: Vec<Drive>,
    /// Free space per drive right before the last clean: the cards then show before → now
    before: Option<Vec<(String, u64)>>,
}

impl JunkPage {
    pub fn new() -> Self {
        JunkPage { cats: Vec::new(), side: Vec::new(), side_more: Vec::new(), sel: 0, folded: crate::config::load().junk_folded, view: Vec::new(), sort: None, scan_total: 0, cancel: Arc::new(AtomicBool::new(false)), drives: Vec::new(), before: None }
    }

    /// Read the disks again (on a worker: a sleeping disk can take seconds to answer)
    fn refresh_drives(&self, ctx: &mut Ctx) {
        ctx.task(|| {
            let d = crate::junk::drives();
            Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                p.junk.drives = d;
                ctx.redraw();
            })
        });
    }

    /// Bytes the ticked entries free on each drive ("C:\" → bytes)
    fn junk_by_drive(&self) -> Vec<(String, u64)> {
        let mut out: Vec<(String, u64)> = Vec::new();
        for (e, _) in self.cats.iter().filter(|c| c.on).flat_map(|c| c.found.iter().flatten()).filter(|(_, on)| *on) {
            let Some(d) = crate::junk::drive_of(&e.action) else { continue };
            match out.iter_mut().find(|(r, _)| *r == d) {
                Some((_, n)) => *n += e.size,
                None => out.push((d, e.size)),
            }
        }
        out
    }

    /// One disk: name and free space, a usage bar (green = what the scan can clean, light green = what the
    /// last clean freed), and a line saying what that means
    fn drive_card(&self, ui: &Ui, f: &mut Frame<Act>, rc: RECT, d: &Drive, junk: u64) {
        let (pal, fonts, th) = (ui.pal, ui.fonts, ui.fonts.th);
        f.rbox(rc, th as f32 * 0.3, Some(pal.card), Some(pal.line));
        let (l, r) = (rc.left + th * 2 / 3, rc.right - th * 2 / 3);
        let letter = d.root.trim_end_matches('\\');
        let name = if d.label.is_empty() { letter.to_string() } else { format!("{letter}  {}", d.label) };
        let mut y = rc.top + th / 3;
        let lh = th * 3 / 2;
        f.text(rect(l, y, r, y + lh), &name, fonts.strong, pal.fg, LEFT_MID);
        f.text(rect(l, y, r, y + lh), &fill(t("junk.drive_free"), &[("free", &size_text(d.free)), ("total", &size_text(d.total))]), fonts.body, pal.dim, RIGHT_MID);
        y += lh + th / 6;
        let bh = th / 2;
        let rad = bh as f32 / 2.0;
        let x_of = |bytes: u64| l + ((r - l) as f64 * bytes as f64 / d.total.max(1) as f64).round() as i32;
        let used = d.total.saturating_sub(d.free);
        let pct = used * 100 / d.total.max(1);
        let keep = used.saturating_sub(junk);
        f.rbox(rect(l, y, r, y + bh), rad, Some(pal.line), None);
        f.rbox(rect(l, y, x_of(keep).max(l + bh), y + bh), rad, Some(if pct >= 90 { FULL } else { blend(pal.fg, pal.card, 0.55) }), None);
        if junk > 0 {
            f.rbox(rect(x_of(keep), y, x_of(used).max(x_of(keep) + 2), y + bh), 0.0, Some(pal.accent), None);
        }
        let before = self.before.as_ref().and_then(|b| b.iter().find(|(root, _)| *root == d.root)).map(|&(_, free)| free);
        if let Some(b) = before.filter(|&b| b < d.free) {
            let was_used = d.total.saturating_sub(b);
            f.rbox(rect(x_of(used), y, x_of(was_used).max(x_of(used) + 2), y + bh), 0.0, Some(blend(pal.accent, pal.card, 0.6)), None);
        }
        y += bh + th / 4;
        let (note, color) = match before {
            Some(b) => (fill(t("junk.drive_after"), &[("before", &size_text(b)), ("now", &size_text(d.free)), ("freed", &size_text(d.free.saturating_sub(b)))]), pal.accent),
            None if junk > 0 => (fill(t("junk.drive_junk"), &[("junk", &size_text(junk)), ("after", &size_text(d.free + junk))]), pal.accent),
            None => (fill(t("junk.drive_used"), &[("pct", &pct.to_string())]), pal.dim),
        };
        f.text(rect(l, y, r, y + fonts.sth + 4), &note, fonts.small, color, LEFT_MID);
    }

    /// Height of a drive card
    fn card_h(ui: &Ui) -> i32 {
        let th = ui.fonts.th;
        th / 3 + th * 3 / 2 + th / 6 + th / 2 + th / 4 + ui.fonts.sth + 4 + th / 3
    }

    /// Is category i under this side row?
    fn under(&self, row: &Side, i: usize) -> bool {
        let c = &self.cats[i].c;
        match row {
            Side::All => true,
            Side::Head(g) => c.group == *g,
            Side::Sub(g, b) => c.group == *g && c.sub == *b,
            Side::Cat(j, _) => *j == i,
        }
    }

    fn shows(&self, i: usize) -> bool {
        match self.side.get(self.sel) {
            Some(row @ Side::Cat(..)) => self.under(row, i),
            Some(row) => self.cats[i].on && self.under(row, i),
            None => self.cats[i].on,
        }
    }

    fn is_open(&self, row: &Side) -> bool {
        !row.fold_key().is_some_and(|k| self.folded.contains(&k))
    }

    /// The tree as rows: all, then per group its heading, browsers and categories; folded nodes hide what's
    /// below. Each row also gets its branch (`more`: where the tree lines continue)
    fn build_side(&mut self) {
        let keep = self.side.get(self.sel).cloned();
        let (mut side, mut more) = (vec![Side::All], vec![Vec::new()]);
        for g in GROUPS {
            let members: Vec<usize> = (0..self.cats.len()).filter(|&i| self.cats[i].c.group == g).collect();
            if members.is_empty() {
                continue;
            }
            side.push(Side::Head(g));
            more.push(Vec::new());
            if !self.is_open(&Side::Head(g)) {
                continue;
            }
            // the heading's children: categories of its own, and a node per browser
            let mut kids: Vec<Side> = Vec::new();
            for &i in &members {
                let sub = &self.cats[i].c.sub;
                if sub.is_empty() {
                    kids.push(Side::Cat(i, 1));
                } else if !kids.iter().any(|k| matches!(k, Side::Sub(_, b) if b == sub)) {
                    kids.push(Side::Sub(g, sub.clone()));
                }
            }
            let n = kids.len();
            for (k, kid) in kids.into_iter().enumerate() {
                let next = k + 1 < n;
                let inner: Vec<usize> = match &kid {
                    Side::Sub(_, b) if self.is_open(&kid) => members.iter().copied().filter(|&j| self.cats[j].c.sub == *b).collect(),
                    _ => Vec::new(),
                };
                side.push(kid);
                more.push(vec![next]);
                for (j, &c) in inner.iter().enumerate() {
                    side.push(Side::Cat(c, 2));
                    more.push(vec![next, j + 1 < inner.len()]);
                }
            }
        }
        self.side = side;
        self.side_more = more;
        // stay on the same node when it is still there
        self.sel = keep.and_then(|k| self.side.iter().position(|s| *s == k)).unwrap_or(0);
    }

    /// Text of a heading row (its ▾ / ▸ is drawn in the check-box place)
    fn heading(&self, row: &Side) -> String {
        match row {
            Side::Head(g) => t(match g {
                Group::System => "junk.group.system",
                Group::Browser => "junk.group.browser",
                Group::Apps => "junk.group.apps",
                Group::Privacy => "junk.group.privacy",
            })
            .to_string(),
            Side::Sub(_, b) => b.clone(),
            _ => String::new(),
        }
    }

    fn rebuild(&mut self) {
        let mut v: Vec<(usize, usize)> = self
            .cats
            .iter()
            .enumerate()
            .filter(|(i, _)| self.shows(*i))
            .flat_map(|(i, c)| (0..c.found.as_ref().map_or(0, |f| f.len())).map(move |e| (i, e)))
            .collect();
        let entry = |&(c, e): &(usize, usize)| &self.cats[c].found.as_ref().expect("in view")[e].0;
        match self.sort {
            Some(0) => v.sort_by_cached_key(|r| entry(r).label.to_lowercase()),
            Some(1) => v.sort_by_key(|r| r.0),
            Some(2) => v.sort_by_key(|r| std::cmp::Reverse(entry(r).size)),
            Some(_) => v.sort_by_key(|r| std::cmp::Reverse(entry(r).time)),
            None => {}
        }
        self.view = v;
    }

    fn row(&self, r: usize) -> Option<(usize, &(Entry, bool))> {
        let &(c, e) = self.view.get(r)?;
        Some((c, self.cats[c].found.as_ref()?.get(e)?))
    }

    fn load_categories(&mut self) {
        let mut all = crate::junk::system_categories();
        all.extend(crate::browser::categories());
        let saved = crate::config::load().junk_ticked;
        self.cats = all
            .into_iter()
            .map(|c| {
                let on = saved.as_ref().map_or(c.default_on, |s| s.contains(&c.id));
                Cat { c, on, found: None, scanning: false }
            })
            .collect();
        self.build_side();
    }

    fn busy(&self) -> bool {
        self.cats.iter().any(|c| c.scanning)
    }

    fn set_all(&mut self, ctx: &mut Ctx, on: bool) {
        for c in &mut self.cats {
            c.on = on;
        }
        self.save_checked();
        self.rebuild();
        ctx.refresh();
    }

    fn save_checked(&self) {
        let ids: Vec<String> = self.cats.iter().filter(|c| c.on).map(|c| c.c.id.clone()).collect();
        let arr: toml_edit::Array = ids.iter().map(|s| s.as_str()).collect();
        let _ = crate::config::set(&[("junk_ticked", Some(toml_edit::Value::Array(arr)))]);
    }

    /// Scan the ticked categories, one thread each (they mostly wait on the disk)
    fn scan(&mut self, ctx: &mut Ctx, only: Option<Vec<usize>>) {
        self.cancel.store(false, Ordering::Relaxed);
        if !self.busy() {
            self.scan_total = 0;
        }
        for (i, c) in self.cats.iter_mut().enumerate() {
            let wanted = only.as_ref().map_or(c.on, |o| o.contains(&i));
            if !wanted || c.scanning {
                continue;
            }
            c.scanning = true;
            c.found = None;
            self.scan_total += 1;
            let cat = c.c.clone();
            let cancel = self.cancel.clone();
            ctx.task(move || {
                let found = crate::junk::scan(&cat, &cancel);
                Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                    if let Some(c) = p.junk.cats.get_mut(i) {
                        c.scanning = false;
                        c.found = Some(found.into_iter().map(|e| (e, true)).collect());
                    }
                    p.junk.rebuild();
                    if !p.junk.busy() {
                        p.junk.refresh_drives(ctx);
                    }
                    ctx.refresh();
                })
            });
        }
        self.rebuild();
        ctx.refresh();
    }

    fn clean(&mut self, ctx: &mut Ctx) {
        let picked: Vec<usize> = (0..self.cats.len()).filter(|&i| self.cats[i].on && self.cats[i].picked() > 0).collect();
        if picked.is_empty() {
            return;
        }
        let mut actions: Vec<crate::exec::Action> = picked.iter().flat_map(|&i| self.cats[i].found.iter().flatten().filter(|(_, on)| *on).map(|(e, _)| e.action.clone())).collect();
        let total: u64 = picked.iter().map(|&i| self.cats[i].total()).sum();
        let mut summary = vec![fill(t("junk.confirm_summary"), &[("n", &actions.len().to_string()), ("size", &size_text(total))])];
        for &i in &picked {
            let c = &self.cats[i];
            summary.push(format!("  · {}  {}  {}", c.c.title(), fill(t("junk.items"), &[("n", &c.picked().to_string())]), size_text(c.total())));
        }
        // what it means for each disk
        for (root, junk) in self.junk_by_drive().into_iter().filter(|(_, n)| *n > 0) {
            if let Some(d) = self.drives.iter().find(|d| d.root == root) {
                summary.push(fill(t("junk.confirm_drive"), &[("drive", root.trim_end_matches('\\')), ("free", &size_text(d.free)), ("after", &size_text(d.free + junk)), ("junk", &size_text(junk))]));
            }
        }
        // services holding the files (Windows Update): stopped first, started again at the end if they were running
        let mut svcs: Vec<&'static str> = picked.iter().flat_map(|&i| self.cats[i].c.services.clone()).filter(|n| crate::services::running(n)).collect();
        svcs.dedup();
        if !svcs.is_empty() {
            use crate::exec::Action::ServiceRun;
            summary.push(fill(t("junk.pause_services"), &[("names", &svcs.join(", "))]));
            actions.splice(0..0, svcs.iter().map(|n| ServiceRun { name: n.to_string(), run: false }));
            actions.extend(svcs.iter().map(|n| ServiceRun { name: n.to_string(), run: true }));
        }
        let before: Vec<(String, u64)> = self.drives.iter().map(|d| (d.root.clone(), d.free)).collect();
        // anything beyond the recommended set is spelled out once more
        let risky = risk_lines(picked.iter().map(|&i| &self.cats[i].c));
        let warn = (!risky.is_empty()).then(|| format!("{}\n{}", t("junk.risk_warn"), risky.join("\n")));
        // browsers that are open hold their files: offer to close them first
        let mut procs: Vec<&'static str> = picked.iter().flat_map(|&i| self.cats[i].c.procs.clone()).collect();
        procs.sort();
        procs.dedup();
        let title = t("junk.confirm_title").to_string();
        ctx.modal(move |hwnd| {
            let running = crate::browser::running(&procs);
            if !running.is_empty() {
                let mut names: Vec<String> = running.iter().map(|(_, n)| n.clone()).collect();
                names.dedup();
                let pressed = obui::taskdlg::dialog(hwnd, crate::brand::DISPLAY, t("junk.browser_running"), &fill(t("junk.browser_running_text"), &[("names", &names.join(", "))]), &[(101, t("junk.close_browser")), (102, t("junk.skip_locked"))], false);
                match pressed {
                    101 => {
                        crate::browser::close(&procs);
                    }
                    102 => {}
                    _ => return None,
                }
            }
            Some(Box::new(move |_p: &mut Pages, ctx: &mut Ctx| {
                super::confirm_and_run(ctx, "junk", title, summary, warn, actions, None, true, move |p, ctx, _rep| {
                    // the cards now show before → now; then look again at what was cleaned
                    p.junk.before = Some(before);
                    p.junk.refresh_drives(ctx);
                    p.junk.scan(ctx, Some(picked));
                });
            }))
        });
    }

}

impl Page for JunkPage {
    fn icon(&self) -> u16 {
        0xE74D
    }
    fn title(&self) -> &'static str {
        t("junk.title")
    }
    fn desc(&self) -> &'static str {
        t("junk.desc")
    }

    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32) -> i32 {
        let total: u64 = self.cats.iter().filter(|c| c.on).map(Cat::total).sum();
        let scanned = self.cats.iter().any(|c| c.found.is_some());
        let clean_label = if scanned { fill(t("junk.clean_size"), &[("size", &size_text(total))]) } else { t("junk.clean").to_string() };
        let mut items = vec![(t("junk.scan"), Act::P(SCAN, 0), !scanned, !self.busy()), (clean_label.as_str(), Act::P(CLEAN, 0), scanned, !self.busy() && total > 0)];
        if self.busy() {
            items.push((t("common.stop"), Act::P(STOP, 0), false, true));
        }
        let x = buttons(ui, f, x0, y, &items);
        let all_on = self.cats.iter().all(|c| c.on);
        buttons(ui, f, x + ui.fonts.th, y, &[(t("junk.recommend"), Act::P(RECOMMEND, 0), false, !self.busy()), (t(if all_on { "dlg.none" } else { "dlg.all" }), Act::P(ALL, 0), false, !self.busy())]);
        let mut y = y + row_h(ui.fonts);
        // the disks: as many cards per row as fit
        let th = ui.fonts.th;
        let n = self.drives.len() as i32;
        if n > 0 {
            let gap = th / 2;
            let per_row = ((x1 - x0 + gap) / (th * 17 + gap)).clamp(1, n);
            let w = ((x1 - x0 - gap * (per_row - 1)) / per_row).min(th * 26);
            let h = Self::card_h(ui);
            let junk = self.junk_by_drive();
            for (i, d) in self.drives.iter().enumerate() {
                let (row, colm) = (i as i32 / per_row, i as i32 % per_row);
                let top = y + th / 2 + row * (h + gap);
                let left = x0 + colm * (w + gap);
                let j = junk.iter().find(|(r, _)| *r == d.root).map_or(0, |&(_, n)| n);
                self.drive_card(ui, f, rect(left, top, left + w, top + h), d, j);
            }
            y += th / 2 + (n + per_row - 1) / per_row * (h + gap) - gap;
        }
        y
    }

    fn act(&mut self, ctx: &mut Ctx, id: u16, _n: u32) {
        match id {
            SCAN => {
                // results come in on "All", category by category; the cards go back to plain free space
                self.sel = 0;
                self.before = None;
                self.scan(ctx, None);
            }
            CLEAN => self.clean(ctx),
            STOP => self.cancel.store(true, Ordering::Relaxed),
            RECOMMEND => {
                for c in &mut self.cats {
                    c.on = c.c.default_on;
                }
                self.save_checked();
                self.rebuild();
                ctx.refresh();
            }
            ALL => {
                let to = !self.cats.iter().all(|c| c.on);
                // ticking everything takes in the risky ones too: say what they cost first
                let risky = if to { risk_lines(self.cats.iter().filter(|c| !c.on).map(|c| &c.c)) } else { Vec::new() };
                if risky.is_empty() {
                    return self.set_all(ctx, to);
                }
                ctx.modal(move |hwnd| {
                    let spec = crate::dlg::Spec { title: t("junk.all_title").into(), lines: std::iter::once(t("junk.all_text").to_string()).chain(risky).collect(), ok: t("dlg.all").into(), ..Default::default() };
                    crate::dlg::show(hwnd, &spec)?;
                    Some(Box::new(|p: &mut Pages, ctx: &mut Ctx| p.junk.set_all(ctx, true)) as super::Done)
                });
            }
            _ => {}
        }
    }

    fn relabel(&mut self) {
        // names, notes and risks were built in the language of the time: build them again, keep the rest
        let fresh: Vec<Category> = crate::junk::system_categories().into_iter().chain(crate::browser::categories()).collect();
        for c in &mut self.cats {
            if let Some(f) = fresh.iter().find(|f| f.id == c.c.id) {
                (c.c.name, c.c.desc, c.c.risk) = (f.name.clone(), f.desc.clone(), f.risk.clone());
            }
        }
    }

    fn shown(&mut self, ctx: &mut Ctx) {
        self.load_categories();
        self.refresh_drives(ctx);
        ctx.refresh();
    }

    fn status(&self) -> String {
        let left: Vec<String> = self.cats.iter().filter(|c| c.scanning).map(|c| c.c.title()).collect();
        if !left.is_empty() {
            let done = self.scan_total.saturating_sub(left.len());
            return fill(t("junk.scanning"), &[("done", &done.to_string()), ("total", &self.scan_total.to_string()), ("cat", &left.join(t("junk.list_sep")))]);
        }
        let Some(&Side::Cat(i, _)) = self.side.get(self.sel) else {
            // all, a group or a browser
            if self.cats.iter().all(|c| c.found.is_none()) {
                return t("junk.hint").to_string();
            }
            let size: u64 = self.view.iter().filter_map(|&(c, e)| self.cats[c].found.as_ref()?.get(e)).map(|(e, _)| e.size).sum();
            let picked = self.view.iter().filter(|&&(c, e)| self.cats[c].found.as_ref().is_some_and(|f| f[e].1)).count();
            return fill(t("junk.status_all"), &[("n", &self.view.len().to_string()), ("size", &size_text(size)), ("picked", &picked.to_string())]);
        };
        let c = &self.cats[i];
        let mut s = c.c.desc.clone();
        if !c.c.risk.is_empty() {
            s = format!("{s}  ·  {}", fill(t("junk.risk_note"), &[("risk", &c.c.risk)]));
        }
        match &c.found {
            Some(v) => format!("{s}  ·  {}", fill(t("junk.found"), &[("n", &v.len().to_string()), ("size", &size_text(v.iter().map(|(e, _)| e.size).sum()))])),
            None => s,
        }
    }

    fn progress(&self) -> Option<f32> {
        let left = self.cats.iter().filter(|c| c.scanning).count();
        (left > 0 && self.scan_total > 0).then(|| (self.scan_total - left) as f32 / self.scan_total as f32)
    }

    fn columns(&self, w: Which) -> Option<Vec<Column>> {
        Some(match w {
            Which::Side => vec![col("junk.col_cat", 14), col_r("junk.col_size", 5)],
            // the path takes whatever the others leave
            Which::Main => vec![col("junk.col_path", 30), col("junk.col_cat", 9), col_r("junk.col_size", 5), col("junk.col_time", 9)],
        })
    }
    fn side_width(&self) -> i32 {
        20
    }
    fn has_checks(&self, _w: Which) -> bool {
        true
    }
    fn rows(&self, w: Which) -> usize {
        match w {
            Which::Side => self.side.len(),
            Which::Main => self.view.len(),
        }
    }
    fn cell(&self, w: Which, row: usize, col: usize) -> String {
        match w {
            Which::Side => {
                let Some(node) = self.side.get(row) else { return String::new() };
                if col == 0 {
                    return match node {
                        Side::All => t("junk.all").to_string(),
                        &Side::Cat(i, _) => self.cats[i].c.name.clone(),
                        _ => self.heading(node),
                    };
                }
                // a node: the sum of its ticked categories (a category: its own)
                let members = || (0..self.cats.len()).filter(|&i| self.under(node, i)).map(|i| &self.cats[i]);
                if members().any(|c| c.scanning) {
                    "…".into()
                } else if members().all(|c| c.found.is_none()) {
                    "-".into()
                } else {
                    size_text(members().filter(|c| c.on || matches!(node, Side::Cat(..))).map(Cat::total).sum())
                }
            }
            Which::Main => {
                let Some((c, (e, _))) = self.row(row) else { return String::new() };
                match col {
                    0 => e.label.clone(),
                    1 => self.cats[c].c.title(),
                    2 if e.records > 0 && e.size == 0 => fill(t("junk.records"), &[("n", &e.records.to_string())]),
                    2 => size_text(e.size),
                    _ => super::time_text(e.time),
                }
            }
        }
    }
    fn checked(&self, w: Which, row: usize) -> Option<bool> {
        match w {
            Which::Side => match self.side.get(row) {
                Some(&Side::Cat(i, _)) => Some(self.cats[i].on),
                _ => None,
            },
            Which::Main => self.row(row).map(|(_, (_, on))| *on),
        }
    }
    fn tree(&self, w: Which) -> bool {
        w == Which::Side
    }
    fn branch(&self, _w: Which, row: usize) -> Branch {
        let fold = self.side.get(row).filter(|s| s.fold_key().is_some()).map(|s| self.is_open(s));
        Branch { more: self.side_more.get(row).cloned().unwrap_or_default(), fold }
    }
    fn tone(&self, w: Which, row: usize) -> Tone {
        let cat = match w {
            Which::Side => match self.side.get(row) {
                Some(Side::Head(_) | Side::Sub(..)) => return Tone::Heading,
                Some(&Side::Cat(i, _)) => Some(i),
                _ => None,
            },
            Which::Main => self.view.get(row).map(|&(c, _)| c),
        };
        // risky categories, and what they would clean, in the warning colour
        if cat.is_some_and(|i| !self.cats[i].c.risk.is_empty()) { Tone::Warn } else { Tone::Normal }
    }
    fn set_checked(&mut self, _ctx: &mut Ctx, w: Which, row: usize, on: bool) {
        match w {
            Which::Side => {
                let Some(&Side::Cat(i, _)) = self.side.get(row) else { return };
                self.cats[i].on = on;
                self.save_checked();
                self.rebuild();
            }
            Which::Main => {
                if let Some(&(c, e)) = self.view.get(row)
                    && let Some((_, o)) = self.cats[c].found.as_mut().and_then(|v| v.get_mut(e))
                {
                    *o = on;
                }
            }
        }
    }
    fn side_selected(&self) -> Option<usize> {
        (!self.cats.is_empty()).then_some(self.sel)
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
    fn sort(&mut self, ctx: &mut Ctx, w: Which, col: usize) {
        if w != Which::Main {
            return;
        }
        self.sort = Some(col);
        self.rebuild();
        ctx.refresh();
    }
    /// Double-click on a heading folds / unfolds it
    fn activate(&mut self, ctx: &mut Ctx, w: Which, row: usize) {
        let Some(key) = self.side.get(row).filter(|_| w == Which::Side).and_then(Side::fold_key) else { return };
        match self.folded.iter().position(|k| *k == key) {
            Some(p) => {
                self.folded.remove(p);
            }
            None => self.folded.push(key),
        }
        let arr: toml_edit::Array = self.folded.iter().map(|s| s.as_str()).collect();
        let _ = crate::config::set(&[("junk_folded", Some(toml_edit::Value::Array(arr)))]);
        self.build_side();
        self.rebuild();
        ctx.refresh();
    }
    fn menu(&mut self, ctx: &mut Ctx, w: Which, rows: Vec<usize>) {
        // a heading: tick / untick everything below it
        if w == Which::Side {
            let Some(node) = rows.first().and_then(|&r| self.side.get(r)).filter(|n| !matches!(n, Side::Cat(..))).cloned() else { return };
            ctx.modal(move |hwnd| {
                let id = super::cursor_menu(hwnd, &[(1, t("junk.tick_node"), true), (2, t("junk.untick_node"), true)]);
                (id != 0).then(|| {
                    Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                        let pg = &mut p.junk;
                        for i in 0..pg.cats.len() {
                            if pg.under(&node, i) {
                                pg.cats[i].on = id == 1;
                            }
                        }
                        pg.save_checked();
                        pg.rebuild();
                        ctx.refresh();
                    }) as super::Done
                })
            });
            return;
        }
        if rows.is_empty() {
            return;
        }
        let paths: Vec<String> = rows.iter().filter_map(|&r| self.row(r)).map(|(_, (e, _))| e.label.clone()).collect();
        ctx.modal(move |hwnd| {
            let items = [(1, t("menu.open_folder"), true), (2, t("menu.copy_path"), true)];
            let mut pt = windows::Win32::Foundation::POINT::default();
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
            }
            match obui::card::popup_menu(hwnd, obui::card::rect(pt.x, pt.y, pt.x, pt.y), false, &items, 0) {
                1 => super::open_in_explorer(std::path::Path::new(&paths[0])),
                2 => crate::dlg::set_clipboard(hwnd, &paths.join("\r\n")),
                _ => {}
            }
            None
        });
    }
}
