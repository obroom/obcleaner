# ObCleaner

[English](README.md) · **简体中文**

免费开源的 Windows 清理工具，用 Rust 和纯 Win32 写成。一个小巧的原生 exe，能清理垃圾、卸载软件并清掉残留、
管理启动项和资源管理器菜单、修复失效的注册表项，还能解锁删不掉的文件。

开源的 CCleaner、Geek Uninstaller、Unlocker 和 ShellMenuNew 替代品，一个小巧的 exe 全包了。

## 功能

- **垃圾清理**：临时文件、日志、错误报告和内存转储、Windows 更新缓存、缩略图缓存、回收站、事件日志，
  以及浏览器的缓存、历史、下载记录、Cookies 和表单自动填充（密码和书签绝不碰）。清掉有代价的项默认不勾。
- **软件卸载**：桌面软件和商店应用。运行软件自带的卸载程序并等它结束，再扫描残留的文件夹和注册表项。
  卸载程序坏掉的软件可以强制删除。
- **启动项**：注册表 Run、启动文件夹、计划任务、资源管理器右键菜单、Windows 服务和浏览器扩展。
  可以无损禁用，也可以删除。
- **注册表**：指向已不存在的程序和文件的项，包括卸载项、共享 DLL、文件类型、文件夹的默认打开方式、
  App Paths、字体、系统声音等。只列出确定已经不存在的。
- **新建菜单**：资源管理器右键“新建”里的所有项。不用的可以禁用（随时能恢复），也可以添加自己的文件类型。
- **文件解锁**：查出哪个程序占用了文件或文件夹，解除占用后删除、改名、移动、复制，或者重启后删除。
  也可以在资源管理器右键菜单里用“用 ObCleaner 解锁”。

深浅色跟随 Windows。界面有简体中文和英文；其他语言可以在 exe 旁边放一个 TOML 文件来添加
（设置 → 翻译成其他语言，会生成模板）。

## 安全

- 不会悄悄改动：所有操作都先列出来，你确认后才执行。
- 系统目录和关键注册表路径受保护，一律跳过。
- 每次改注册表前先备份成 `.reg` 文件，每个操作都记进日志。
- 每次执行都可以选“模拟运行”，只出报告，不改系统。
- 删除的文件可以移入回收站，不一定永久删除。

ObCleaner 启动时会申请管理员权限（弹出 UAC），因为大部分清理都需要。

## 依赖的项目

- [obunlock](https://github.com/obroom/obunlock)：文件解锁引擎（查占用、关句柄、强制删除、重启后删除）。
- [obui](https://github.com/obroom/obui)：共用的 Win32 界面零件（卡片、对话框、深色模式）。

两个都是 MIT 许可证，Cargo 会自动从 GitHub 拉取。

## 编译

```powershell
git clone https://github.com/obroom/obcleaner
cd obcleaner
cargo build --release      # target\release\obcleaner.exe
cargo test
```

C 运行库是静态链接的（见 `.cargo/config.toml`），所以没装 VC++ 运行库的干净 Windows 也能直接运行。

## 环境要求

- Windows 10 或更高版本，x64。
- 编译需要：Rust 1.88+（edition 2024）和 MSVC 工具链，以及 Windows SDK（`rc.exe` 用来嵌入图标和版本信息）。

## 许可证

ObCleaner 是自由软件，采用 [GNU 通用公共许可证第 3 版（仅限该版本）](LICENSE)（SPDX：`GPL-3.0-only`）。
作者同时以其他条款提供授权；如需商业授权，请通过 GitHub 联系作者。

欢迎贡献。提交贡献即表示你同意作者可以按 GPL 以及其他许可证分发你的贡献。

CCleaner、Geek Uninstaller、Unlocker 和 ShellMenuNew 是各自所有者的商标。ObCleaner 与它们没有任何关联。
