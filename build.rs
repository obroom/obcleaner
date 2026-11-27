// Embed the manifest (Common Controls v6, PerMonitorV2 DPI, long paths), the icon and VERSIONINFO.
// No winres / embed-resource crates: the MSVC linker embeds manifests natively and rc.exe ships
// with the Windows SDK. Copied from ObCommander's build.rs and trimmed.
//
// The manifest asks for `asInvoker` on purpose: main() relaunches itself elevated, so that the
// Explorer context-menu stub can read the selection and tests can start the exe unelevated.
fn main() {
    let name = std::env::var("CARGO_PKG_NAME").unwrap();
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let ver4 = {
        let mut parts: Vec<&str> = ver.split('.').collect();
        while parts.len() < 4 {
            parts.push("0");
        }
        parts[..4].join(".")
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="{name}" version="{ver4}"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    );
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out = out_dir.join("app.manifest");
    std::fs::write(&out, xml).expect("write manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", out.display());
    embed_resources(&out_dir, &name, &ver, &ver4);
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon");
    println!("cargo:rerun-if-changed=src/brand.rs");
}

/// Grab the value of `pub const <name>: &str = "...";` from src/brand.rs, so names live in one place.
fn brand_str(src: &str, name: &str) -> Option<String> {
    let pat = format!("pub const {name}: &str = \"");
    let rest = src.split_once(&pat)?.1;
    Some(rest.split_once('"')?.0.to_string())
}

/// Icon + VERSIONINFO through rc.exe. Missing rc.exe only costs the icon and properties, never the build.
fn embed_resources(out_dir: &std::path::Path, name: &str, ver: &str, ver4: &str) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=rc.exe (Windows SDK) not found, exe has no icon or version info");
        return;
    };
    let ico = root.join("assets/icon/obcleaner.ico");
    assert!(ico.exists(), "missing {}", ico.display());
    let mut script = format!("1 ICON \"{}\"\n", ico.to_string_lossy().replace('\\', "\\\\"));
    let brand = std::fs::read_to_string(root.join("src/brand.rs")).unwrap_or_default();
    let display = brand_str(&brand, "DISPLAY").unwrap_or_else(|| name.to_string());
    let vendor = brand_str(&brand, "VENDOR").unwrap_or_default();
    let ver_commas = ver4.replace('.', ",");
    script.push_str(&format!(
        r#"
1 VERSIONINFO
FILEVERSION {ver_commas}
PRODUCTVERSION {ver_commas}
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName",      "{vendor}"
      VALUE "FileDescription",  "{display}"
      VALUE "FileVersion",      "{ver}"
      VALUE "InternalName",     "{name}"
      VALUE "LegalCopyright",   "Copyright (C) 2026 {vendor}"
      VALUE "OriginalFilename", "{name}.exe"
      VALUE "ProductName",      "{display}"
      VALUE "ProductVersion",   "{ver}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    ));
    let rc_path = out_dir.join("app.rc");
    let res_path = out_dir.join("app.res");
    // UTF-16LE with BOM: rc.exe only reads Unicode when it sees the BOM (non-ASCII user names in OUT_DIR)
    let mut bytes = vec![0xFF, 0xFE];
    for u in script.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&rc_path, bytes).expect("write app.rc");
    let st = std::process::Command::new(&rc_exe).arg("/nologo").arg("/fo").arg(&res_path).arg(&rc_path).status();
    match st {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res_path.display()),
        other => println!("cargo:warning=rc.exe failed ({other:?}), exe has no icon or version info"),
    }
}

/// rc.exe from PATH, else the newest one under Windows Kits\10\bin (x64 first)
fn find_rc() -> Option<std::path::PathBuf> {
    if std::process::Command::new("rc.exe").arg("/?").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok() {
        return Some("rc.exe".into());
    }
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Ok(pf) = std::env::var(var) else { continue };
        let Ok(rd) = std::fs::read_dir(std::path::PathBuf::from(pf).join("Windows Kits").join("10").join("bin")) else { continue };
        for e in rd.flatten() {
            for arch in ["x64", "x86"] {
                let p = e.path().join(arch).join("rc.exe");
                if p.is_file() {
                    found.push(p);
                }
            }
        }
    }
    found.sort();
    found.pop()
}
