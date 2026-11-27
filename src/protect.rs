//! Things ObCleaner never touches, checked once more right before every change (exec.rs), whatever
//! a scanner proposed.
//!
//! Paths: system trees (System32, SysWOW64, WinSxS…), the folders obunlock already refuses to delete
//! (drive roots, Windows, Program Files, ProgramData, Users and profile folders themselves), files lying
//! directly in a drive root (pagefile, bootmgr…) and ObCleaner's own folder. Paths are compared after
//! resolving them (`canonicalize` = GetFinalPathNameByHandle), so 8.3 names, `..` or a junction that
//! points into System32 don't slip through.
//!
//! Registry: whole hives' system parts (SYSTEM, SAM, SECURITY…), COM registration trees, Winlogon, and a
//! set of container keys that must survive themselves (their children may go).

use std::path::{Path, PathBuf};

use crate::reg::{Hive, Key};

fn env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn windir() -> PathBuf {
    env("SystemRoot").or_else(|| env("windir")).unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// Trees that are protected with everything below them
fn protected_trees() -> Vec<PathBuf> {
    let w = windir();
    let mut v: Vec<PathBuf> = ["System32", "SysWOW64", "WinSxS", "SystemApps", "servicing", "Boot", "Fonts", "assembly", "Microsoft.NET", "SysArm32", "SystemResources", "INF"]
        .iter()
        .map(|d| w.join(d))
        .collect();
    v.push(crate::brand::exe_dir());
    v
}

/// Lower-case resolved form for comparisons (`\\?\` prefix dropped)
fn norm(p: &Path) -> String {
    let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = resolved.to_string_lossy().to_lowercase().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\unc\").map(|r| format!(r"\\{r}")).unwrap_or(s);
    let s = s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s);
    s.trim_end_matches('\\').to_string()
}

fn under(p: &str, root: &str) -> bool {
    p == root || p.strip_prefix(root).is_some_and(|r| r.starts_with('\\'))
}

/// True = never delete / move / rename this path
pub fn path_protected(p: &Path) -> bool {
    if p.as_os_str().is_empty() || obunlock::is_protected_path(p) {
        return true;
    }
    let n = norm(p);
    // a drive root itself, or a file / folder lying directly in it? only folders are allowed there
    // (C:\SomeApp is a normal residue target); root files are boot / page files
    let parts: Vec<&str> = n.split('\\').filter(|s| !s.is_empty()).collect();
    if parts.len() <= 1 || (parts.len() == 2 && !p.is_dir()) {
        return true;
    }
    // resolved once: resolving them for every path cost more than the deletes themselves (15k entries)
    static TREES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    TREES.get_or_init(|| protected_trees().iter().map(|t| norm(t)).collect()).iter().any(|t| under(&n, t))
}

/// Registry subtrees that are fully protected (lower-case, below the hive)
const KEY_TREES: &[(Hive, &str)] = &[
    (Hive::Lm, "system"),
    (Hive::Lm, "sam"),
    (Hive::Lm, "security"),
    (Hive::Lm, "hardware"),
    (Hive::Lm, "bcd00000000"),
    (Hive::Lm, r"software\microsoft\windows nt\currentversion\winlogon"),
    (Hive::Lm, r"software\microsoft\windows nt\currentversion\image file execution options"),
    (Hive::Lm, r"software\microsoft\windows\currentversion\policies"),
    (Hive::Lm, r"software\policies"),
    (Hive::Lm, r"software\classes\clsid"),
    (Hive::Lm, r"software\classes\interface"),
    (Hive::Lm, r"software\classes\typelib"),
    (Hive::Lm, r"software\classes\appid"),
    (Hive::Lm, r"software\wow6432node\classes\clsid"),
    (Hive::Lm, r"software\wow6432node\classes\interface"),
    (Hive::Lm, r"software\wow6432node\classes\typelib"),
    (Hive::Cu, r"software\classes\clsid"),
    (Hive::Cu, r"software\classes\interface"),
    (Hive::Cu, r"software\classes\typelib"),
    (Hive::Cu, r"software\microsoft\windows nt\currentversion\winlogon"),
    (Hive::Cu, r"software\microsoft\windows\currentversion\policies"),
    (Hive::Cu, r"software\policies"),
    (Hive::Cu, "control panel"),
    (Hive::Cu, "environment"),
];

/// Containers that must not be deleted themselves (children are fine)
const KEY_CONTAINERS: &[&str] = &[
    "software",
    r"software\microsoft",
    r"software\microsoft\windows",
    r"software\microsoft\windows\currentversion",
    r"software\microsoft\windows\currentversion\run",
    r"software\microsoft\windows\currentversion\runonce",
    r"software\microsoft\windows\currentversion\uninstall",
    r"software\microsoft\windows\currentversion\explorer",
    r"software\microsoft\windows\currentversion\app paths",
    r"software\microsoft\windows\currentversion\shareddlls",
    r"software\microsoft\windows nt",
    r"software\microsoft\windows nt\currentversion",
    r"software\classes",
    r"software\wow6432node",
    r"software\wow6432node\microsoft",
    r"software\wow6432node\microsoft\windows",
    r"software\wow6432node\microsoft\windows\currentversion",
    r"software\wow6432node\microsoft\windows\currentversion\run",
    r"software\wow6432node\microsoft\windows\currentversion\runonce",
    r"software\wow6432node\microsoft\windows\currentversion\uninstall",
    r"software\wow6432node\classes",
];

fn key_norm(k: &Key) -> String {
    k.path.trim_matches('\\').to_lowercase()
}

/// True = never delete this key
pub fn key_protected(k: &Key) -> bool {
    let p = key_norm(k);
    if !p.contains('\\') {
        return true; // a hive root or a top-level key (SOFTWARE, Control Panel, Printers…)
    }
    if KEY_CONTAINERS.contains(&p.as_str()) {
        return true;
    }
    in_trees(k)
}

/// True = never delete / change values inside this key
pub fn value_protected(k: &Key) -> bool {
    in_trees(k) && !extension_list(&key_norm(k))
}

fn in_trees(k: &Key) -> bool {
    let p = key_norm(k);
    KEY_TREES.iter().any(|(h, t)| *h == k.hive && under(&p, t))
}

/// The one door in Software\Policies: the values of a browser's extension force-install list
/// (`Policies\<vendor>\<browser>\ExtensionInstallForcelist`, Firefox `Extensions\Install`), what the
/// Startup page's extensions tab switches and deletes. The key itself stays protected (key_protected).
fn extension_list(p: &str) -> bool {
    let Some(rest) = p.strip_prefix(r"software\policies\") else { return false };
    let parts: Vec<&str> = rest.split('\\').collect();
    matches!(parts.as_slice(), [_, _, "extensioninstallforcelist"]) || rest == r"mozilla\firefox\extensions\install"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_paths_are_protected() {
        let w = windir();
        assert!(path_protected(&w));
        assert!(path_protected(&w.join("System32")));
        assert!(path_protected(&w.join(r"System32\drivers\etc\hosts")));
        assert!(path_protected(&w.join(r"WinSxS\x")));
        assert!(path_protected(&w.join(r"System32\..\System32\kernel32.dll")));
        assert!(path_protected(Path::new(r"C:\")));
        assert!(path_protected(Path::new(r"C:\pagefile.sys")));
        assert!(path_protected(Path::new("")));
        // ordinary junk is not
        assert!(!path_protected(&w.join(r"Temp\a.tmp")));
        assert!(!path_protected(&std::env::temp_dir().join("x.tmp")));
    }

    /// A junction in a temp folder that points into System32 resolves there and is refused
    #[test]
    fn junction_into_system32_is_protected() {
        let dir = std::env::temp_dir().join(format!("obc-prot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("sys");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(windir().join("System32")).output().map(|o| o.status.success()).unwrap_or(false);
        if ok {
            assert!(path_protected(&link));
            assert!(path_protected(&link.join("kernel32.dll")));
            let _ = std::fs::remove_dir(&link); // removes the link only
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(windir().join(r"System32\kernel32.dll").exists());
    }

    #[test]
    fn registry_rules() {
        let lm = |p: &str| Key::new(Hive::Lm, p);
        let cu = |p: &str| Key::new(Hive::Cu, p);
        assert!(key_protected(&lm("")));
        assert!(key_protected(&lm(r"SYSTEM\CurrentControlSet\Services\x")));
        assert!(key_protected(&lm(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall")));
        assert!(key_protected(&lm(r"SOFTWARE\Classes\CLSID\{0000}")));
        assert!(key_protected(&cu("Software")));
        assert!(key_protected(&cu(r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon")));
        assert!(!key_protected(&lm(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Foo")));
        assert!(!key_protected(&cu(r"Software\SomeVendor\SomeApp")));
        assert!(!key_protected(&cu(r"Software\Classes\.xyz\ShellNew")));
        assert!(value_protected(&cu(r"Environment")));
        assert!(!value_protected(&cu(r"Software\Microsoft\Windows\CurrentVersion\Run")));
        // policies: only the extension force-install lists' values open, never the keys, nothing next to them
        assert!(!value_protected(&lm(r"SOFTWARE\Policies\Google\Chrome\ExtensionInstallForcelist")));
        assert!(!value_protected(&cu(r"Software\Policies\Mozilla\Firefox\Extensions\Install")));
        assert!(key_protected(&lm(r"SOFTWARE\Policies\Google\Chrome\ExtensionInstallForcelist")));
        assert!(value_protected(&lm(r"SOFTWARE\Policies\Google\Chrome")));
        assert!(value_protected(&lm(r"SOFTWARE\Policies\Google\Chrome\ExtensionInstallBlocklist")));
        assert!(value_protected(&lm(r"SOFTWARE\Policies\Microsoft\Windows\ExtensionInstallForcelist\x")));
    }
}
