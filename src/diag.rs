// 运行日志与诊断：run.log 轮转记录 + 诊断报告生成
use crate::config::{self, AppConfig};
use crate::{l10n::t, util, w32};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::UI::Shell::SHELLEXECUTEINFOW;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn log_file() -> std::path::PathBuf {
    let dir = config::config_directory();
    let _ = std::fs::create_dir_all(&dir);
    dir.join("run.log")
}

pub fn tasks_file() -> std::path::PathBuf {
    let dir = config::config_directory();
    let _ = std::fs::create_dir_all(&dir);
    dir.join("tasks.txt")
}

/// 运行日志单个文件上限 1MB，最多保留 3 份历史日志（run.log.1 ~ run.log.3）
const LOG_MAX_BYTES: u64 = 1024 * 1024;
const LOG_KEEP_OLD: usize = 3;

fn rotate_log_file(path: &std::path::Path) -> Result<(), String> {
    let oldest = path.with_extension(format!("log.{}", LOG_KEEP_OLD));
    if oldest.exists() {
        std::fs::remove_file(&oldest).map_err(|e| e.to_string())?;
    }
    for i in (2..=LOG_KEEP_OLD).rev() {
        let from = path.with_extension(format!("log.{}", i - 1));
        let to = path.with_extension(format!("log.{}", i));
        if from.exists() {
            std::fs::rename(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    if path.exists() {
        std::fs::rename(path, path.with_extension("log.1")).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 清空当前运行日志及所有轮转历史日志
pub fn clear_logs() -> Result<usize, String> {
    let path = log_file();
    let mut removed = 0usize;
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
        removed += 1;
    }
    for i in 1..=LOG_KEEP_OLD {
        let old = path.with_extension(format!("log.{}", i));
        if old.exists() {
            std::fs::remove_file(&old).map_err(|e| e.to_string())?;
            removed += 1;
        }
    }
    // 兼容旧版本遗留的 run.log.old
    let legacy = path.with_extension("log.old");
    if legacy.exists() {
        let _ = std::fs::remove_file(&legacy);
        removed += 1;
    }
    Ok(removed)
}

/// 追加一行运行日志，超过 1MB 自动轮转并保留最近 3 份历史日志
pub fn log(msg: &str) {
    let path = log_file();
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > LOG_MAX_BYTES {
            let _ = rotate_log_file(&path);
        }
    }
    let line = format!("[{}] {}\n", util::timestamp_compact(), msg);
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 读取最近至多 max_lines 行日志
pub fn recent_log(max_lines: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(log_file()) else {
        return vec![t("（暂无运行日志）").to_string()];
    };
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(max_lines);
    let mut out: Vec<String> = all[start..].iter().map(|s| s.to_string()).collect();
    if out.is_empty() {
        out.push(t("（暂无运行日志）").to_string());
    }
    out
}

/// 生成诊断报告并返回报告文件路径与概要文本
pub fn write_diagnostics(hwnd: windows::Win32::Foundation::HWND, exe_version: &str, cfg: &AppConfig, extra: &[String]) -> (String, String) {
    let dir = config::config_directory();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("diagnostics.txt");
    let mut out = String::new();
    out.push_str(&format!("==== {} ====\n", t("应用一键开关 · 诊断报告")));
    out.push_str(&format!("{}: {}\n", t("生成时间"), util::timestamp_compact()));
    out.push_str(&format!("{}: {}\n", t("程序版本"), exe_version));
    out.push_str(&format!("{}: {}\n", t("程序路径"), std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()));
    out.push_str(&format!("{}: {}\n", t("配置文件"), config::config_file().to_string_lossy()));
    out.push_str(&format!("{}: {}\n", t("运行日志"), log_file().to_string_lossy()));
    out.push_str(&format!("{}: {} {}\n", t("系统"), std::env::consts::OS, std::env::consts::ARCH));
    unsafe {
        let mut st = w32::SYSTEMTIME::default();
        w32::GetLocalTime(&mut st);
        out.push_str(&format!("{}: {:04}-{:02}-{:02} {:02}:{:02}:{:02}\n", t("本地时间"), st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond));
        let mut r = windows::Win32::Foundation::RECT::default();
        if w32::GetWindowRect(hwnd, &mut r) != 0 {
            out.push_str(&format!("{}: ({}, {}) - ({}, {}) {}: {}\n", t("主窗口矩形"), r.left, r.top, r.right, r.bottom, t("可见"), w32::IsWindowVisible(hwnd) != 0));
        }
        let dpi = w32::GetDpiForWindow(hwnd);
        out.push_str(&format!("{}: {}\n", t("窗口 DPI"), if dpi == 0 { 96 } else { dpi }));
    }
    out.push_str(&format!("\n---- {} ----\n", t("设置")));
    let s = &cfg.settings;
    out.push_str(&format!(
        "skin={} theme={} transparency={} language={} background={} auto_start={} game_mode={} workspace_mode={} hotkeys={} reduce_motion={} high_contrast={} performance_mode={} renderer={} tray_balloons={} trim_periodic={} confirm_force_close={} close_behavior_chosen={}\n",
        s.skin, s.theme_color, s.acrylic_transparency, s.language, s.background, s.auto_start, s.game_mode, s.workspace_mode, s.hotkeys_enabled, s.reduce_motion, s.high_contrast, s.performance_mode, if crate::gfx::is_hardware_renderer() { "GPU" } else { "CPU(WARP)" }, s.tray_balloons, s.trim_periodic, s.confirm_force_close, s.close_behavior_chosen
    ));
    out.push_str(&format!("{}: {}, {}: {}, {}: {}\n", t("应用总数"), cfg.apps.len(), t("游戏总数"), cfg.games.len(), t("分组总数"), cfg.workspaces.len()));
    if let Some(ws) = cfg.workspaces.iter().find(|w| w.id == cfg.settings.active_workspace_id) {
        out.push_str(&format!("{}: {} ({} {})\n", t("当前分组"), ws.name, ws.apps.len(), t("个应用")));
    }
    if !extra.is_empty() {
        out.push_str(&format!("\n---- {} ----\n", t("运行状态")));
        for l in extra {
            out.push_str(l);
            out.push('\n');
        }
    }
    out.push_str(&format!("\n---- {} ----\n", t("最近 80 行运行日志")));
    for l in recent_log(80) {
        out.push_str(&l);
        out.push('\n');
    }
    let _ = std::fs::write(&path, out.as_bytes());
    (path.to_string_lossy().to_string(), out)
}

/// 用系统默认程序打开文本文件（与 tasks.txt 一致，.txt 关联到 Notepad3 时就用 Notepad3）；
/// 若默认程序调用失败，再退回 CreateProcessW 直接启动系统记事本
pub fn open_text_file(path: &str) -> Result<(), u32> {
    if open_with_default(path).is_ok() {
        return Ok(());
    }
    use windows::Win32::System::Threading::{PROCESS_INFORMATION, STARTUPINFOW};
    let mut cmd = wide(&format!("\"notepad.exe\" \"{}\"", path));
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        w32::CreateProcessW(
            PCWSTR::null(),
            PWSTR(cmd.as_mut_ptr()),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    };
    if ok != 0 {
        unsafe {
            w32::CloseHandle(pi.hProcess);
            w32::CloseHandle(pi.hThread);
        }
        Ok(())
    } else {
        Err(unsafe { w32::GetLastError() })
    }
}

/// 用系统默认程序打开文件/目录
pub fn open_with_default(path: &str) -> Result<(), u32> {
    let w_file = wide(path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        hwnd: windows::Win32::Foundation::HWND(std::ptr::null_mut()),
        lpVerb: w!("open"),
        lpFile: PCWSTR(w_file.as_ptr()),
        nShow: w32::SW_SHOWNORMAL,
        ..Default::default()
    };
    unsafe {
        if w32::ShellExecuteExW(&mut info) != 0 {
            if !info.hProcess.is_invalid() {
                w32::CloseHandle(info.hProcess);
            }
            Ok(())
        } else {
            Err(w32::GetLastError())
        }
    }
}

const ZH_TASKS_TEMPLATE: &str = "# 应用一键开关 · 定时 / 触发任务\n# 可在“设置 → 定时与触发任务 → 管理任务…”中可视化添加 / 删除 / 立即执行；\n# 也可以直接编辑本文件，以 # 开头的是注释，保存后自动生效（或在设置页点“重载任务”）。\n# \n# 1) 每天定时：HH:MM open|close [分组名]\n#    例：08:30 open 工作\n#    例：22:00 close\n#    不写分组名则作用于当前全部分组（即“全部应用”）。\n# \n# 2) 间隔执行：every N分钟 open|close [分组名]\n#    例：every 120 close 游戏\n# \n# 3) 进程触发：when running|stopped 进程名或关键字 open|close [分组名]\n#    例：when running msedge.exe open 工作\n#    例：when stopped chrome.exe close\n#    进程关键字不区分大小写，匹配正在运行的进程名或完整路径。\n# \n# 每条任务占一行；执行结果会写入 run.log。\n";

const EN_TASKS_TEMPLATE: &str = "# OneClick App Switch · Scheduled / Triggered Tasks\n# Use Settings → Scheduled & Triggered Tasks → Manage Tasks… to add / delete / run tasks visually;\n# or edit this file directly. Lines starting with # are comments and take effect after saving.\n# \n# 1) Daily: HH:MM open|close [group name]\n#    e.g. 08:30 open Work\n#    e.g. 22:00 close\n#    Omit the group name to apply to all groups (all apps).\n# \n# 2) Interval: every N open|close [group name]  (N is minutes; 2h is also accepted)\n#    e.g. every 120 close Games\n# \n# 3) Process trigger: when running|stopped process-or-keyword open|close [group name]\n#    e.g. when running msedge.exe open Work\n#    e.g. when stopped chrome.exe close\n#    Process keywords are case-insensitive and match running process names or full paths.\n# \n# One task per line; results are written to run.log.\n";

pub fn tasks_template() -> &'static str {
    if crate::l10n::is_english() { EN_TASKS_TEMPLATE } else { ZH_TASKS_TEMPLATE }
}

/// 确保任务文件存在（首次写入带说明的模板）
pub fn ensure_tasks_file() -> std::path::PathBuf {
    let p = tasks_file();
    if !p.exists() {
        let _ = std::fs::write(&p, tasks_template().as_bytes());
    }
    p
}

pub fn open_log_in_shell() {
    let _ = open_text_file(&log_file().to_string_lossy());
}