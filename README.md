# 应用一键开关 / OneClick App Switch

[简体中文](#简体中文) | [English](#english)

---

## 简体中文

一款 Windows 桌面工具：把常用软件和游戏集中在一个窗口里，用分组管理不同场景，一键全部打开或关闭，省去逐个点击的麻烦。

- 中文界面显示：**应用一键开关**
- 英文界面显示：**OneClick App Switch**
- 当前版本：**v1.12.7**
- 运行平台：Windows 10 / 11（64 位）
- 开源许可证：**GPL-3.0**

### 界面预览

<p align="center">
  <img src="预览/主窗口.png" width="31%" alt="主窗口">
  <img src="预览/设置窗口.png" width="31%" alt="设置窗口">
  <img src="预览/游戏窗口.png" width="31%" alt="游戏管理窗口">
</p>

### 功能特性

- **一键开关**：批量启动列表里的全部应用，或一键关闭正在运行的应用；关闭时会递归结束进程树，减少残留。
- **应用管理**：支持 `.exe` 程序和快捷方式，可直接拖入窗口添加；支持拖拽排序、分组、隐藏启动、启动到托盘、开机自启，以及进程掉线后自动拉起。
- **游戏模式**：游戏启动时自动关闭其他已添加应用，全部游戏退出后只恢复刚才被关闭的那批，不影响原本未运行的应用。
- **分组模式**：为办公、游戏、影音等不同场景创建分组，切换分组即可切换当前管理的应用范围。
- **定时与触发任务**：支持按指定时间、间隔、进程出现或消失自动执行启动 / 关闭，也支持通过命令行控制。
- **调试与诊断**：内置调试模式、功能自检、运行日志和诊断报告，方便排查功能联动或启动异常。
- **界面与外观**：支持圆角、真亚克力（毛玻璃）皮肤、主题色自定义、中英文界面、Resource Han Rounded CN 圆体字体、减少动效、高对比度、多显示器与高 DPI 适配；主窗口会记住上次关闭时的窗口大小，下次启动自动恢复；主界面提供右下角叠放通知、批量操作动画概览数字，以及可把程序拖入窗口任意位置添加的拖放提示条；删除分组、首次关闭选择、导入配置、启动失败与强制结束确认等提示框均为与主界面一致的主题化圆角弹窗，不再使用 Windows 原生消息框。
- **启动与关闭**：以普通权限运行时，需要管理员权限的应用会正常弹出 UAC，不需要的应用直接启动；关闭应用时优先正常关闭，超时后再强制清理，并可选关闭前确认。
- **托盘与通知**：支持关闭到托盘、托盘气泡通知、全局快捷键等。
- **检查更新**：每天首次打开软件时自动检查一次更新，发现新版本会直接弹出更新窗口；软件在后台（隐藏到托盘或最小化）时每 3 小时检查一次，发现新版本会通过 Windows 系统通知提醒，点击通知即可打开更新窗口；也可以在设置页手动点击“检查更新”查询 GitHub Releases，并直接下载最新版安装包、查看进度（有多个 `.exe` 附件时会优先选择与当前程序文件名最接近的安装包；没有 `.exe` 附件时引导到发布页手动下载）。下载完成后点击“确认安装更新”，会自动安装并替换当前版本，然后重新启动软件。

### 快速上手

1. 把程序或快捷方式直接拖进窗口，或点击主界面右上角的“＋ 添加应用”来添加。
2. 在主界面点击“一键打开全部 / 一键关闭全部”，也可以使用每行右侧的按钮单独操作或置前。
3. 点击右上角齿轮进入设置，可调整语言、主题、开机自启、后台内存回收和确认强制关闭等。
4. 游戏模式、定时 / 触发任务、分组模式等入口都在主界面，鼠标悬停即可查看说明。
5. 点击主界面右上角的“软件介绍”可查看软件简介与当前版本号。

### 命令行参数

程序支持在命令行或快捷方式中携带以下参数：

| 参数 | 说明 |
| --- | --- |
| 无参数 | 启动主界面 |
| `--show` | 显示主界面 |
| `--open-all` | 一键打开全部应用 |
| `--close-all` | 一键关闭全部应用 |
| `--group <分组名>` / `--group=<分组名>` | 操作指定分组 |
| `--autostart` | 开机自启动时使用，启动后隐藏到托盘 |

示例：

```powershell
& ".\OneClick App Switch.exe" --open-all
& ".\OneClick App Switch.exe" --group "游戏"
```

### 配置文件与数据

配置与运行数据保存在：

```text
%APPDATA%\OneClick App Switch\
```

常见文件包括：

- `apps.xml`：应用列表、分组、设置等主配置
- `tasks.txt`：定时 / 触发任务
- `run.log`：运行日志
- `diagnostics.txt`：诊断报告
- `error.log`：错误日志
- `update_check.txt`：每日自动检查更新的上次检查日期记录
- `tracked_processes.txt`：进程追踪记录
- `backups\`：配置自动备份

### 运行环境

- Windows 10 / 11 64 位
- 无需安装 .NET 运行时或 Visual C++ 运行库（已静态链接 CRT）
- 界面使用 Windows 自带的 Direct2D / DirectWrite / DirectComposition

### 从源码构建

环境要求：

- Rust 工具链（MSVC 目标）
- Visual Studio 2022 或 Visual Studio Build Tools（含“使用 C++ 的桌面开发”）
- Windows 10 / 11 SDK

在项目根目录执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1
```

构建完成后会在项目根目录生成：

```text
OneClick App Switch.exe
```

仅做语法检查可执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1 -Check
```

### 项目结构

```text
OneClick App Switch/
├─ src/                    # Rust 源码
├─ assets/
│  ├─ app.ico              # 应用图标（天蓝色多尺寸图标）
│  └─ fonts/               # 内嵌 Resource Han Rounded CN 字体与字符集
├─ 预览/                   # 界面预览截图
├─ .cargo/config.toml      # 静态链接 MSVC CRT 配置
├─ .gitignore              # Git 忽略规则
├─ Cargo.toml              # 包信息与依赖（版本号来源）
├─ Cargo.lock
├─ build.rs                # 嵌入图标、清单与版本信息
├─ build.ps1               # 一键构建脚本
├─ app.manifest            # 应用清单（DPI 等）
├─ 更新日志.txt            # 中英文版本修改记录
├─ LICENSE                 # GPL-3.0 开源许可证
├─ README.md
└─ OneClick App Switch.exe # 构建产物
```

### 版本记录

每个版本的修改内容见 [更新日志.txt](更新日志.txt)（每个版本条目内中文在上、英文在下，用分隔号隔开，逐版本成对排列）。

### 许可证

本项目采用 **GNU General Public License v3.0（GPL-3.0）** 开源许可证。

你可以自由使用、修改和分发本软件；如果分发修改后的版本，衍生作品也必须以 GPL-3.0 开源，并附带许可证文本。完整条款见项目根目录下的 [LICENSE](LICENSE) 文件，或访问 <https://www.gnu.org/licenses/gpl-3.0.html>。

---

## English

A Windows desktop utility that keeps your frequently used apps and games in one window, organizes them into groups for different scenarios, and opens or closes them all in one click — no more clicking each app one by one.

- Chinese UI name: **应用一键开关**
- English UI name: **OneClick App Switch**
- Current version: **v1.12.7**
- Platform: Windows 10 / 11 (64-bit)
- License: **GPL-3.0**

### Preview

<p align="center">
  <img src="预览/主窗口.png" width="31%" alt="Main window">
  <img src="预览/设置窗口.png" width="31%" alt="Settings window">
  <img src="预览/游戏窗口.png" width="31%" alt="Game management window">
</p>

### Features

- **One-Click Control**: Open every app in the list at once, or close all running apps in one click; closing recursively ends the process tree to avoid leftovers.
- **App Management**: Supports `.exe` programs and shortcuts, drag-and-drop adding, drag-to-reorder, groups, hidden launch, start-to-tray, auto-start on boot, and automatic relaunch if an app exits unexpectedly.
- **Game Mode**: Closes other added apps when a game starts, and after all games exit reopens only the apps it closed, leaving apps that were not running untouched.
- **Group Mode**: Create separate groups for work, games, media, and other scenarios; switch groups to change which apps are managed.
- **Scheduled & Triggered Tasks**: Automatically opens or closes apps at a set time, on an interval, or when a process starts or exits; command-line control is also supported.
- **Debug & Diagnostics**: Built-in debug mode, self-checks, run logs, and diagnostic reports for troubleshooting feature interactions and launch issues.
- **UI & Appearance**: Rounded corners, true acrylic (frosted glass) skins, custom theme colors, Chinese/English UI, Resource Han Rounded CN font, reduced motion, high contrast, multi-monitor and high-DPI support. The main window remembers its size from the last time it was closed and restores it on the next launch; it also includes stacked corner toasts, animated summary numbers for batch actions, and a drag-and-drop hint bar so you can drop programs anywhere on the window to add them. Prompts such as delete-group confirmation, first-close behavior choice, config import confirmation, launch failure, and force-close confirmation are all themed rounded dialogs matching the main UI instead of native Windows message boxes.
- **Launch & Close**: When running with normal privileges, apps that require administrator rights trigger UAC normally while others launch directly; closing prefers a graceful close first and force-cleans after a timeout, with an optional confirmation before force close.
- **Tray & Notifications**: Close to tray, tray balloon notifications, global hotkeys, and more.
- **Update Check**: Once per day on first launch, the app automatically checks for updates and opens the update window when a new version is available. While running in the background (hidden to tray or minimized), it checks again every 3 hours and shows a Windows system notification when an update is available; clicking the notification opens the update window. You can also click "Check for Updates" in Settings to query GitHub Releases manually and download the latest package with a progress bar (when several `.exe` assets exist, it picks the one whose filename best matches the current executable; if no `.exe` asset exists, it directs you to the release page for manual download). After downloading, click "Confirm Update" to automatically install it, replace the current version, and restart the app.

### Quick Start

1. Drag a program or shortcut into the window, or click "+ Add App" at the top right of the main window.
2. Use "Open All" / "Close All" in the main window, or the buttons on each row to control or bring an app to the front individually.
3. Open Settings via the gear at the top right to adjust language, theme, auto-start, background memory trimming, and Confirm Force Close.
4. Game Mode, scheduled/triggered tasks, and Group Mode are all on the main window; hover over them to see what they do.
5. Click "About" at the top right of the main window to view a short introduction and the current version.

### Command-Line Options

The program supports the following arguments in a command line or shortcut:

| Argument | Description |
| --- | --- |
| No arguments | Launch the main window |
| `--show` | Show the main window |
| `--open-all` | Open all apps |
| `--close-all` | Close all apps |
| `--group <name>` / `--group=<name>` | Operate on the specified group |
| `--autostart` | Used for auto-start on boot; starts hidden in the tray |

Examples:

```powershell
& ".\OneClick App Switch.exe" --open-all
& ".\OneClick App Switch.exe" --group "游戏"
```

### Configuration & Data

Configuration and runtime data are stored in:

```text
%APPDATA%\OneClick App Switch\
```

Common files include:

- `apps.xml`: main configuration (app list, groups, settings, etc.)
- `tasks.txt`: scheduled / triggered tasks
- `run.log`: run log
- `diagnostics.txt`: diagnostic report
- `error.log`: error log
- `update_check.txt`: last date of the daily automatic update check
- `tracked_processes.txt`: process tracking records
- `backups\`: automatic configuration backups

### Requirements

- Windows 10 / 11 64-bit
- No .NET runtime or Visual C++ redistributable required (CRT is statically linked)
- Uses the built-in Windows Direct2D / DirectWrite / DirectComposition APIs

### Build from Source

Prerequisites:

- Rust toolchain (MSVC target)
- Visual Studio 2022 or Visual Studio Build Tools (with "Desktop development with C++")
- Windows 10 / 11 SDK

Run in the project root:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1
```

After building, the executable is generated in the project root:

```text
OneClick App Switch.exe
```

Syntax check only:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1 -Check
```

### Project Structure

```text
OneClick App Switch/
├─ src/                    # Rust source code
├─ assets/
│  ├─ app.ico              # App icon (sky-blue multi-size icon)
│  └─ fonts/               # Embedded Resource Han Rounded CN fonts and charset
├─ 预览/                   # Screenshots for preview
├─ .cargo/config.toml      # Static MSVC CRT configuration
├─ .gitignore              # Git ignore rules
├─ Cargo.toml              # Package metadata and dependencies (version source)
├─ Cargo.lock
├─ build.rs                # Embeds icon, manifest, and version info
├─ build.ps1               # One-step build script
├─ app.manifest            # Application manifest (DPI, etc.)
├─ 更新日志.txt            # Bilingual changelog (Chinese + English)
├─ LICENSE                 # GPL-3.0 license
├─ README.md
└─ OneClick App Switch.exe # Build output
```

### Changelog

See [更新日志.txt](更新日志.txt) for changes in each version (Chinese and English sections included).

### License

This project is licensed under the **GNU General Public License v3.0 (GPL-3.0)**.

You are free to use, modify, and distribute this software; if you distribute a modified version, derivative works must also be open-sourced under GPL-3.0 with the license text included. See [LICENSE](LICENSE) for the full terms, or visit <https://www.gnu.org/licenses/gpl-3.0.html>.

---

[⬆ 返回顶部 / Back to top](#应用一键开关--oneclick-app-switch)