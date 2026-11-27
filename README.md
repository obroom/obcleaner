# ObCleaner

**English** · [简体中文](README.zh-CN.md)

A free, open-source cleaner for Windows, written in Rust on plain Win32. One small native exe that cleans junk,
uninstalls programs with their leftovers, manages startup items and Explorer menus, fixes dead registry entries
and unlocks files that can't be deleted.

An open-source alternative to CCleaner, Geek Uninstaller, Unlocker and ShellMenuNew, in one small exe.

## What it does

- **Junk Cleaner** — temporary files, logs, crash dumps, Windows Update cache, thumbnail cache, Recycle Bin,
  event logs, and browser caches, history, downloads list, cookies and form data (passwords and bookmarks are
  never touched). Items that come at a cost are off by default.
- **Uninstaller** — desktop programs and Store apps. Runs the program's own uninstaller and waits for it, then
  scans for leftover folders and registry keys. Broken programs can be force-removed.
- **Startup** — Run keys, Startup folders, scheduled tasks, Explorer's right-click menu, Windows services and
  browser extensions. Switch them off without losing anything, or delete them.
- **Registry** — entries pointing at programs and files that no longer exist: uninstall entries, shared DLLs,
  file types, folder "open with" defaults, App Paths, fonts, sounds and more. Only what is surely gone is offered.
- **New Menu** — every item in Explorer's right-click → New menu. Disable the ones you don't use (always
  reversible) or add your own file types.
- **File Unlocker** — find which program is holding a file or folder, free it, then delete, rename, move or copy
  it, or delete it on the next reboot. Also available as "Unlock with ObCleaner" in Explorer's context menu.

Light and dark themes follow Windows. The interface is in English and Simplified Chinese; other languages can be
added as a TOML file next to the exe (Settings → Translate generates the template).

## Safety

- Nothing is changed silently: every action is listed for you to review and confirm first.
- System folders and critical registry keys are protected and always skipped.
- Every registry change is backed up as a `.reg` file first, and every action is written to a log.
- Any run can be a dry run that only reports what would happen.
- Deleted files can go to the Recycle Bin instead of being removed permanently.

ObCleaner asks for administrator rights when it starts (a UAC prompt), since most cleaning needs them.

## Built on

- [obunlock](https://github.com/obroom/obunlock) — the file-unlocking engine (finding lockers, releasing
  handles, force delete, delete on reboot).
- [obui](https://github.com/obroom/obui) — the shared Win32 UI parts (cards, dialogs, dark mode).

Both are MIT-licensed and fetched from GitHub by Cargo.

## Building

```powershell
git clone https://github.com/obroom/obcleaner
cd obcleaner
cargo build --release      # target\release\obcleaner.exe
cargo test
```

The C runtime is linked statically (`.cargo/config.toml`), so the exe runs on a clean Windows without the
VC++ redistributable.

## Requirements

- Windows 10 or later, x64.
- To build: Rust 1.88+ (edition 2024) with the MSVC toolchain, and the Windows SDK (`rc.exe` embeds the
  icon and version info).

## License

ObCleaner is free software under the [GNU General Public License, version 3 only](LICENSE)
(SPDX: `GPL-3.0-only`). The author also offers it under other terms; for a commercial license, contact the
author through GitHub.

Contributions are welcome. By submitting one, you agree that the author may distribute it under the GPL and
under other licenses as well.

CCleaner, Geek Uninstaller, Unlocker and ShellMenuNew are trademarks of their respective owners. ObCleaner is
not affiliated with them.
