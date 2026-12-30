// 应用一键开关 - Rust 重写版（Win32 + Direct2D 自绘界面）
#![windows_subsystem = "windows"]
#![allow(dead_code)]

mod aboutwin;
mod capture;
mod config;
mod core;
mod debugwin;
mod diag;
mod dialog;
mod elevation;
mod gamewin;
mod gfx;
mod l10n;
mod l10n_data;
mod mainwin;
mod quit_flag;
mod shell;
mod settingswin;
mod tasks;
mod taskswin;
mod theme;
mod tracker;
mod tray;
mod ui;
mod update;
mod updatewin;
mod util;
mod w32;

use crate::l10n::t;
use crate::util::to_wide;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::MSG;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

fn write_error_log(msg: &str) {
    let dir = config::config_directory();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("error.log");
    let line = format!("[{}] 异常\n{}\n", util::timestamp_compact(), msg);
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn single_instance_check(cmd_args: &[String]) -> bool {
    // 返回 true 表示可以继续运行；false 表示已有实例（已通知其显示窗口或执行命令）
    // 可用环境变量 ONECLICKAPPS_INSTANCE_SUFFIX 区分实例（用于测试/并行运行）
    let suffix = std::env::var("ONECLICKAPPS_INSTANCE_SUFFIX").unwrap_or_default();
    unsafe {
        let mname = to_wide(&format!("OneClickApps_SingleInstance_Mutex{}", suffix));
        let mutex = w32::CreateMutexW(std::ptr::null(), 0, PCWSTR(mname.as_ptr()));
        let err = w32::GetLastError();
        if err == w32::ERROR_ALREADY_EXISTS {
            if !cmd_args.is_empty() {
                // 把命令参数写入临时文件，由已有实例收到事件后读取并执行
                let dir = config::config_directory();
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(config::command_file(), cmd_args.join("\n"));
            }
            let ename = to_wide(&format!("OneClickApps_ShowWindow_Event{}", suffix));
            let ev = w32::OpenEventW(w32::SYNCHRONIZE | w32::EVENT_MODIFY_STATE, 0, PCWSTR(ename.as_ptr()));
            let mut ok = false;
            if !ev.0.is_null() {
                w32::SetEvent(ev);
                w32::CloseHandle(ev);
                ok = true;
            }
            if !ok {
                let text = t("应用一键开关已经在运行中。");
                let cap = t("应用一键开关");
                let wt = to_wide(&text);
                let wc = to_wide(&cap);
                w32::MessageBoxW(HWND(std::ptr::null_mut()), PCWSTR(wt.as_ptr()), PCWSTR(wc.as_ptr()), w32::MB_OK | w32::MB_ICONINFORMATION);
            }
            if !mutex.0.is_null() {
                w32::CloseHandle(mutex);
            }
            return false;
        }
        // 保持 mutex 句柄直到进程退出
        // 启动显示监听线程
        let ename = to_wide(&format!("OneClickApps_ShowWindow_Event{}", suffix));
        let ev = w32::CreateEventW(std::ptr::null(), 0, 0, PCWSTR(ename.as_ptr()));
        if !ev.0.is_null() {
            let ev_raw = ev.0 as isize;
            std::thread::spawn(move || {
                let h = HANDLE(ev_raw as *mut std::ffi::c_void);
                loop {
                    let r = w32::WaitForSingleObject(h, 0xFFFF_FFFF);
                    if r != 0 {
                        break;
                    }
                    if quit_flag::is_set() {
                        break;
                    }
                    let mh = MAIN_HWND.load(Ordering::Relaxed);
                    if mh != 0 {
                        w32::PostMessageW(HWND(mh as *mut std::ffi::c_void), shell::WM_APP_COMMAND, WPARAM(0), LPARAM(0));
                    }
                }
            });
        }
    }
    true
}

fn real_main() {
    let args: Vec<String> = std::env::args().collect();
    // 更新助手模式：旧进程退出后替换 exe 并重新启动新版，不初始化界面与单实例
    if let Some(pos) = args.iter().position(|a| a.eq_ignore_ascii_case("--apply-update")) {
        if pos + 3 < args.len() {
            let cfg = config::load_config();
            l10n::configure(&cfg.settings.language);
            let pid = args[pos + 3].parse::<u32>().unwrap_or(0);
            update::run_apply_update(&args[pos + 1], &args[pos + 2], pid);
        }
        return;
    }
    // 按需启动的管理员工作进程：只运行隐藏管道服务，不初始化界面与单实例
    if args.iter().any(|a| a.eq_ignore_ascii_case("--elevated-worker")) {
        l10n::configure(l10n::LANG_SYSTEM);
        let cfg = config::load_config();
        l10n::configure(&cfg.settings.language);
        elevation::run_worker_only();
        return;
    }
    let mut auto_start = false;
    let mut ui_mode = false;
    let mut cmd_args: Vec<String> = Vec::new();
    {
        let mut i = 1usize;
        while i < args.len() {
            let low = args[i].to_lowercase();
            if low == "--autostart" {
                auto_start = true;
            } else if low == "--ui" {
                ui_mode = true;
            } else if low == "--group" && i + 1 < args.len() {
                cmd_args.push(format!("--group={}", args[i + 1]));
                i += 1;
            } else if low == "--open-all" || low == "--close-all" || low == "--show" || low.starts_with("--group=") {
                cmd_args.push(low);
            }
            i += 1;
        }
    }
    // 管理员模式需要先用 COM 创建“普通权限界面”的临时快捷方式；
    // 必须在 try_run_elevated_host 之前初始化 COM，否则快捷方式创建失败会退回直接以管理员身份显示界面。
    unsafe {
        w32::CoInitializeEx(std::ptr::null(), 0x2 /* COINIT_APARTMENTTHREADED */);
    }
    if !ui_mode && core::is_process_elevated()
        && elevation::try_run_elevated_host(&args) {
            return;
        }
    // 提高系统定时器精度到 1ms，保证动画帧间隔能按显示器刷新率取整（而非默认 15.6ms 粒度）
    unsafe {
        w32::timeBeginPeriod(1);
    }
    l10n::configure(l10n::LANG_SYSTEM);
    let cfg = config::load_config();
    l10n::configure(&cfg.settings.language);

    if !single_instance_check(&cmd_args) {
        return;
    }
    // 在创建设备前应用“性能模式”：开启时使用 GPU 硬件渲染，关闭时使用 CPU 软件渲染
    gfx::set_performance_mode(cfg.settings.performance_mode);
    if let Err(e) = gfx::init_graphics() {
        let text = format!("{}{}", t("程序启动失败："), e);
        let wt = to_wide(&text);
        let wc = to_wide(&t("应用一键开关"));
        unsafe {
            w32::MessageBoxW(HWND(std::ptr::null_mut()), PCWSTR(wt.as_ptr()), PCWSTR(wc.as_ptr()), w32::MB_OK | w32::MB_ICONERROR);
        }
        return;
    }
    let hwnd = match mainwin::open(auto_start, !cmd_args.is_empty()) {
        Ok(h) => h,
        Err(e) => {
            write_error_log(&format!("启动失败：{}", e));
            let text = format!("{}{}", t("程序启动失败："), e);
            let wt = to_wide(&text);
            let wc = to_wide(&t("应用一键开关"));
            unsafe {
                w32::MessageBoxW(HWND(std::ptr::null_mut()), PCWSTR(wt.as_ptr()), PCWSTR(wc.as_ptr()), w32::MB_OK | w32::MB_ICONERROR);
            }
            return;
        }
    };
    MAIN_HWND.store(hwnd.0 as isize, Ordering::Relaxed);

    if !cmd_args.is_empty() {
        mainwin::apply_cli_args(&cmd_args);
    }

    unsafe {
        let mut last_frame = std::time::Instant::now();
        let mut last_ecg = std::time::Instant::now();
        let mut anim_active = false;
        loop {
            let mut quit = false;
            // 一批输入/交互消息处理完后穿插一帧动画绘制：
            // 既不让持续鼠标消息把 WM_PAINT 饿死（心电图停住），
            // 也不让动画帧反过来长期抢占输入消息（界面无响应）。
            for _ in 0..8 {
                let mut m: MSG = std::mem::zeroed();
                if w32::PeekMessageW(&mut m, HWND(std::ptr::null_mut()), 0, 0, w32::PM_REMOVE) == 0 {
                    break;
                }
                if m.message == w32::WM_QUIT {
                    quit = true;
                    break;
                }
                if !ui::intercept_edit_key(&m) {
                    w32::TranslateMessage(&m);
                    w32::DispatchMessageW(&m);
                }
                shell::paint_anim_frame_if_due(&mut last_frame, &mut anim_active);
            }
            if quit {
                break;
            }
            shell::paint_anim_frame_if_due(&mut last_frame, &mut anim_active);
            mainwin::ecg_tick_if_due(&mut last_ecg);
            let wait_ms = shell::anim_wait_timeout_ms(&last_frame, anim_active)
                .min(mainwin::ecg_wait_timeout_ms(&last_ecg));
            w32::MsgWaitForMultipleObjects(0, std::ptr::null(), 0, wait_ms, w32::QS_ALLINPUT);
        }
        // 退出收尾
        quit_flag::set();
        elevation::notify_shutdown();
        let _ = std::mem::size_of::<HANDLE>();
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        write_error_log(&format!("{}", info));
    }));
    let r = std::panic::catch_unwind(|| {
        real_main();
    });
    if r.is_err() {
        // 已写入 error.log，避免静默退出
    }
    // 收尾已全部完成（托盘已移除、子窗口已关闭、配置已落盘）。
    // 直接终止自身进程，跳过退出阶段的 DLL 卸载回调，避免被第三方注入的钩子 DLL 卡住导致进程残留。
    unsafe {
        w32::timeEndPeriod(1);
        w32::TerminateProcess(w32::GetCurrentProcess(), 0);
    }
}