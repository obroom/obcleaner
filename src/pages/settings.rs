//! Settings page, drawn like ObCommander's settings window: titled groups of rounded cards
//! `[label + grey description | control]`. Changes apply and save at once.

use obui::card::{self, Frame, rect};
use obui::win::text_width;

use super::{Act, Ctx, Fx, Page, Pages, Ui, Which};
use crate::i18n::{fill, t};

const THEME: u16 = 1;
const LANG: u16 = 2;
const JUNK_DEL: u16 = 3;
const OTHER_DEL: u16 = 4;
const MENU: u16 = 5;
const BACKUPS: u16 = 6;
const LOG: u16 = 7;
const UPDATE: u16 = 8;
const REPO: u16 = 9;
const TRANSLATE: u16 = 10;
const SITE: u16 = 11;
const DOWNLOAD: u16 = 12;

pub struct SettingsPage {
    menu_on: bool,
    /// (tag, name) of every language, read again each time the page shows
    langs: Vec<(String, String)>,
    /// Result of the last update check
    update: Option<String>,
    /// The last check found a newer release: the button downloads it
    newer: bool,
    checking: bool,
}

impl SettingsPage {
    pub fn new() -> Self {
        SettingsPage { menu_on: false, langs: crate::i18n::available(), update: None, newer: false, checking: false }
    }

    fn lang_label(&self, v: &str) -> String {
        if v.is_empty() {
            return t("settings.follow_system").to_string();
        }
        self.langs.iter().find(|(tag, _)| tag == v).map_or_else(|| v.to_string(), |(_, name)| name.clone())
    }
}

fn theme_label(v: &str) -> &'static str {
    match v {
        "light" => t("settings.light"),
        "dark" => t("settings.dark"),
        _ => t("settings.follow_system"),
    }
}

/// One setting card; the control is drawn by `ctl` (right edge, vertical centre) and returns its left edge
#[allow(clippy::too_many_arguments)]
fn row(ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32, label: &str, desc: &str, ctl: impl FnOnce(&mut Frame<Act>, i32, i32) -> i32) -> i32 {
    let (th, sth) = (ui.fonts.th, ui.fonts.sth);
    let h = if desc.is_empty() { th * 5 / 2 } else { th * 3 / 2 + th + sth };
    let rc = rect(x0, y, x1, y + h);
    f.rbox(rc, th as f32 * 0.35, Some(ui.pal.card), Some(ui.pal.line));
    let left = ctl(f, rc.right - th, (rc.top + rc.bottom) / 2);
    let (lx, lr) = (rc.left + th, left - th);
    if desc.is_empty() {
        f.text(rect(lx, rc.top, lr, rc.bottom), label, ui.fonts.body, ui.pal.fg, card::LEFT_MID);
    } else {
        let top = rc.top + (h - th - sth) / 2;
        f.text(rect(lx, top, lr, top + th), label, ui.fonts.body, ui.pal.fg, card::LEFT_MID);
        f.text(rect(lx, top + th, lr, top + th + sth), desc, ui.fonts.small, ui.pal.dim, card::LEFT_MID);
    }
    y + h + th / 6
}

/// Right-aligned dropdown field showing `value`
fn choice(ui: &Ui, f: &mut Frame<Act>, right: i32, cy: i32, value: &str, widest: &[&str], a: Act) -> i32 {
    let th = ui.fonts.th;
    let fh = th * 8 / 5;
    let bw = widest.iter().map(|s| text_width(ui.fonts.body, s)).max().unwrap_or(0) + th * 3;
    let b = rect(right - bw, cy - fh / 2, right, cy + fh / 2);
    card::field(f, ui.pal, th, b, a);
    f.text(rect(b.left + th / 2, b.top, b.right - th * 3 / 2, b.bottom), value, ui.fonts.body, ui.pal.fg, card::LEFT_MID);
    f.glyph(rect(b.right - th * 3 / 2, b.top, b.right - th / 4, b.bottom), 0xE70D, ui.fonts.icon_small, ui.pal.dim);
    b.left
}

fn right_button(ui: &Ui, f: &mut Frame<Act>, right: i32, cy: i32, label: &str, a: Act, enabled: bool) -> i32 {
    let th = ui.fonts.th;
    let fh = th * 8 / 5;
    let w = card::button_w(ui.fonts, label);
    card::button(f, ui.pal, ui.fonts, rect(right - w, cy - fh / 2, right, cy + fh / 2), label, a, false, enabled);
    right - w
}

fn group(ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32, title: &str) -> i32 {
    let th = ui.fonts.th;
    f.text(rect(x0 + 2, y, x1, y + th * 3 / 2), title, ui.fonts.strong, ui.pal.fg, card::LEFT_MID);
    y + th * 3 / 2 + th / 4
}

/// Popup with options at the mouse; returns the chosen value
fn pick(hwnd: windows::Win32::Foundation::HWND, opts: &[(String, String)], cur: &str) -> Option<String> {
    let items: Vec<(usize, &str, bool)> = opts.iter().enumerate().map(|(i, (_, l))| (i + 1, l.as_str(), true)).collect();
    let checked = opts.iter().position(|(v, _)| v == cur).map_or(0, |i| i + 1);
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
    }
    let id = card::popup_menu(hwnd, rect(pt.x, pt.y, pt.x, pt.y), false, &items, checked);
    opts.get(id.checked_sub(1)?).map(|(v, _)| v.clone())
}

/// "v1.2.3" / "1.2.3" → (1, 2, 3)
fn version(s: &str) -> (u32, u32, u32) {
    let mut it = s.trim().trim_start_matches(['v', 'V']).split('.').map(|x| x.trim().parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// GET over WinHTTP (system component, no extra crate); None on any failure
fn http_get(url: &str) -> Option<String> {
    use windows::Win32::Networking::WinHttp::*;
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h.to_string(), format!("/{p}")))?;
    let agent = obui::win::wide(&format!("{}/{}", crate::brand::DISPLAY, crate::brand::VERSION));
    let (wh, wp) = (obui::win::wide(&host), obui::win::wide(&path));
    unsafe {
        let s = WinHttpOpen(windows::core::PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0);
        if s.is_null() {
            return None;
        }
        let c = WinHttpConnect(s, windows::core::PCWSTR(wh.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0);
        let r = if c.is_null() { std::ptr::null_mut() } else { WinHttpOpenRequest(c, windows::core::w!("GET"), windows::core::PCWSTR(wp.as_ptr()), None, None, std::ptr::null(), WINHTTP_FLAG_SECURE) };
        let mut body = Vec::new();
        if !r.is_null() && WinHttpSendRequest(r, None, None, 0, 0, 0).is_ok() && WinHttpReceiveResponse(r, std::ptr::null_mut()).is_ok() {
            let mut buf = [0u8; 8192];
            loop {
                let mut n = 0u32;
                if WinHttpReadData(r, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n).is_err() || n == 0 || body.len() > 256 * 1024 {
                    break;
                }
                body.extend_from_slice(&buf[..n as usize]);
            }
        }
        for h in [r, c, s] {
            if !h.is_null() {
                let _ = WinHttpCloseHandle(h);
            }
        }
        String::from_utf8(body).ok()
    }
}

/// "tag_name": "v0.2.0" from the GitHub release JSON
fn tag_of(json: &str) -> Option<String> {
    let i = json.find("\"tag_name\"")?;
    let rest = &json[i + 10..];
    let start = rest.find('"')? + 1;
    let end = rest[start..].find('"')? + start;
    Some(rest[start..end].to_string())
}

impl Page for SettingsPage {
    fn icon(&self) -> u16 {
        0xE713
    }
    fn title(&self) -> &'static str {
        t("settings.title")
    }
    fn desc(&self) -> &'static str {
        t("settings.desc")
    }
    fn header(&self, ui: &Ui, f: &mut Frame<Act>, x0: i32, x1: i32, y: i32) -> i32 {
        let x1 = x1.min(x0 + ui.fonts.th * 50);
        let cfg = crate::config::load();
        let mut y = group(ui, f, x0, x1, y, t("settings.look"));
        let themes = [t("settings.follow_system"), t("settings.light"), t("settings.dark")];
        y = row(ui, f, x0, x1, y, t("settings.theme"), "", |f, r, cy| choice(ui, f, r, cy, theme_label(&cfg.theme), &themes, Act::P(THEME, 0)));
        let langs: Vec<&str> = std::iter::once(t("settings.follow_system")).chain(self.langs.iter().map(|(_, n)| n.as_str())).collect();
        y = row(ui, f, x0, x1, y, t("settings.language"), "", |f, r, cy| choice(ui, f, r, cy, &self.lang_label(&cfg.lang), &langs, Act::P(LANG, 0)));
        y = row(ui, f, x0, x1, y, t("settings.translate"), t("settings.translate_desc"), |f, r, cy| right_button(ui, f, r, cy, t("settings.make_template"), Act::P(TRANSLATE, 0), true));
        y += ui.fonts.th / 2;
        y = group(ui, f, x0, x1, y, t("settings.delete"));
        let modes = [t("common.recycle"), t("common.permanent")];
        y = row(ui, f, x0, x1, y, t("settings.junk_delete"), t("settings.junk_delete_desc"), |f, r, cy| choice(ui, f, r, cy, super::mode_text(super::delete_mode(true)), &modes, Act::P(JUNK_DEL, 0)));
        y = row(ui, f, x0, x1, y, t("settings.other_delete"), t("settings.other_delete_desc"), |f, r, cy| choice(ui, f, r, cy, super::mode_text(super::delete_mode(false)), &modes, Act::P(OTHER_DEL, 0)));
        y += ui.fonts.th / 2;
        y = group(ui, f, x0, x1, y, t("unlock.title"));
        y = row(ui, f, x0, x1, y, t("unlock.menu"), t("settings.menu_desc"), |f, r, cy| {
            let th = ui.fonts.th;
            let a = Act::P(MENU, 0);
            let track = card::toggle(f, ui.pal, th, r, cy, self.menu_on, a);
            let label = t(if self.menu_on { "settings.on" } else { "settings.off" });
            let lw = [t("settings.on"), t("settings.off")].iter().map(|x| text_width(ui.fonts.body, x)).max().unwrap_or(0);
            let tl = track.left - th / 2 - lw;
            f.text(rect(tl, cy - th, track.left - th / 2, cy + th), label, ui.fonts.body, ui.pal.fg, card::RIGHT_MID);
            f.hit(rect(tl, cy - th * 4 / 5, r, cy + th * 4 / 5), a);
            tl
        });
        y += ui.fonts.th / 2;
        y = group(ui, f, x0, x1, y, t("settings.records"));
        y = row(ui, f, x0, x1, y, t("settings.backups"), t("settings.backups_desc"), |f, r, cy| right_button(ui, f, r, cy, t("settings.open"), Act::P(BACKUPS, 0), true));
        y = row(ui, f, x0, x1, y, t("settings.log"), t("settings.log_desc"), |f, r, cy| right_button(ui, f, r, cy, t("settings.open"), Act::P(LOG, 0), true));
        y += ui.fonts.th / 2;
        y = group(ui, f, x0, x1, y, t("settings.about"));
        let about = format!("{} {}", crate::brand::DISPLAY, crate::brand::VERSION);
        let upd = self.update.clone().unwrap_or_else(|| t("settings.about_desc").to_string());
        y = row(ui, f, x0, x1, y, &about, &upd, |f, r, cy| {
            let l = right_button(ui, f, r, cy, "GitHub", Act::P(REPO, 0), true);
            if self.newer {
                right_button(ui, f, l - ui.fonts.th / 2, cy, t("settings.download"), Act::P(DOWNLOAD, 0), true)
            } else {
                right_button(ui, f, l - ui.fonts.th / 2, cy, t(if self.checking { "settings.checking" } else { "settings.check_update" }), Act::P(UPDATE, 0), !self.checking)
            }
        });
        y += ui.fonts.th / 2;
        y = group(ui, f, x0, x1, y, t("settings.pairs"));
        for (i, (name, _, desc)) in crate::brand::SIBLINGS.iter().enumerate() {
            y = row(ui, f, x0, x1, y, name, &crate::i18n::ts(desc), |f, r, cy| right_button(ui, f, r, cy, t("settings.visit"), Act::P(SITE, i as u32), true));
        }
        y
    }
    fn act(&mut self, ctx: &mut Ctx, id: u16, n: u32) {
        match id {
            THEME | LANG | JUNK_DEL | OTHER_DEL => {
                // files dropped into lang\ while the page was open show up the next time the list opens
                self.langs = crate::i18n::available();
                let langs = self.langs.clone();
                ctx.modal(move |hwnd| {
                    let cfg = crate::config::load();
                    let o = |v: &str, l: &str| (v.to_string(), l.to_string());
                    let (key, opts, cur): (&str, Vec<(String, String)>, String) = match id {
                        THEME => ("theme", vec![o("", t("settings.follow_system")), o("light", t("settings.light")), o("dark", t("settings.dark"))], cfg.theme.clone()),
                        LANG => ("lang", std::iter::once(o("", t("settings.follow_system"))).chain(langs).collect(), cfg.lang.clone()),
                        JUNK_DEL => ("junk_delete", vec![o("permanent", t("common.permanent")), o("recycle", t("common.recycle"))], super::delete_mode(true).as_str().to_string()),
                        _ => ("other_delete", vec![o("recycle", t("common.recycle")), o("permanent", t("common.permanent"))], super::delete_mode(false).as_str().to_string()),
                    };
                    let v = pick(hwnd, &opts, &cur)?;
                    let _ = crate::config::set_str(key, &v);
                    if key == "lang" {
                        crate::i18n::set_language(&v);
                    }
                    Some(Box::new(|_p: &mut Pages, ctx: &mut Ctx| ctx.fx.push(Fx::Restyle)))
                });
            }
            MENU => {
                let on = !self.menu_on;
                if crate::unlock::set_menu(on).is_ok() {
                    self.menu_on = on;
                }
                ctx.redraw();
            }
            BACKUPS => {
                let d = crate::brand::exe_dir().join("backup");
                let _ = std::fs::create_dir_all(&d);
                super::open_folder(&d);
            }
            LOG => {
                let p = crate::brand::exe_dir().join(crate::brand::ACTIONS_LOG);
                if p.exists() {
                    super::open_folder(&p);
                } else {
                    super::open_folder(&crate::brand::exe_dir());
                }
            }
            REPO => obui::taskdlg::open_url(crate::brand::REPO_URL),
            DOWNLOAD => obui::taskdlg::open_url(crate::brand::RELEASES_URL),
            SITE => {
                if let Some((_, url, _)) = crate::brand::SIBLINGS.get(n as usize) {
                    obui::taskdlg::open_url(url);
                }
            }
            TRANSLATE => match crate::i18n::write_template() {
                Ok(p) => {
                    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
                }
                Err(e) => ctx.modal(move |hwnd| {
                    let msg = windows::core::HSTRING::from(e.to_string());
                    unsafe { obui::taskdlg::msgbox(Some(hwnd), &msg, &windows::core::HSTRING::from(crate::brand::DISPLAY), windows::Win32::UI::WindowsAndMessaging::MB_OK) };
                    None
                }),
            },
            UPDATE => {
                self.checking = true;
                ctx.task(|| {
                    let (msg, newer) = match http_get(crate::brand::RELEASES_API).and_then(|j| tag_of(&j)) {
                        Some(tag) if version(&tag) > version(crate::brand::VERSION) => (fill(t("settings.new_version"), &[("v", &tag)]), true),
                        Some(_) => (t("settings.up_to_date").to_string(), false),
                        None => (t("settings.check_failed").to_string(), false),
                    };
                    Box::new(move |p: &mut Pages, ctx: &mut Ctx| {
                        p.settings.checking = false;
                        p.settings.newer = newer;
                        p.settings.update = Some(msg);
                        ctx.redraw();
                    })
                });
                ctx.redraw();
            }
            _ => {}
        }
    }
    fn shown(&mut self, ctx: &mut Ctx) {
        self.menu_on = crate::unlock::menu_registered();
        self.langs = crate::i18n::available();
        ctx.redraw();
    }
    fn cell(&self, _w: Which, _row: usize, _col: usize) -> String {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_tags() {
        assert!(version("v0.2.0") > version("0.1.9"));
        assert_eq!(version("v1.2"), (1, 2, 0));
        assert_eq!(tag_of(r#"{"url":"x","tag_name": "v0.3.1","name":"y"}"#).as_deref(), Some("v0.3.1"));
        assert_eq!(tag_of("{}"), None);
    }
}
