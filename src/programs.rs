//! Installed programs: desktop software from the three Uninstall keys (64-bit HKLM, 32-bit
//! WOW6432Node, HKCU) and Store (UWP / MSIX) apps from the package manager. Plus their icons, folder
//! sizes and the CSV / HTML export.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::reg::{self, Hive, Key};

#[derive(Clone, Debug, Default)]
pub struct Store {
    pub full_name: String,
    pub logo: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// Bytes; 0 = not known (yet)
    pub size: u64,
    /// "yyyy-mm-dd" (sorts as text)
    pub date: String,
    /// DisplayIcon ("path,index")
    pub icon: String,
    pub location: String,
    pub uninstall: String,
    /// Uninstall key (desktop software)
    pub key: Option<Key>,
    pub store: Option<Store>,
    pub msi_code: Option<String>,
    /// SystemComponent / framework / system-signed package: hidden unless asked for
    pub system: bool,
    /// InstallLocation is set but surely gone (folder deleted by hand). For an MSI product that is what
    /// sets off Windows Installer's self-repair prompts; uninstalling it the normal way clears them.
    /// Shown even when `system` (an InstallShield-wrapped MSI hides its own entry).
    pub gone: bool,
}

impl Program {
    pub fn is_store(&self) -> bool {
        self.store.is_some()
    }
    /// The folder the program lives in, when known and present
    pub fn folder(&self) -> Option<PathBuf> {
        let l = crate::cmdline::expand(self.location.trim().trim_matches('"'));
        let p = PathBuf::from(l.trim_end_matches('\\'));
        (!l.is_empty() && p.is_dir()).then_some(p)
    }
}

pub fn uninstall_roots() -> Vec<Key> {
    let u = r"Microsoft\Windows\CurrentVersion\Uninstall";
    vec![Key::new(Hive::Lm, format!(r"SOFTWARE\{u}")), Key::new(Hive::Lm, format!(r"SOFTWARE\WOW6432Node\{u}")), Key::new(Hive::Cu, format!(r"Software\{u}"))]
}

fn ft_date(ft: u64) -> String {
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
    format!("{:04}-{:02}-{:02}", l.wYear, l.wMonth, l.wDay)
}

/// "20231105" → "2023-11-05"; other shapes are passed through
fn install_date(s: &str) -> String {
    let s = s.trim();
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) { format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..]) } else { s.to_string() }
}

/// Desktop programs from the Uninstall keys
pub fn desktop() -> Vec<Program> {
    let mut out = Vec::new();
    for root in uninstall_roots() {
        for sub in reg::subkeys(&root) {
            let k = root.child(&sub);
            let Some(name) = reg::string(&k, "DisplayName") else { continue };
            // updates and hotfixes belong to their parent product
            if reg::string(&k, "ParentKeyName").is_some() || reg::string(&k, "ReleaseType").is_some_and(|r| r.contains("Update") || r.contains("Hotfix")) {
                continue;
            }
            let uninstall = reg::string(&k, "UninstallString").unwrap_or_default();
            let msi = reg::dword(&k, "WindowsInstaller") == Some(1) || uninstall.to_lowercase().contains("msiexec");
            let msi_code = (msi && sub.starts_with('{')).then(|| sub.clone());
            let location = reg::string(&k, "InstallLocation").unwrap_or_default();
            let gone = {
                let l = crate::cmdline::expand(location.trim().trim_matches('"'));
                !l.is_empty() && crate::cmdline::check_path(Path::new(&l)) == crate::cmdline::Check::Missing
            };
            let date = reg::string(&k, "InstallDate").map(|d| install_date(&d)).filter(|d| !d.is_empty()).unwrap_or_else(|| ft_date(reg::last_write(&k).unwrap_or(0)));
            out.push(Program {
                name: name.trim().to_string(),
                publisher: reg::string(&k, "Publisher").unwrap_or_default().trim().to_string(),
                version: reg::string(&k, "DisplayVersion").unwrap_or_default(),
                size: reg::dword(&k, "EstimatedSize").map_or(0, |kb| kb as u64 * 1024),
                date,
                icon: reg::string(&k, "DisplayIcon").unwrap_or_default(),
                location,
                uninstall,
                key: Some(k.clone()),
                store: None,
                msi_code,
                system: reg::dword(&k, "SystemComponent") == Some(1),
                gone,
            });
        }
    }
    out
}

fn uri_path(uri: &str) -> PathBuf {
    let p = uri.strip_prefix("file:///").unwrap_or(uri);
    let b = p.as_bytes();
    let mut i = 0;
    let mut bytes = Vec::new();
    while i < b.len() {
        // %XX escapes (the URI comes percent-encoded)
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16)
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    PathBuf::from(String::from_utf8_lossy(&bytes).replace('/', "\\"))
}

/// Store apps for the current user
pub fn store() -> Vec<Program> {
    use windows::ApplicationModel::PackageSignatureKind;
    use windows::Management::Deployment::PackageManager;
    let mut out = Vec::new();
    let Ok(pm) = PackageManager::new() else { return out };
    let Ok(pkgs) = pm.FindPackagesByUserSecurityId(&windows_core::HSTRING::new()) else { return out };
    for p in pkgs {
        if p.IsFramework().unwrap_or(true) || p.IsResourcePackage().unwrap_or(true) {
            continue;
        }
        let Ok(id) = p.Id() else { continue };
        let name = p.DisplayName().map(|s| s.to_string()).unwrap_or_default();
        let name = if name.is_empty() || name.starts_with("ms-resource:") { id.Name().map(|s| s.to_string()).unwrap_or_default() } else { name };
        let v = id.Version().unwrap_or_default();
        let system = p.SignatureKind().map(|k| k == PackageSignatureKind::System).unwrap_or(false);
        let date = p.InstalledDate().map(|d| ft_date(d.UniversalTime as u64)).unwrap_or_default();
        let location = p.InstalledPath().map(|s| s.to_string()).unwrap_or_default();
        let logo = p.Logo().and_then(|u| u.AbsoluteUri()).map(|s| uri_path(&s.to_string())).unwrap_or_default();
        out.push(Program {
            name,
            publisher: p.PublisherDisplayName().map(|s| s.to_string()).unwrap_or_default(),
            version: format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision),
            date,
            location,
            store: Some(Store { full_name: id.FullName().map(|s| s.to_string()).unwrap_or_default(), logo }),
            system,
            ..Default::default()
        });
    }
    out
}

pub fn list() -> Vec<Program> {
    let mut v = desktop();
    v.extend(store());
    v.sort_by_key(|p| p.name.to_lowercase());
    v
}

/// Total size of a folder; never follows junctions
pub fn dir_size(p: &Path, cancel: &AtomicBool) -> u64 {
    use std::os::windows::fs::MetadataExt;
    let mut total = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.file_attributes() & 0x400 != 0 {
                continue;
            }
            if md.is_dir() { stack.push(e.path()) } else { total += md.len() }
        }
    }
    total
}

/// Remove the Store app (blocks until the package manager is done)
pub fn remove_store(full_name: &str) -> Result<(), String> {
    use windows::Management::Deployment::PackageManager;
    let pm = PackageManager::new().map_err(|e| e.message())?;
    let op = pm.RemovePackageAsync(&windows_core::HSTRING::from(full_name)).map_err(|e| e.message())?;
    let r = op.join().map_err(|e| e.message())?;
    let code = r.ExtendedErrorCode().map(|c| c.0).unwrap_or(0);
    if code == 0 { Ok(()) } else { Err(r.ErrorText().map(|s| s.to_string()).unwrap_or_else(|_| format!("{code:#x}"))) }
}

// ───────────── icons ─────────────

/// 32bpp icon for the list (small size), or None (caller shows a generic one)
pub fn icon(p: &Program, px: i32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::UI::Shell::ExtractIconExW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    if let Some(s) = &p.store {
        return png_icon(&store_logo(&s.logo)?, px);
    }
    let (file, idx) = crate::cmdline::icon_location(&p.icon);
    let file = if file.is_empty() { crate::cmdline::target(&p.uninstall).map(|x| x.display().to_string()).unwrap_or_default() } else { file };
    if file.is_empty() {
        return None;
    }
    let w = obui::win::wide(&file);
    unsafe {
        if file.to_lowercase().ends_with(".ico") {
            return LoadImageW(None, windows::core::PCWSTR(w.as_ptr()), IMAGE_ICON, px, px, LR_LOADFROMFILE).ok().map(|h| HICON(h.0));
        }
        let mut small = HICON::default();
        let n = ExtractIconExW(windows::core::PCWSTR(w.as_ptr()), idx, None, Some(&mut small), 1);
        (n > 0 && !small.is_invalid()).then_some(small)
    }
}

/// Store logos are often only on disk in scaled variants (StoreLogo.scale-100.png…): pick the smallest one
fn store_logo(p: &Path) -> Option<PathBuf> {
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    let dir = p.parent()?;
    let stem = p.file_stem()?.to_string_lossy().to_lowercase();
    let mut c: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|x| {
            let n = x.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            n.starts_with(&format!("{stem}.")) && n.ends_with(".png") && !n.contains("contrast")
        })
        .collect();
    c.sort_by_key(|x| std::fs::metadata(x).map(|m| m.len()).unwrap_or(u64::MAX));
    c.into_iter().next()
}

/// PNG → HICON through WIC (scaled to px)
fn png_icon(path: &Path, px: i32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let w = obui::win::wide(&path.to_string_lossy());
        let dec = f.CreateDecoderFromFilename(windows::core::PCWSTR(w.as_ptr()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let sc = f.CreateBitmapScaler().ok()?;
        sc.Initialize(&frame, px as u32, px as u32, WICBitmapInterpolationModeFant).ok()?;
        let conv = f.CreateFormatConverter().ok()?;
        conv.Initialize(&sc, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut px_data = vec![0u8; (px * px * 4) as usize];
        conv.CopyPixels(std::ptr::null(), (px * 4) as u32, &mut px_data).ok()?;
        let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: px, biHeight: -px, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::copy_nonoverlapping(px_data.as_ptr(), bits as *mut u8, px_data.len());
        let mask = CreateBitmap(px, px, 1, 1, None);
        let ii = ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: color, ..Default::default() };
        let icon = CreateIconIndirect(&ii).ok();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

// ───────────── export ─────────────

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Column titles: name, publisher, version, size, date, type
pub fn csv(list: &[Program], heads: &[&str; 6], kind: &dyn Fn(&Program) -> String) -> String {
    let mut s = String::from("\u{FEFF}"); // BOM: Excel then reads UTF-8 correctly
    s.push_str(&heads.iter().map(|h| csv_field(h)).collect::<Vec<_>>().join(","));
    s.push_str("\r\n");
    for p in list {
        let row = [p.name.clone(), p.publisher.clone(), p.version.clone(), if p.size > 0 { p.size.to_string() } else { String::new() }, p.date.clone(), kind(p)];
        s.push_str(&row.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(","));
        s.push_str("\r\n");
    }
    s
}

pub fn html(list: &[Program], title: &str, heads: &[&str; 6], kind: &dyn Fn(&Program) -> String) -> String {
    let mut s = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title><style>body{{font:14px 'Segoe UI',sans-serif;margin:24px}}table{{border-collapse:collapse}}th,td{{padding:4px 12px;border-bottom:1px solid #ddd;text-align:left}}th{{background:#f3f3f3}}td.n{{text-align:right}}</style></head><body><h1>{}</h1><table><tr>",
        html_esc(title),
        html_esc(title)
    );
    for h in heads {
        s.push_str(&format!("<th>{}</th>", html_esc(h)));
    }
    s.push_str("</tr>\n");
    for p in list {
        let size = if p.size > 0 { crate::junk::size_text(p.size) } else { String::new() };
        s.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"n\">{}</td><td>{}</td><td>{}</td></tr>\n",
            html_esc(&p.name),
            html_esc(&p.publisher),
            html_esc(&p.version),
            size,
            html_esc(&p.date),
            html_esc(&kind(p))
        ));
    }
    s.push_str("</table></body></html>\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_uris() {
        assert_eq!(install_date("20231105"), "2023-11-05");
        assert_eq!(install_date("2023/11/05"), "2023/11/05");
        assert_eq!(uri_path("file:///C:/Program%20Files/WindowsApps/x/Assets/Logo.png"), PathBuf::from(r"C:\Program Files\WindowsApps\x\Assets\Logo.png"));
    }

    #[test]
    fn export_escapes() {
        let p = Program { name: "A, \"B\" <c>".into(), publisher: "P".into(), version: "1".into(), size: 2048, date: "2024-01-02".into(), ..Default::default() };
        let heads = ["n", "p", "v", "s", "d", "t"];
        let c = csv(std::slice::from_ref(&p), &heads, &|_| "x".into());
        assert!(c.starts_with('\u{FEFF}'));
        assert!(c.contains("\"A, \"\"B\"\" <c>\",P,1,2048,2024-01-02,x"), "{c}");
        let h = html(&[p], "T", &heads, &|_| "x".into());
        assert!(h.contains("A, &quot;B&quot; &lt;c&gt;") && h.contains("2.0 KB"));
    }

    /// Reading the real machine works and finds at least something with a name
    #[test]
    fn lists_real_programs() {
        let d = desktop();
        assert!(d.iter().all(|p| !p.name.is_empty() && p.key.is_some()));
        let s = store();
        assert!(s.iter().all(|p| p.store.as_ref().is_some_and(|x| !x.full_name.is_empty())));
    }
}
