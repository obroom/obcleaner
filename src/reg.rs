//! Registry helpers and .reg export.
//!
//! Keys are always addressed by hive + explicit path. 32-bit entries are reached through their
//! literal `WOW6432Node` path (we are a 64-bit process, so nothing gets redirected) and HKCR is never
//! written to: the real locations are `HKLM\SOFTWARE\Classes` and `HKCU\Software\Classes`.

use std::fmt::Write as _;

use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::core::PCWSTR;

use obui::win::wide;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hive {
    Lm,
    Cu,
}

impl Hive {
    pub fn hkey(self) -> HKEY {
        match self {
            Hive::Lm => HKEY_LOCAL_MACHINE,
            Hive::Cu => HKEY_CURRENT_USER,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Hive::Lm => "HKEY_LOCAL_MACHINE",
            Hive::Cu => "HKEY_CURRENT_USER",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Hive::Lm => "HKLM",
            Hive::Cu => "HKCU",
        }
    }
}

/// A key: hive + path below it (no leading backslash)
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub hive: Hive,
    pub path: String,
}

impl Key {
    pub fn new(hive: Hive, path: impl Into<String>) -> Key {
        Key { hive, path: path.into() }
    }
    pub fn child(&self, name: &str) -> Key {
        Key { hive: self.hive, path: if self.path.is_empty() { name.to_string() } else { format!("{}\\{name}", self.path) } }
    }
    pub fn parent(&self) -> Option<Key> {
        self.path.rsplit_once('\\').map(|(p, _)| Key { hive: self.hive, path: p.to_string() })
    }
    pub fn leaf(&self) -> &str {
        self.path.rsplit_once('\\').map_or(self.path.as_str(), |(_, l)| l)
    }
    /// "HKEY_CURRENT_USER\Software\X"
    pub fn full(&self) -> String {
        if self.path.is_empty() { self.hive.name().to_string() } else { format!("{}\\{}", self.hive.name(), self.path) }
    }
    /// "HKCU\Software\X" (for lists)
    pub fn short(&self) -> String {
        format!("{}\\{}", self.hive.short(), self.path)
    }
}

/// An open key, closed on drop
pub struct Open(HKEY);

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

pub fn open(k: &Key, write: bool) -> Option<Open> {
    let p = wide(&k.path);
    let mut h = HKEY::default();
    let access = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
    let r = unsafe { RegOpenKeyExW(k.hive.hkey(), PCWSTR(p.as_ptr()), Some(0), access | KEY_WOW64_64KEY, &mut h) };
    (r == ERROR_SUCCESS).then_some(Open(h))
}

pub fn exists(k: &Key) -> bool {
    open(k, false).is_some()
}

pub fn subkeys(k: &Key) -> Vec<String> {
    let Some(o) = open(k, false) else { return Vec::new() };
    let mut out = Vec::new();
    let mut buf = [0u16; 512];
    for i in 0.. {
        let mut n = buf.len() as u32;
        let r = unsafe { RegEnumKeyExW(o.0, i, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut n, None, None, None, None) };
        if r != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..n as usize]));
    }
    out
}

/// A raw value: name ("" = default), type, bytes
#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub name: String,
    pub kind: u32,
    pub data: Vec<u8>,
}

impl Value {
    /// A REG_SZ value
    pub fn sz(name: &str, s: &str) -> Value {
        Value { name: name.into(), kind: REG_SZ.0, data: s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect() }
    }
    /// REG_SZ / REG_EXPAND_SZ as text (not expanded)
    pub fn text(&self) -> Option<String> {
        if self.kind != REG_SZ.0 && self.kind != REG_EXPAND_SZ.0 {
            return None;
        }
        Some(utf16_text(&self.data))
    }
}

fn utf16_text(data: &[u8]) -> String {
    let u: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let end = u.iter().position(|&c| c == 0).unwrap_or(u.len());
    String::from_utf16_lossy(&u[..end])
}

pub fn values(k: &Key) -> Vec<Value> {
    let Some(o) = open(k, false) else { return Vec::new() };
    let mut out = Vec::new();
    let mut name = vec![0u16; 16384];
    let mut data = vec![0u8; 64 * 1024];
    let mut i = 0;
    loop {
        let mut nn = name.len() as u32;
        let mut dn = data.len() as u32;
        let mut kind = 0u32;
        let r = unsafe { RegEnumValueW(o.0, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut nn, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut dn)) };
        if r == ERROR_MORE_DATA {
            data.resize(dn as usize + 2, 0);
            continue; // same index again with a bigger buffer
        }
        if r != ERROR_SUCCESS {
            break;
        }
        out.push(Value { name: String::from_utf16_lossy(&name[..nn as usize]), kind, data: data[..dn as usize].to_vec() });
        i += 1;
    }
    out
}

pub fn value(k: &Key, name: &str) -> Option<Value> {
    let o = open(k, false)?;
    let n = wide(name);
    let mut kind = REG_VALUE_TYPE(0);
    let mut len = 0u32;
    unsafe {
        if RegQueryValueExW(o.0, PCWSTR(n.as_ptr()), None, Some(&mut kind), None, Some(&mut len)) != ERROR_SUCCESS {
            return None;
        }
        let mut data = vec![0u8; len as usize + 2];
        let mut len2 = len;
        if RegQueryValueExW(o.0, PCWSTR(n.as_ptr()), None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut len2)) != ERROR_SUCCESS {
            return None;
        }
        data.truncate(len2 as usize);
        Some(Value { name: name.to_string(), kind: kind.0, data })
    }
}

/// String value (REG_SZ / REG_EXPAND_SZ, not expanded); empty strings count as missing
pub fn string(k: &Key, name: &str) -> Option<String> {
    value(k, name).and_then(|v| v.text()).filter(|s| !s.is_empty())
}

pub fn dword(k: &Key, name: &str) -> Option<u32> {
    let v = value(k, name)?;
    (v.kind == REG_DWORD.0 && v.data.len() >= 4).then(|| u32::from_le_bytes([v.data[0], v.data[1], v.data[2], v.data[3]]))
}

/// Last write time of the key (FILETIME as u64), used as an install date when none is recorded
pub fn last_write(k: &Key) -> Option<u64> {
    let o = open(k, false)?;
    let mut ft = FILETIME::default();
    let r = unsafe { RegQueryInfoKeyW(o.0, None, None, None, None, None, None, None, None, None, None, Some(&mut ft)) };
    (r == ERROR_SUCCESS).then_some((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64)
}

fn err(r: WIN32_ERROR) -> Result<(), String> {
    if r == ERROR_SUCCESS { Ok(()) } else { Err(windows::core::Error::from(r.to_hresult()).message()) }
}

pub fn delete_tree(k: &Key) -> Result<(), String> {
    let (parent, leaf) = match k.parent() {
        Some(p) => (p, k.leaf().to_string()),
        None => return Err("refusing to delete a top-level key".into()),
    };
    let o = open(&parent, true).ok_or("cannot open parent key")?;
    let l = wide(&leaf);
    err(unsafe { RegDeleteTreeW(o.0, PCWSTR(l.as_ptr())) })?;
    // RegDeleteTree empties the key; delete the key itself too
    let r = unsafe { RegDeleteKeyExW(o.0, PCWSTR(l.as_ptr()), KEY_WOW64_64KEY.0, None) };
    if r == ERROR_SUCCESS || r == ERROR_FILE_NOT_FOUND { Ok(()) } else { err(r) }
}

pub fn delete_value(k: &Key, name: &str) -> Result<(), String> {
    let o = open(k, true).ok_or("cannot open key")?;
    let n = wide(name);
    err(unsafe { RegDeleteValueW(o.0, PCWSTR(n.as_ptr())) })
}

pub fn set(k: &Key, v: &Value) -> Result<(), String> {
    let p = wide(&k.path);
    let mut h = HKEY::default();
    err(unsafe { RegCreateKeyExW(k.hive.hkey(), PCWSTR(p.as_ptr()), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE | KEY_WOW64_64KEY, None, &mut h, None) })?;
    let o = Open(h);
    let n = wide(&v.name);
    err(unsafe { RegSetValueExW(o.0, PCWSTR(n.as_ptr()), None, REG_VALUE_TYPE(v.kind), Some(&v.data)) })
}

pub fn set_string(k: &Key, name: &str, s: &str) -> Result<(), String> {
    let data: Vec<u8> = s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
    set(k, &Value { name: name.into(), kind: REG_SZ.0, data })
}

// ───────────── .reg export ─────────────

/// What to back up: a whole key (with subkeys) or a single value
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Key(Key),
    Value(Key, String),
}

/// Text of a .reg file (Windows Registry Editor 5.00) holding the current state of `items`.
/// Items that no longer exist are skipped. Saved as UTF-16LE with BOM by [`write_file`].
pub fn export(items: &[Item]) -> String {
    let mut s = String::from("Windows Registry Editor Version 5.00\r\n");
    for it in items {
        match it {
            Item::Key(k) => export_key(&mut s, k),
            Item::Value(k, name) => {
                if let Some(v) = value(k, name) {
                    let _ = write!(s, "\r\n[{}]\r\n", k.full());
                    s.push_str(&value_line(&v));
                }
            }
        }
    }
    s
}

fn export_key(s: &mut String, k: &Key) {
    if !exists(k) {
        return;
    }
    let _ = write!(s, "\r\n[{}]\r\n", k.full());
    for v in values(k) {
        s.push_str(&value_line(&v));
    }
    for sub in subkeys(k) {
        export_key(s, &k.child(&sub));
    }
}

fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn hex_bytes(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(",")
}

/// One `"name"=data` line (with CRLF)
pub fn value_line(v: &Value) -> String {
    let name = if v.name.is_empty() { "@".to_string() } else { format!("\"{}\"", quote(&v.name)) };
    let data = match v.kind {
        k if k == REG_SZ.0 => {
            let text = utf16_text(&v.data);
            // A REG_SZ that is not a clean string (embedded newline, no terminator, odd length) goes out as hex(1)
            let clean = !text.contains(['\r', '\n']) && v.data.len().is_multiple_of(2) && v.data.len() == (text.encode_utf16().count() + 1) * 2;
            if clean { format!("\"{}\"", quote(&text)) } else { format!("hex(1):{}", hex_bytes(&v.data)) }
        }
        k if k == REG_DWORD.0 && v.data.len() == 4 => format!("dword:{:08x}", u32::from_le_bytes([v.data[0], v.data[1], v.data[2], v.data[3]])),
        k if k == REG_BINARY.0 => format!("hex:{}", hex_bytes(&v.data)),
        k => format!("hex({k:x}):{}", hex_bytes(&v.data)),
    };
    format!("{name}={data}\r\n")
}

/// Write a .reg file (UTF-16LE + BOM, what regedit itself writes)
pub fn write_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut bytes = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/// Open regedit at `k`: regedit opens the key stored in LastKey; `/m` starts a new instance even when one is open
pub fn jump(k: &Key) {
    let last = Key::new(Hive::Cu, r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit");
    // regedit accepts the path with or without its localized "Computer\" prefix
    let _ = set_string(&last, "LastKey", &k.full());
    let exe = wide("regedit.exe");
    let args = wide("/m");
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), PCWSTR(exe.as_ptr()), PCWSTR(args.as_ptr()), None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A scratch key under HKCU\Software\ObCleanerTest\<name>, removed on drop
    pub struct Scratch(pub Key);
    impl Scratch {
        pub fn new(name: &str) -> Scratch {
            let k = Key::new(Hive::Cu, format!(r"Software\ObCleanerTest\{name}-{}", std::process::id()));
            let _ = delete_tree(&k);
            Scratch(k)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = delete_tree(&self.0);
            let parent = Key::new(Hive::Cu, r"Software\ObCleanerTest");
            if subkeys(&parent).is_empty() {
                let _ = delete_tree(&parent);
            }
        }
    }

    fn sz(name: &str, s: &str) -> Value {
        Value { name: name.into(), kind: REG_SZ.0, data: s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect() }
    }

    #[test]
    fn value_lines() {
        assert_eq!(value_line(&sz("", "a\\b \"c\"")), "@=\"a\\\\b \\\"c\\\"\"\r\n");
        assert_eq!(value_line(&Value { name: "n".into(), kind: REG_DWORD.0, data: 10u32.to_le_bytes().to_vec() }), "\"n\"=dword:0000000a\r\n");
        assert_eq!(value_line(&Value { name: "b".into(), kind: REG_BINARY.0, data: vec![1, 0xab] }), "\"b\"=hex:01,ab\r\n");
        assert_eq!(value_line(&Value { name: "q".into(), kind: REG_QWORD.0, data: vec![1, 0, 0, 0, 0, 0, 0, 0] }), "\"q\"=hex(b):01,00,00,00,00,00,00,00\r\n");
        // newline inside REG_SZ can't be a quoted string
        assert!(value_line(&sz("x", "a\nb")).starts_with("\"x\"=hex(1):"));
    }

    /// Export → delete → `reg import` → every value comes back byte for byte
    #[test]
    fn export_import_roundtrip() {
        let s = Scratch::new("roundtrip");
        let k = &s.0;
        let vals = vec![
            sz("", "default"),
            sz("plain", r#"C:\Program Files\x "q".exe"#),
            Value { name: "exp".into(), kind: REG_EXPAND_SZ.0, data: "%TEMP%\\a".encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect() },
            Value { name: "multi".into(), kind: REG_MULTI_SZ.0, data: "a\0b\0\0".encode_utf16().flat_map(|u| u.to_le_bytes()).collect() },
            Value { name: "dw".into(), kind: REG_DWORD.0, data: 7u32.to_le_bytes().to_vec() },
            Value { name: "qw".into(), kind: REG_QWORD.0, data: 9u64.to_le_bytes().to_vec() },
            Value { name: "bin".into(), kind: REG_BINARY.0, data: vec![0, 1, 2, 255] },
            Value { name: "none".into(), kind: REG_NONE.0, data: vec![] },
            Value { name: "中文名".into(), kind: REG_SZ.0, data: "值\r\n两行".encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect() },
        ];
        for v in &vals {
            set(k, v).unwrap();
        }
        set(&k.child("sub"), &sz("inner", "1")).unwrap();
        let text = export(&[Item::Key(k.clone())]);
        let file = std::env::temp_dir().join(format!("obcleaner-rt-{}.reg", std::process::id()));
        write_file(&file, &text).unwrap();
        delete_tree(k).unwrap();
        assert!(!exists(k));
        let st = std::process::Command::new("reg.exe").arg("import").arg(&file).output().unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(st.status.success(), "reg import: {}", String::from_utf8_lossy(&st.stderr));
        let mut back = values(k);
        back.sort_by(|a, b| a.name.cmp(&b.name));
        let mut want = vals.clone();
        want.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(back, want);
        assert_eq!(string(&k.child("sub"), "inner").as_deref(), Some("1"));
    }

    #[test]
    fn value_export() {
        let s = Scratch::new("valexp");
        set(&s.0.child("ShellNew"), &sz("NullFile", "")).unwrap();
        let text = export(&[Item::Value(s.0.child("ShellNew"), "NullFile".into()), Item::Value(s.0.clone(), "missing".into())]);
        assert!(text.contains("\"NullFile\"=\"\""), "{text}");
        assert!(!text.contains("missing"));
    }
}
