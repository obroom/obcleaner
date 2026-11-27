//! Find the program a command line runs, and decide whether a path really is missing.
//!
//! The rule that matters for a cleaner: "can't tell" is never "missing". Network shares, removable or
//! unplugged drives, hosts like msiexec / cmd / powershell whose real target we can't see — all of these
//! come back as [`Check::Unknown`] and are left alone.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Exists,
    Missing,
    Unknown,
}

/// %VAR% expanded the Windows way
pub fn expand(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let w = obui::win::wide(s);
    let mut buf = vec![0u16; 32768];
    let n = unsafe { windows::Win32::System::Environment::ExpandEnvironmentStringsW(windows::core::PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
}

/// Is the drive of `p` a local fixed disk that is there right now? Anything else can't be judged.
fn judgeable(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    if b.len() < 3 || b[1] != b':' || !(b[2] == b'\\' || b[2] == b'/') || !b[0].is_ascii_alphabetic() {
        return false; // UNC, relative, device paths
    }
    let root = obui::win::wide(&s[..3]);
    let t = unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(root.as_ptr())) };
    t == 3 /* DRIVE_FIXED */ && Path::new(&s[..3]).exists()
}

/// Exists / Missing for a local fixed-disk path, Unknown otherwise. Missing is only said when the system
/// says "not found" for the path, for where a 32-bit program would mean it (SysWOW64 for System32,
/// "Program Files (x86)" for "Program Files") and, without an extension, for the path + ".exe"; links
/// (Store app aliases in WindowsApps) count as there, and a path we may not read is Unknown.
pub fn check_path(p: &Path) -> Check {
    if p.as_os_str().is_empty() || !judgeable(p) {
        return Check::Unknown;
    }
    let found = |p: &Path| match std::fs::symlink_metadata(p) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    };
    match found(p) {
        Some(true) => return Check::Exists,
        None => return Check::Unknown,
        Some(false) => {}
    }
    let s = p.to_string_lossy().to_lowercase();
    let win = std::env::var("SystemRoot").unwrap_or_default().to_lowercase();
    let pf = std::env::var("ProgramFiles").unwrap_or_default().to_lowercase();
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();
    let swap = |from: &str, to: &str| (!from.is_empty() && !to.is_empty()).then(|| s.strip_prefix(&from.to_lowercase()).map(|rest| PathBuf::from(format!("{to}{rest}")))).flatten();
    // a program named without extension is started with ".exe" added (what CreateProcess does)
    let exe = p.extension().is_none().then(|| PathBuf::from(format!("{}.exe", p.display())));
    let twins = [swap(&format!(r"{win}\system32"), &format!(r"{win}\SysWOW64")), swap(&pf, &pf86), exe];
    for t in twins.iter().flatten() {
        match found(t) {
            Some(false) => {}
            Some(true) => return Check::Exists,
            None => return Check::Unknown,
        }
    }
    Check::Missing
}

/// Programs that run something else: their own file existing says nothing about the command
const HOSTS: &[&str] = &["msiexec.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "wscript.exe", "cscript.exe", "mshta.exe", "explorer.exe", "conhost.exe", "schtasks.exe", "sc.exe", "reg.exe", "regsvr32.exe", "control.exe", "dllhost.exe", "svchost.exe"];

fn search_path(name: &str) -> Option<PathBuf> {
    let w = obui::win::wide(name);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { windows::Win32::Storage::FileSystem::SearchPathW(None, windows::core::PCWSTR(w.as_ptr()), windows::core::w!(".exe"), Some(&mut buf), None) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// The program (or DLL, for rundll32) a command line points at, before checking it exists.
/// None = can't tell (a host program, a bare name not on PATH, an empty command).
pub fn target(cmd: &str) -> Option<PathBuf> {
    let cmd = expand(cmd.trim());
    if cmd.is_empty() {
        return None;
    }
    let (exe, rest) = split_exe(&cmd);
    let exe_path = if exe.contains(['\\', '/']) { PathBuf::from(&exe) } else { search_path(&exe)? };
    let name = exe_path.file_name()?.to_string_lossy().to_lowercase();
    if name == "rundll32.exe" {
        // rundll32.exe "C:\x\y.dll",Entry args  → the DLL
        let arg = rest.trim();
        let dll = if let Some(r) = arg.strip_prefix('"') { r.split('"').next()? } else { arg.split([',', ' ']).next()? };
        let dll = PathBuf::from(dll.trim());
        // LoadLibrary adds ".dll" to a name without extension (rundll32 shell32,Control_RunDLL)
        let dll = if dll.extension().is_none() { dll.with_extension("dll") } else { dll };
        return dll.to_string_lossy().contains(['\\', '/']).then_some(dll);
    }
    if HOSTS.contains(&name.as_str()) {
        return None;
    }
    Some(exe_path)
}

/// The program a command line starts, host programs included (what its publisher is read from:
/// `Explorer.exe` and `cmd.exe` are Microsoft's even though [`target`] skips them)
pub fn program(cmd: &str) -> Option<PathBuf> {
    let (exe, _) = split_exe(&expand(cmd.trim()));
    match exe.as_str() {
        "" => None,
        e if e.contains(['\\', '/']) => Some(PathBuf::from(e)),
        e => search_path(e),
    }
}

/// Split "program args": quoted program, or the shortest unquoted prefix that exists (CreateProcess
/// tries `C:\Program`, `C:\Program Files\x`, … the same way), else the first word.
fn split_exe(cmd: &str) -> (String, String) {
    if let Some(r) = cmd.strip_prefix('"') {
        return match r.split_once('"') {
            Some((e, rest)) => (e.to_string(), rest.to_string()),
            None => (r.to_string(), String::new()),
        };
    }
    let spaces: Vec<usize> = cmd.match_indices(' ').map(|(i, _)| i).chain([cmd.len()]).collect();
    for &i in &spaces {
        let cand = &cmd[..i];
        for c in [cand.to_string(), format!("{cand}.exe")] {
            if Path::new(&c).is_file() {
                return (c, cmd[i..].to_string());
            }
        }
    }
    // nothing exists: guess the program ends at ".exe" if there is one, else at the first space
    let lower = cmd.to_lowercase();
    if let Some(p) = lower.find(".exe") {
        let end = p + 4;
        return (cmd[..end].to_string(), cmd[end..].to_string());
    }
    let end = spaces[0];
    (cmd[..end].to_string(), cmd[end..].to_string())
}

/// Does the command's program exist?
pub fn check_command(cmd: &str) -> Check {
    match target(cmd) {
        Some(p) => check_path(&p),
        None => Check::Unknown,
    }
}

/// Target and arguments of a .lnk. None = not a link, or one without a file-system target
/// (advertised MSI shortcuts, shell items) — those can't be judged
pub fn shortcut(lnk: &Path) -> Option<(String, String)> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    use windows::core::Interface;
    if !lnk.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        let w = obui::win::wide(&lnk.to_string_lossy());
        pf.Load(windows::core::PCWSTR(w.as_ptr()), STGM_READ).ok()?;
        let mut buf = vec![0u16; 1024];
        // RAWPATH keeps %VARS% unexpanded; no resolving (that could search the disk or the network)
        link.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        let target = expand(&String::from_utf16_lossy(&buf[..n]));
        if target.is_empty() {
            return None;
        }
        let mut args = vec![0u16; 2048];
        let _ = link.GetArguments(&mut args);
        let an = args.iter().position(|&c| c == 0).unwrap_or(0);
        Some((target, String::from_utf16_lossy(&args[..an])))
    }
}

/// "path,index" from DisplayIcon / DefaultIcon → (path, index)
pub fn icon_location(s: &str) -> (String, i32) {
    let s = expand(s.trim()).trim_matches('"').to_string();
    if let Some((p, i)) = s.rsplit_once(',')
        && let Ok(n) = i.trim().parse::<i32>()
    {
        return (p.trim().trim_matches('"').to_string(), n);
    }
    (s, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(p: &str) -> String {
        format!("{}\\{p}", std::env::var("SystemRoot").unwrap())
    }

    #[test]
    fn finds_program() {
        assert_eq!(target(&format!("\"{}\" /x", win("notepad.exe"))), Some(PathBuf::from(win("notepad.exe"))));
        assert_eq!(target(&format!("{} a b", win("notepad.exe"))), Some(PathBuf::from(win("notepad.exe"))));
        assert_eq!(target("%SystemRoot%\\notepad.exe"), Some(PathBuf::from(win("notepad.exe"))));
        // bare name found on PATH
        assert!(target("notepad").is_some_and(|p| p.is_file()));
        // hosts can't be judged
        assert_eq!(target("MsiExec.exe /X{1234}"), None);
        assert_eq!(target("cmd /c del x"), None);
        // …but they still have a program file (for the publisher)
        assert!(program("cmd /c del x").is_some_and(|p| p.is_file()));
        assert_eq!(program("%SystemRoot%\\Explorer.exe"), Some(PathBuf::from(win("Explorer.exe"))));
        assert_eq!(program("  "), None);
        // rundll32 → the DLL
        assert_eq!(target(r#"rundll32.exe "C:\Nope Dir\x.dll",Run arg"#), Some(PathBuf::from(r"C:\Nope Dir\x.dll")));
        assert_eq!(target(r"rundll32.exe C:\nope\y.dll,Run"), Some(PathBuf::from(r"C:\nope\y.dll")));
        // a DLL named without extension is loaded with ".dll" added
        assert_eq!(target(r"rundll32.exe C:\nope\RDXService,Open %1"), Some(PathBuf::from(r"C:\nope\RDXService.dll")));
        assert_eq!(check_command(&format!(r"rundll32.exe {},Control_RunDLL", win(r"System32\shell32"))), Check::Exists);
        assert_eq!(target("   "), None);
    }

    #[test]
    fn unquoted_spaces() {
        // program with spaces, not quoted, not existing → cut after .exe
        assert_eq!(split_exe(r"C:\Program Files\Nope App\nope.exe --x").0, r"C:\Program Files\Nope App\nope.exe");
        // existing program with spaces found by trying prefixes
        let d = std::env::temp_dir().join(format!("obc cmd {}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("my app.exe");
        std::fs::write(&exe, b"").unwrap();
        let cmd = format!("{} --flag", exe.display());
        assert_eq!(split_exe(&cmd).0, exe.to_string_lossy());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_vs_unknown() {
        assert_eq!(check_command(&format!("\"{}\"", win("notepad.exe"))), Check::Exists);
        let gone = std::env::temp_dir().join("obc-definitely-missing-123.exe");
        assert_eq!(check_command(&format!("\"{}\" /S", gone.display())), Check::Missing);
        assert_eq!(check_path(Path::new(r"\\server\share\x.exe")), Check::Unknown);
        assert_eq!(check_path(Path::new("relative.exe")), Check::Unknown);
        // a drive letter that is not there
        for l in ['Q', 'R', 'S', 'T', 'U'] {
            let root = format!("{l}:\\");
            if !Path::new(&root).exists() {
                assert_eq!(check_path(Path::new(&format!("{root}x.exe"))), Check::Unknown);
                break;
            }
        }
        assert_eq!(check_command("msiexec /x {AAA}"), Check::Unknown);
    }

    /// What a 32-bit program means by System32 (SysWOW64), and Store app aliases (links that can't be
    /// opened as files) are not "missing"
    #[test]
    fn redirected_and_alias_paths_exist() {
        let w = PathBuf::from(std::env::var("SystemRoot").unwrap());
        let only32 = std::fs::read_dir(w.join("SysWOW64")).unwrap().flatten().find(|e| e.path().is_file() && !w.join("System32").join(e.file_name()).exists());
        if let Some(e) = only32 {
            assert_eq!(check_path(&w.join("System32").join(e.file_name())), Check::Exists, "{:?}", e.file_name());
        }
        // a program named without ".exe"
        assert_eq!(check_path(&w.join(r"System32\notepad")), Check::Exists);
        let apps = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap()).join(r"Microsoft\WindowsApps");
        for e in std::fs::read_dir(apps).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "exe")) {
            assert_eq!(check_path(&e.path()), Check::Exists, "{:?}", e.path());
        }
    }

    #[test]
    fn icon_locations() {
        assert_eq!(icon_location(r#""C:\a b\x.exe",-101"#), (r"C:\a b\x.exe".to_string(), -101));
        assert_eq!(icon_location(r"C:\x.ico"), (r"C:\x.ico".to_string(), 0));
    }
}
