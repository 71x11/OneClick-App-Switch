// 主窗口入口、命令分发、调试工具与设置应用（由 mainwin.rs 拆分出的子模块）
use super::*;

pub(super) fn tabs_tabw(w: f32) -> f32 {
    w
}

pub(super) enum ItemAct {
    Silent(bool),
    Tray(bool),
    Auto(bool),
    Start,
    Close,
    Remove,
}

// ================= 对外接口（供设置窗/游戏窗/对话框调用） =================

pub fn open(auto_start: bool, cli_mode: bool) -> Result<HWND, String> {
    shell::register_class(CLASS_MAIN, wnd_proc, HICON(std::ptr::null_mut()), false);
    let style = w32::WS_POPUP | w32::WS_THICKFRAME | w32::WS_MINIMIZEBOX | w32::WS_MAXIMIZEBOX | w32::WS_SYSMENU | w32::WS_CLIPCHILDREN;
    let ex = w32::WS_EX_APPWINDOW;
    let title = t("应用一键开关");
    let hwnd = shell::create_window(CLASS_MAIN, &title, style, ex, 0, 0, 200, 200, HWND(std::ptr::null_mut()));
    if hwnd.0.is_null() {
        return Err(t("创建主窗口失败"));
    }
    // 按上次关闭时保存的窗口大小恢复（DIP）；未保存过时使用默认 880×680 DIP
    // 并限制在工作区（不含任务栏）内居中
    let saved = config::load_config();
    let saved_w = saved.settings.window_width;
    let saved_h = saved.settings.window_height;
    let lw = if saved_w > 0 { saved_w as f32 } else { 880.0 };
    let lh = if saved_h > 0 { saved_h as f32 } else { 680.0 };
    let scale = shell::dpi_scale(hwnd);
    let work = shell::work_area_for_window(hwnd);
    let min_w = (790.0 * scale).round() as i32;
    let min_h = (590.0 * scale).round() as i32;
    let target_w = ((lw * scale).round() as i32).max(min_w);
    let target_h = ((lh * scale).round() as i32).max(min_h);
    let (w, h) = shell::clamp_size_to_work(target_w, target_h, &work, 12);
    let (x, y) = shell::center_rect_in(&work, w, h);
    unsafe {
        w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), x, y, w, h, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
    }
    shell::set_min_size(hwnd, 790, 590);
    let mut st = MainState::new(hwnd)?;
    st.auto_start_launch = auto_start;
    st.cli_mode = cli_mode;
    let mut tray = Tray::create(hwnd);
    let ttitle = st.app_title();
    tray.set_tip(&ttitle);
    st.tray = Some(tray);
    st.update_workspace_visuals();
    STATE.with(|s| *s.borrow_mut() = Some(st));
    dialog::register_owner_window(hwnd);
    unsafe {
        w32::DragAcceptFiles(hwnd, 1);
    }
    with_state(|s| s.start_application());
    Ok(hwnd)
}

pub(super) fn with_state<R>(f: impl FnOnce(&mut MainState) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return None,
        };
        b.as_mut().map(f)
    })
}

pub fn settings_clone() -> AppSettings {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.settings.clone()).unwrap_or_else(AppSettings::default))
}

/// 当前所有分组名称，供任务管理页面选择作用范围
pub fn workspace_names() -> Vec<String> {
    STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| st.workspaces.iter().map(|w| w.name.clone()).filter(|n| !n.trim().is_empty()).collect())
            .unwrap_or_default()
    })
}

/// 立即执行一条任务（不等待定时触发）；返回给界面的状态文本
pub fn run_task_now(action: tasks::TaskAction, group: &Option<String>) -> Result<String, String> {
    let res = with_state(|st| {
        let items = st.resolve_task_items(group);
        if items.is_empty() {
            let g = group.clone().unwrap_or_else(|| t("当前列表").to_string());
            return Err(tf("找不到分组“{0}”，或该分组里没有应用", &[g]));
        }
        if st.busy {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        let names: Vec<String> = items.iter().map(|i| i.entry.name.clone()).collect();
        let joined = names.join(if crate::l10n::is_english() { ", " } else { "、" });
        let g = group.clone().unwrap_or_else(|| t("当前列表").to_string());
        match action {
            tasks::TaskAction::Open => {
                diag::log(&format!("手动立即执行：启动 [{}] {}", g, joined));
                st.start_items(items, false);
                Ok(tf("正在启动 [{0}]：{1}", &[g, joined]))
            }
            tasks::TaskAction::Close => {
                diag::log(&format!("手动立即执行：关闭 [{}] {}", g, joined));
                st.close_items(items, false, true);
                Ok(tf("正在关闭 [{0}]：{1}", &[g, joined]))
            }
        }
    });
    res.unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

pub fn is_running() -> bool {
    STATE.with(|s| s.borrow().as_ref().map(|st| !st.exiting).unwrap_or(false))
}

/// 安装更新时请求主程序立即退出（不走“关闭到托盘”逻辑，便于更新助手替换 exe）
pub fn exit_for_update() {
    with_state(|st| st.exit_application());
}

/// 开启 / 关闭调试模式（仅在设置中控制调试面板入口；模拟默认都是安全的干跑）
pub fn apply_debug_mode_from_settings(on: bool) {
    with_state(|st| {
        st.settings.debug_mode = on;
        st.save_settings();
        shell::invalidate(st.hwnd);
    });
    if !on {
        crate::debugwin::close_if_open();
    }
}

// ---------------- 调试模式：一键模拟条件与自检 ----------------

#[derive(Clone)]
pub struct DebugCheck {
    pub name: String,
    pub detail: String,
    pub ok: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DebugTaskKind {
    Timed,
    Process,
}

fn debug_join(names: &[String]) -> String {
    names.join(if crate::l10n::is_english() { ", " } else { "、" })
}

/// 在应用内显示一条普通 / 错误 toast（若主窗口在后台，会按真实逻辑转为托盘气泡）
pub fn debug_show_toast(is_error: bool) -> Result<String, String> {
    with_state(|st| {
        let msg = if is_error {
            t("调试模式：这是一条错误通知示例（启动失败、关闭失败或任务异常时会出现）").to_string()
        } else {
            t("调试模式：这是一条普通通知示例（启动成功、关闭成功或自动拉起时会出现）").to_string()
        };
        diag::log(&format!("[调试] 模拟应用内{}通知：{}", if is_error { t("错误") } else { t("普通") }, msg));
        st.show_toast(&msg, is_error);
        Ok(msg)
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 直接走托盘气泡通道（用于验证系统原生通知是否正常显示）
pub fn debug_tray_balloon(is_error: bool) -> Result<String, String> {
    with_state(|st| {
        if !st.settings.tray_balloons {
            return Err(t("托盘气泡通知当前已关闭，本次模拟未显示；请先在设置中开启后再试").to_string());
        }
        let msg = if is_error {
            t("调试模式：这是一条托盘错误气泡示例").to_string()
        } else {
            t("调试模式：这是一条托盘普通气泡示例").to_string()
        };
        let title = if is_error { t("应用一键开关 - 出错了") } else { t("应用一键开关") };
        if let Some(tr) = &st.tray {
            tr.balloon(&title, &msg, is_error);
        } else {
            return Err(t("托盘图标尚未创建，无法显示托盘气泡").to_string());
        }
        diag::log(&format!("[调试] 模拟托盘气泡：{}", msg));
        Ok(msg)
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟后台定时检查发现新版本：走真实的系统托盘通知与更新窗口点击链路
pub fn debug_simulate_update_found() -> Result<String, String> {
    with_state(|st| {
        let cur = crate::update::current_version().to_string();
        let mut nums: Vec<u32> = cur.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
        let fake = if nums.len() >= 3 {
            nums[2] = nums[2].saturating_add(1);
            format!("{}.{}.{}", nums[0], nums[1], nums[2])
        } else if nums.len() == 2 {
            nums[1] = nums[1].saturating_add(1);
            format!("{}.{}", nums[0], nums[1])
        } else {
            "9.99.0".to_string()
        };
        let info = crate::update::UpdateInfo {
            version: fake.clone(),
            url: crate::update::releases_page().to_string(),
            download_url: None,
            asset_name: None,
            asset_size: None,
        };
        let title = t("应用一键开关 - 发现新版本");
        let msg = tf(
            "发现新版本 v{0}（当前 v{1}），点击此通知即可打开更新窗口",
            &[fake.clone(), cur.clone()],
        );
        if let Some(tr) = &st.tray {
            if !tr.added {
                return Err(t("托盘图标尚未创建，无法显示托盘气泡").to_string());
            }
            tr.balloon(&title, &msg, false);
        } else {
            return Err(t("托盘图标尚未创建，无法显示托盘气泡").to_string());
        }
        st.bg_update_notified_version = Some(fake.clone());
        st.pending_notify_update = Some(info);
        diag::log(&format!("[调试] 模拟后台定时检查更新：发现新版本 v{}（当前 v{}）", fake, cur));
        diag::log(&format!("[调试] 模拟后台定时检查更新：已通过系统通知提醒新版本 v{}", fake));
        Ok(tf(
            "已模拟后台发现新版本 v{0}（当前 v{1}），已通过系统通知提醒；点击通知即可打开更新窗口",
            &[fake, cur],
        ))
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 设置待弹出错误对话框并投递消息，走真实的“启动失败弹窗”链路
pub fn debug_show_error_dialog() -> Result<String, String> {
    let hwnd = with_state(|st| {
        let title = t("启动失败").to_string();
        let body = tf(
            "调试模式：这是一条模拟的启动失败弹窗，用于检查错误提示、置顶与关闭行为是否正常。\n\n应用：调试示例\n原因：{0}",
            &[t("模拟错误：找不到程序文件")],
        );
        st.pending_error_dialog = Some((title, body));
        diag::log("[调试] 模拟启动失败对话框");
        st.hwnd
    });
    match hwnd {
        Some(h) if unsafe { w32::IsWindow(h) } != 0 => {
            unsafe {
                w32::PostMessageW(h, w32::WM_APP_JOB_DONE, WPARAM(0), LPARAM(0));
            }
            Ok(t("已触发错误对话框（模拟启动失败）").to_string())
        }
        _ => Err(t("主窗口尚未准备好").to_string()),
    }
}

/// 模拟定时 / 进程触发任务：默认干跑（只记录并提示将执行什么），真实执行时才实际启动或关闭应用
pub fn debug_simulate_task(kind: DebugTaskKind, close: bool, real: bool) -> Result<String, String> {
    with_state(|st| {
        let want_action = if close { tasks::TaskAction::Close } else { tasks::TaskAction::Open };
        let mut fire: Option<tasks::TaskFire> = None;
        for task in &st.task_engine.tasks {
            let prefix_of = |tk: &tasks::TaskKind| -> String {
                match (&kind, tk) {
                    (DebugTaskKind::Timed, tasks::TaskKind::Every { .. }) => t("间隔任务"),
                    (DebugTaskKind::Timed, _) => t("定时"),
                    (DebugTaskKind::Process, _) => t("触发任务"),
                }
            };
            match kind {
                DebugTaskKind::Timed => {
                    // “启动 / 关闭”按钮必须只匹配同动作的任务，避免点关闭却命中启动任务
                    if task.action == want_action && matches!(task.kind, tasks::TaskKind::Daily { .. } | tasks::TaskKind::Every { .. }) {
                        let prefix = prefix_of(&task.kind);
                        fire = Some(tasks::TaskFire { action: task.action, group: task.group.clone(), desc: format!("{} {}", prefix, task.raw) });
                        break;
                    }
                }
                DebugTaskKind::Process => {
                    if let tasks::TaskKind::When { running, .. } = &task.kind {
                        let prefix = prefix_of(&task.kind);
                        let cand = tasks::TaskFire { action: task.action, group: task.group.clone(), desc: format!("{} {}", prefix, task.raw) };
                        let is_best = *running && task.action == tasks::TaskAction::Open;
                        if is_best {
                            fire = Some(cand);
                            break;
                        } else if fire.is_none() {
                            fire = Some(cand);
                        }
                    }
                }
            }
        }
        let fire = fire.unwrap_or_else(|| {
            let label = match kind {
                DebugTaskKind::Timed => t("定时任务（模拟）"),
                DebugTaskKind::Process => t("进程触发任务（模拟）"),
            };
            tasks::TaskFire { action: want_action, group: None, desc: label.to_string() }
        });
        let items = st.resolve_task_items(&fire.group);
        if items.is_empty() {
            return Err(t("当前列表为空，请先添加应用后再模拟").to_string());
        }
        let names: Vec<String> = items.iter().map(|i| i.entry.name.clone()).collect();
        let joined = debug_join(&names);
        let g = fire.group.clone().unwrap_or_else(|| t("当前列表").to_string());
        let act_lbl = match fire.action {
            tasks::TaskAction::Open => t("启动"),
            tasks::TaskAction::Close => t("关闭"),
        };
        if !real {
            let msg = tf(
                "调试（安全模拟）：{0} 将{1} {2} 个应用（{3}）：{4}",
                &[fire.desc.clone(), act_lbl.to_string(), items.len().to_string(), g, joined],
            );
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if st.busy {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        match fire.action {
            tasks::TaskAction::Open => {
                diag::log(&format!("[调试·真实执行] {}：启动 [{}] {}", fire.desc, g, joined));
                st.start_items(items, false);
            }
            tasks::TaskAction::Close => {
                diag::log(&format!("[调试·真实执行] {}：关闭 [{}] {}", fire.desc, g, joined));
                st.close_items(items, false, false);
            }
        }
        Ok(tf("已真实执行调试任务：{0}（{1}）", &[fire.desc.clone(), g]))
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟进程掉线自动拉起：干跑只走提示与日志；真实执行会按自动拉起流程尝试重新启动该应用
pub fn debug_simulate_auto_restart(real: bool) -> Result<String, String> {
    with_state(|st| {
        if st.items.is_empty() {
            return Err(t("当前列表为空，无法模拟自动拉起").to_string());
        }
        let found = st.items.iter().position(|i| i.entry.auto_restart);
        let idx = found.unwrap_or(0);
        let item = st.items[idx].clone();
        let name = item.entry.name.clone();
        if !real {
            let msg = if found.is_some() {
                tf("调试（安全模拟）：检测到“{0}”意外退出，将触发自动拉起（未真实启动）", std::slice::from_ref(&name))
            } else {
                tf("调试（安全模拟）：检测到“{0}”意外退出；该应用未开启自动拉起，仅演示提示", std::slice::from_ref(&name))
            };
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if found.is_none() {
            return Err(t("当前列表没有开启“自动拉起”的应用，无法真实模拟；请先开启，或使用安全模拟").to_string());
        }
        if st.busy {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        let id = item.entry.id.clone();
        if !id.is_empty() && !st.restarting_ids.iter().any(|x| x == &id) {
            st.restarting_ids.push(id);
        }
        st.auto_restart_pending = true;
        diag::log(&format!("[调试] 检测到进程退出，自动拉起：{}", name));
        st.start_items(vec![item], false);
        Ok(tf("已真实触发自动拉起：{0}（将按隐藏启动等设置启动）", &[name]))
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟游戏启动：干跑只计算会关闭哪些应用；真实执行会走 evaluate_game_mode 的游戏自动关闭链路
pub fn debug_simulate_game_start(real: bool) -> Result<String, String> {
    with_state(|st| {
        if !st.settings.game_mode {
            return Err(t("请先开启游戏模式后再模拟游戏启动").to_string());
        }
        if st.games.is_empty() {
            return Err(t("请先在“管理游戏”中添加至少一个游戏后再模拟").to_string());
        }
        let entries: Vec<AppEntry> = st.items.iter().map(|i| i.entry.clone()).collect();
        let running_ids: Vec<String> = st.items.iter().filter(|i| i.is_running).map(|i| i.entry.id.clone()).collect();
        let to_close = core::select_entries_to_close(&entries, &running_ids, &st.games);
        let names: Vec<String> = to_close.iter().map(|e| e.name.clone()).collect();
        if !real {
            let msg = if to_close.is_empty() {
                t("调试（安全模拟）：游戏已启动，当前没有需要自动关闭的应用（真实运行时会显示提示通知）").to_string()
            } else {
                tf(
                    "调试（安全模拟）：游戏已启动，将自动关闭 {0} 个应用：{1}",
                    &[to_close.len().to_string(), debug_join(&names)],
                )
            };
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if st.busy || st.game_automation {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        if st.game_session_active {
            return Err(t("已有游戏会话进行中，请先模拟游戏退出").to_string());
        }
        st.debug_fake_game_running = true;
        st.game_any_running = true;
        st.game_was_running = false;
        diag::log("[调试] 模拟游戏启动，交给游戏模式自动处理");
        st.evaluate_game_mode();
        Ok(t("已真实模拟游戏启动，游戏模式正在按规则处理").to_string())
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟游戏退出：干跑只计算会恢复哪些应用；真实执行会走恢复之前被关闭应用的链路
pub fn debug_simulate_game_exit(real: bool) -> Result<String, String> {
    with_state(|st| {
        if !st.game_session_active {
            let msg = t("调试（安全模拟）：当前没有进行中的游戏会话，模拟游戏退出不会触发恢复").to_string();
            if !real {
                diag::log(&format!("[调试·干跑] {}", msg));
                st.show_toast(&msg, false);
            }
            return Ok(msg);
        }
        let to_open = core::select_entries_to_reopen(&st.game_closed_entries, &st.game_closed_ids);
        let names: Vec<String> = to_open.iter().map(|e| e.name.clone()).collect();
        if !real {
            let msg = if to_open.is_empty() {
                t("调试（安全模拟）：游戏已退出，没有需要恢复的应用").to_string()
            } else {
                tf(
                    "调试（安全模拟）：游戏已退出，将重新打开 {0} 个之前关闭的应用：{1}",
                    &[to_open.len().to_string(), debug_join(&names)],
                )
            };
            diag::log(&format!("[调试·干跑] {}", msg));
            st.show_toast(&msg, false);
            return Ok(msg);
        }
        if st.busy || st.game_automation {
            return Err(t("程序正在执行其他操作，请稍候再试").to_string());
        }
        st.debug_fake_game_running = false;
        st.game_any_running = false;
        st.game_was_running = true;
        diag::log("[调试] 模拟游戏退出，交给游戏模式恢复之前关闭的应用");
        st.evaluate_game_mode();
        Ok(t("已真实模拟游戏退出，正在恢复之前关闭的应用").to_string())
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 模拟进入后台 / 回到前台：不会隐藏主窗口，只执行后台优先级、轮询和内存回收相关逻辑
pub fn debug_simulate_background(enter: bool) -> Result<String, String> {
    with_state(|st| {
        if enter {
            core::set_background_priority(true);
            core::trim_working_set();
            let msg = t("调试：已模拟进入后台（切换后台优先级并立即回收一次内存，主窗口保持显示）").to_string();
            diag::log(&format!("[调试] {}", msg));
            st.show_toast(&msg, false);
            Ok(msg)
        } else {
            core::set_background_priority(false);
            st.update_polling_state();
            let msg = t("调试：已模拟回到前台（恢复前台优先级与列表轮询）").to_string();
            diag::log(&format!("[调试] {}", msg));
            st.show_toast(&msg, false);
            Ok(msg)
        }
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 调试窗口关闭或关闭调试模式时调用：按主窗口当前真实前后台状态恢复进程优先级与轮询
pub fn debug_cleanup() {
    with_state(|st| {
        if st.debug_fake_game_running {
            st.debug_fake_game_running = false;
            st.game_any_running = false;
            st.game_was_running = true;
            st.evaluate_game_mode();
        }
        st.update_polling_state();
    });
}

/// 立即触发一次与后台相同的内存回收，便于观察是否正常执行
pub fn debug_trim_memory() -> Result<String, String> {
    with_state(|st| {
        core::trim_working_set();
        let msg = t("调试：已立即执行一次内存回收").to_string();
        diag::log(&format!("[调试] {}", msg));
        st.show_toast(&msg, false);
        Ok(msg)
    })
    .unwrap_or_else(|| Err(t("主窗口尚未准备好").to_string()))
}

/// 一键自检：检查配置、语言、任务、进程、托盘、快捷键与窗口状态，并返回逐项结果
pub fn debug_self_test() -> Vec<DebugCheck> {
    let sep = if crate::l10n::is_english() { "; " } else { "；" };
    let raw = with_state(|st| {
        let mut out: Vec<(String, bool, String)> = Vec::new();

        // 1. 主窗口与 STATE
        let hwnd_ok = unsafe { w32::IsWindow(st.hwnd) } != 0;
        let ok = hwnd_ok && !st.exiting && st.ui.width > 0.0;
        out.push((
            t("主窗口与状态机").to_string(),
            ok,
            if ok {
                tf("主窗口句柄有效，界面宽度 {0} 逻辑像素", &[format!("{:.0}", st.ui.width)])
            } else {
                t("主窗口句柄异常、界面宽度为 0，或程序正在退出").to_string()
            },
        ));

        // 2. 托盘图标
        let tray_ok = st.tray.is_some();
        out.push((
            t("托盘图标").to_string(),
            tray_ok,
            if tray_ok { t("托盘图标对象已创建").to_string() } else { t("托盘图标未创建，最小化后可能无法从托盘恢复窗口").to_string() },
        ));

        // 3. 全局快捷键
        let (hk_ok, hk_detail) = if !st.settings.hotkeys_enabled {
            (true, t("全局快捷键已在设置中关闭").to_string())
        } else if st.hotkeys_registered {
            (true, t("Ctrl+Alt+O / Ctrl+Alt+C 注册正常").to_string())
        } else {
            (false, t("设置已开启快捷键但注册失败，可能被其他程序占用").to_string())
        };
        out.push((t("全局快捷键").to_string(), hk_ok, hk_detail));

        // 4. 应用列表完整性
        let mut errs: Vec<String> = Vec::new();
        let mut seen_ids: Vec<String> = Vec::new();
        for it in &st.items {
            let e = &it.entry;
            if e.name.trim().is_empty() {
                errs.push(t("存在名称为空的应用").to_string());
            }
            if e.executable_path.trim().is_empty() {
                errs.push(tf("“{0}”没有程序路径", std::slice::from_ref(&e.name)));
            }
            if !e.id.is_empty() {
                if seen_ids.iter().any(|x| x == &e.id) {
                    errs.push(tf("应用 ID 重复：{0}", std::slice::from_ref(&e.name)));
                } else {
                    seen_ids.push(e.id.clone());
                }
            }
        }
        let ok = errs.is_empty();
        out.push((
            t("应用列表与 ID 唯一性").to_string(),
            ok,
            if ok {
                tf("当前列表 {0} 个应用，名称 / 路径 / ID 检查通过", &[st.items.len().to_string()])
            } else {
                tf("{0} 个问题：{1}", &[errs.len().to_string(), errs.join(sep)])
            },
        ));

        // 5. 分组状态
        let ws_ok = if st.settings.workspace_mode && !st.workspaces.is_empty() {
            st.active_ws.is_some_and(|i| i < st.workspaces.len())
        } else {
            true
        };
        out.push((
            t("分组与当前分组").to_string(),
            ws_ok,
            if ws_ok {
                tf("共 {0} 个分组，当前分组索引有效", &[st.workspaces.len().to_string()])
            } else {
                t("分组模式已开启，但当前分组索引超出范围").to_string()
            },
        ));

        // 6. 配置序列化
        let cfg = AppConfig {
            apps: st.simple_entries.clone(),
            games: st.games.clone(),
            workspaces: st.workspaces.clone(),
            settings: st.settings.clone(),
        };
        let xml = config::serialize_config(&cfg);
        let ok = xml.contains("<Settings>") && xml.contains("<DebugMode>") && xml.contains("<Language>") && xml.len() > 200;
        out.push((
            t("配置序列化").to_string(),
            ok,
            if ok {
                tf("配置可正常序列化（{0} 字节）", &[xml.len().to_string()])
            } else {
                t("配置序列化结果缺少必要节点").to_string()
            },
        ));

        // 7. 配置目录可写
        let dir = config::config_directory();
        let tmp = dir.join(".debug_write_test");
        let dir_ok = std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&tmp, b"ok").is_ok() && std::fs::read(&tmp).map(|v| v == b"ok").unwrap_or(false);
        let _ = std::fs::remove_file(&tmp);
        out.push((
            t("配置目录可写").to_string(),
            dir_ok,
            if dir_ok {
                tf("可正常读写：{0}", &[dir.display().to_string()])
            } else {
                tf("无法写入配置目录：{0}", &[dir.display().to_string()])
            },
        ));

        // 8. 备份目录
        let bdir = config::backups_directory();
        let b_ok = std::fs::create_dir_all(&bdir).is_ok() && bdir.is_dir();
        out.push((
            t("配置备份目录").to_string(),
            b_ok,
            if b_ok {
                tf("备份目录可用：{0}", &[bdir.display().to_string()])
            } else {
                tf("无法创建备份目录：{0}", &[bdir.display().to_string()])
            },
        ));

        // 9. 英文词典完整性
        let total_dict = crate::l10n_data::DICT.len();
        let mut bad_key: Option<String> = None;
        for (k, v) in crate::l10n_data::DICT {
            let bad = v.trim().is_empty() || v.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
            if bad {
                bad_key = Some((*k).to_string());
                break;
            }
        }
        let ok = bad_key.is_none();
        out.push((
            t("英文翻译词典完整性").to_string(),
            ok,
            if ok {
                tf("共 {0} 条英文翻译，无空译文或残留中文", &[total_dict.to_string()])
            } else {
                tf("发现疑似未翻译条目：{0}", &[bad_key.unwrap_or_default()])
            },
        ));

        // 10. 任务文件与解析往返
        let roundtrip = |def: tasks::TaskDef| -> bool {
            let line = def.to_line();
            match tasks::parse_one(&line) {
                Some(back) => back.kind == def.kind && back.action == def.action && back.group == def.group,
                None => false,
            }
        };
        let samples = [
            tasks::TaskDef { kind: tasks::TaskKind::Daily { hour: 7, minute: 30 }, action: tasks::TaskAction::Open, group: Some("全部".to_string()) },
            tasks::TaskDef { kind: tasks::TaskKind::Every { minutes: 5 }, action: tasks::TaskAction::Close, group: Some("工作".to_string()) },
            tasks::TaskDef { kind: tasks::TaskKind::When { running: true, proc_key: "game.exe".to_string() }, action: tasks::TaskAction::Open, group: None },
        ];
        let rt_ok = samples.iter().all(|d| roundtrip(d.clone()));
        let (defs, invalid) = tasks::load_defs();
        let ok = rt_ok && invalid == 0;
        out.push((
            t("任务解析与任务文件").to_string(),
            ok,
            if ok {
                tf("3 种任务格式往返解析正常；当前任务文件载入 {0} 条，无格式错误", &[defs.len().to_string()])
            } else if !rt_ok {
                t("任务文本的生成 / 解析往返不一致").to_string()
            } else {
                tf("任务文件有 {0} 行无法识别", &[invalid.to_string()])
            },
        ));

        // 11. 进程枚举
        let procs = core::process_snapshot();
        let pid = std::process::id();
        let ok = !procs.is_empty() && procs.iter().any(|p| p.pid == pid);
        out.push((
            t("进程枚举").to_string(),
            ok,
            if ok {
                tf("枚举到 {0} 个进程，包含当前进程 PID {1}", &[procs.len().to_string(), pid.to_string()])
            } else {
                tf("进程枚举异常（共 {0} 个，未找到当前 PID {1}）", &[procs.len().to_string(), pid.to_string()])
            },
        ));

        // 12. 任务引擎运行状态
        let ok = st.task_engine.seen_invalid.is_empty()
            && st.refresh_items_len <= st.items.len()
            && (st.prev_running.is_empty() || st.prev_running.len() == st.items.len());
        out.push((
            t("任务引擎与轮询状态").to_string(),
            ok,
            if ok {
                tf("已载入任务 {0} 条，自动拉起记录 {1} 条，轮询快照一致", &[st.task_engine.tasks.len().to_string(), st.prev_running.len().to_string()])
            } else {
                tf(
                    "任务引擎状态异常：任务格式错误 {0} 条，刷新长度 {1}/{2}，上次运行快照 {3}",
                    &[st.task_engine.seen_invalid.len().to_string(), st.refresh_items_len.to_string(), st.items.len().to_string(), st.prev_running.len().to_string()],
                )
            },
        ));

        // 13. 子窗口句柄
        let sh_ok = st.settings_hwnd.0.is_null() || unsafe { w32::IsWindow(st.settings_hwnd) } != 0;
        let gh_ok = st.game_hwnd.0.is_null() || unsafe { w32::IsWindow(st.game_hwnd) } != 0;
        let ok = sh_ok && gh_ok;
        out.push((
            t("子窗口句柄").to_string(),
            ok,
            if ok { t("设置 / 游戏管理窗口句柄状态正常").to_string() } else { t("检测到已失效的子窗口句柄").to_string() },
        ));

        // 14. 外观参数合法性
        let hex_ok = |s: &str| s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit());
        let palette_ok = theme::PALETTE.iter().all(|(_, hex)| hex_ok(hex));
        let skin_ok = st.settings.skin == config::SKIN_DEFAULT || st.settings.skin == config::SKIN_ACRYLIC;
        let ok = palette_ok && hex_ok(&st.settings.theme_color) && (0..=100).contains(&st.settings.acrylic_transparency) && skin_ok;
        out.push((
            t("主题色与透明度参数").to_string(),
            ok,
            if ok {
                tf("调色板 {0} 色有效，当前主题色 {1}，透明度 {2}%", &[theme::PALETTE.len().to_string(), st.settings.theme_color.clone(), st.settings.acrylic_transparency.to_string()])
            } else {
                t("主题色、皮肤或亚克力透明度参数超出合法范围").to_string()
            },
        ));

        out
    })
    .unwrap_or_default();

    let passed = raw.iter().filter(|(_, ok, _)| *ok).count();
    let total = raw.len();
    diag::log(&format!("[调试] 自检完成：{}/{} 项通过", passed, total));
    for (name, ok, detail) in &raw {
        diag::log(&format!("[调试] 自检 {}：{} — {}", if *ok { "通过" } else { "失败" }, name, detail));
    }
    raw.into_iter()
        .map(|(name, ok, detail)| DebugCheck { name, detail, ok })
        .collect()
}

/// 外观设置变化（主题色 / 皮肤 / 透明度）：立即应用到主窗口并保存
pub fn apply_appearance_from_settings(s: &AppSettings) {
    with_state(|st| {
        st.settings.theme_color = s.theme_color.clone();
        st.settings.skin = s.skin.clone();
        st.settings.acrylic_transparency = s.acrylic_transparency;
        st.settings.reduce_motion = s.reduce_motion;
        st.settings.high_contrast = s.high_contrast;
        theme::normalize_settings(&mut st.settings);
        st.save_settings();
        st.refresh_theme();
        shell::invalidate(st.hwnd);
        let gh = st.game_hwnd;
        if !gh.0.is_null() {
            unsafe {
                w32::PostMessageW(gh, shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
        let shw = st.settings_hwnd;
        if !shw.0.is_null() {
            unsafe {
                w32::PostMessageW(shw, shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
    });
    crate::taskswin::notify_refresh();
    crate::debugwin::notify_refresh();
    crate::aboutwin::notify_refresh();
}

pub fn apply_background_from_settings(on: bool) {
    with_state(|st| {
        st.settings.background = on;
        st.settings.close_behavior_chosen = true;
        st.save_settings();
        let shw = st.settings_hwnd;
        if !shw.0.is_null() {
            unsafe {
                w32::PostMessageW(shw, shell::WM_APP_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
    });
    crate::aboutwin::notify_refresh();
}

pub fn apply_tray_balloons_from_settings(on: bool) {
    with_state(|st| {
        st.settings.tray_balloons = on;
        st.save_settings();
        let tip = st.tray_tip_text();
        if let Some(tr) = st.tray.as_mut() {
            tr.set_tip(&tip);
        }
    });
}

pub fn apply_trim_periodic_from_settings(on: bool) {
    with_state(|st| {
        st.settings.trim_periodic = on;
        st.save_settings();
        // 如果当前已经在后台而回收定时器还没启动，开启后立即补上 60 秒周期定时
        if on && !st.is_active_for_polling() && !st.trim_timer_on {
            unsafe {
                w32::SetTimer(st.hwnd, TIMER_TRIM, 60000, None);
            }
            st.trim_timer_on = true;
        }
    });
}

pub fn apply_confirm_force_close_from_settings(on: bool) {
    with_state(|st| {
        st.settings.confirm_force_close = on;
        st.save_settings();
    });
}

/// 打开运行日志 run.log
pub fn open_run_log() {
    diag::log("用户从设置页打开运行日志");
    diag::open_log_in_shell();
}

/// 生成诊断报告，返回报告文件路径与概要（供设置页弹窗显示）
pub fn make_diagnostics() -> (String, String) {
    let mut cfg = AppConfig::default();
    let mut extra: Vec<String> = Vec::new();
    let mut hwnd = HWND(std::ptr::null_mut());
    let mut version = env!("CARGO_PKG_VERSION").to_string();
    with_state(|st| {
        st.sync_backing();
        cfg.apps = st.simple_entries.clone();
        cfg.games = st.games.clone();
        cfg.workspaces = st.workspaces.clone();
        cfg.settings = st.settings.clone();
        hwnd = st.hwnd;
        extra.push(tf("主窗口可见: {0}，忙碌: {1}，刷新中: {2}", &[format!("{}", unsafe { w32::IsWindowVisible(st.hwnd) != 0 }), st.busy.to_string(), st.refresh_inflight.to_string()]));
        extra.push(tf("当前列表应用数: {0}", &[st.items.len().to_string()]));
        for it in &st.items {
            extra.push(tf(
                "  - {0} | 运行中={1} | 隐藏启动={2} | 启动到托盘={3} | 自动拉起={4}",
                &[
                    it.entry.name.clone(),
                    it.is_running.to_string(),
                    it.entry.silent_launch.to_string(),
                    it.entry.tray_on_silent.to_string(),
                    it.entry.auto_restart.to_string(),
                ],
            ));
        }
        extra.push(tf("已载入自动化任务: {0} 条", &[st.task_engine.tasks.len().to_string()]));
        for e in &st.task_engine.seen_invalid {
            extra.push(tf("任务格式提示: {0}", std::slice::from_ref(e)));
        }
    });
    let (path, content) = diag::write_diagnostics(hwnd, &version, &cfg, &extra);
    // 取前 28 行作为弹窗概要；完整内容在 diagnostics.txt
    let preview: Vec<String> = content.lines().take(28).map(|s| s.to_string()).collect();
    version.clear();
    (path, preview.join("\n"))
}

/// 打开 tasks.txt（首次自动生成模板）
pub fn open_tasks_file() -> Result<String, String> {
    let p = diag::ensure_tasks_file();
    let ps = p.to_string_lossy().to_string();
    match diag::open_with_default(&ps) {
        Ok(()) => Ok(ps),
        Err(_) => Err(ps),
    }
}

/// 立即重新载入任务文件，返回 (有效任务数, 格式错误列表)
pub fn reload_tasks_now() -> (usize, Vec<String>) {
    with_state(|st| {
        st.task_engine.load_if_changed(true);
        st.task_queue.clear();
        (st.task_engine.tasks.len(), st.task_engine.seen_invalid.clone())
    })
    .unwrap_or((0, Vec::new()))
}

pub fn apply_autostart_from_settings(want: bool) -> Result<(), String> {
    core::try_set_auto_start(want)?;
    with_state(|st| {
        st.settings.auto_start = want;
        st.save_settings();
    });
    Ok(())
}

/// 开关全局快捷键，返回是否成功注册（开启时）
pub fn apply_hotkeys_from_settings(enabled: bool) -> bool {
    with_state(|st| {
        st.settings.hotkeys_enabled = enabled;
        st.save_settings();
        st.register_hotkeys();
        st.hotkeys_registered
    })
    .unwrap_or(false)
}

pub fn apply_cli_args(args: &[String]) {
    with_state(|st| st.apply_cli_args(args));
}

pub fn take_pending_command() -> Vec<String> {
    let f = config::command_file();
    if let Ok(s) = std::fs::read_to_string(&f) {
        let _ = std::fs::remove_file(&f);
        s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
    } else {
        Vec::new()
    }
}

/// 把当前配置导出到指定文件夹，返回导出文件完整路径
pub fn export_config_to_folder(folder: &str) -> Result<String, String> {
    STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return Err(t("正在处理中，请稍候")),
        };
        let Some(st) = b.as_mut() else {
            return Err(t("程序尚未就绪"));
        };
        st.sync_backing();
        let cfg = AppConfig {
            apps: st.simple_entries.clone(),
            games: st.games.clone(),
            workspaces: st.workspaces.clone(),
            settings: st.settings.clone(),
        };
        let data = config::serialize_config(&cfg);
        let name = if crate::l10n::is_english() {
            format!("OneClick App Switch-Config-{}.xml", util::now_unix_ms())
        } else {
            format!("应用一键开关-配置-{}.xml", util::now_unix_ms())
        };
        let path = std::path::PathBuf::from(folder).join(name);
        std::fs::write(&path, data.as_bytes()).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().to_string())
    })
}

/// 导入指定 XML 配置，保存后重启程序以完整生效
pub fn import_config_and_restart(path: &str) -> Result<(), String> {
    let cfg = config::load_config_from_path(std::path::Path::new(path))?;
    config::save_config(&cfg)?;
    with_state(|st| {
        if st.restarting {
            return;
        }
        st.restarting = true;
        if std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() == Some("1") {
            return;
        }
        unsafe {
            w32::SetTimer(st.hwnd, 9, 420, None);
        }
    });
    Ok(())
}

pub fn apply_language_from_settings(lang: &str) {
    let norm = crate::l10n::normalize_setting(lang).to_string();
    with_state(|st| {
        st.settings.language = norm;
        st.save_settings();
        if st.restarting {
            return;
        }
        st.restarting = true;
        if std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() == Some("1") {
            return;
        }
        // 延迟重启：稍后由定时消息触发
        unsafe {
            w32::SetTimer(st.hwnd, 9, 380, None);
        }
    });
}

/// 保存“性能模式”设置并自动重启（渲染后端是进程级单例，需要重启后重建 Direct3D 设备）
pub fn apply_performance_mode_from_settings(on: bool) {
    with_state(|st| {
        st.settings.performance_mode = on;
        st.save_settings();
        if st.restarting {
            return;
        }
        st.restarting = true;
        if std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() == Some("1") {
            return;
        }
        unsafe {
            w32::SetTimer(st.hwnd, 9, 380, None);
        }
    });
}

pub fn restart_for_language_change() {
    let exe = core::current_exe_path();
    // 延迟约 1 秒后重新启动自身（等旧实例完全退出、释放单实例互斥体与托盘图标）
    let cmd = format!("ping -n 2 127.0.0.1 >nul & start \"\" \"{}\"", exe);
    // 用系统目录下 cmd.exe 的完整路径，经 raw_arg 原样传递命令行（/c 的参数不能被额外加引号转义）
    let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let cmd_exe = format!("{}\\System32\\cmd.exe", sysroot);
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new(&cmd_exe)
        .raw_arg(format!("/c {}", cmd))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(w32::CREATE_NO_WINDOW)
        .spawn();
    with_state(|st| st.exit_application());
}


pub fn save_games_from_game_window() {
    with_state(|st| st.save_games());
}

pub fn save_game_directory(dir: &str) {
    with_state(|st| {
        if st.settings.game_scan_directory.eq_ignore_ascii_case(dir) {
            return;
        }
        st.settings.game_scan_directory = dir.to_string();
        st.save_settings();
    });
}

pub fn games_list() -> Vec<AppEntry> {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.games.clone()).unwrap_or_default())
}

pub fn game_scan_directory() -> String {
    STATE.with(|s| s.borrow().as_ref().map(|st| st.settings.game_scan_directory.clone()).unwrap_or_default())
}

/// 游戏窗口修改已添加游戏后写回
pub fn set_games(games: Vec<AppEntry>) {
    with_state(|st| {
        st.games = games;
        st.save_games();
    });
}

pub fn set_settings_hwnd(h: HWND) {
    with_state(|st| st.settings_hwnd = h);
}

pub fn set_game_hwnd(h: HWND) {
    with_state(|st| st.game_hwnd = h);
}

pub fn set_dialog_open(open: bool) {
    with_state(|st| {
        st.dialog_open = open;
        shell::invalidate(st.hwnd);
    });
}

/// 分组命名对话框返回：kind 0 新建 / 1 重命名
pub fn on_workspace_dialog_result(kind: u32, result: Option<String>) {
    with_state(|st| {
        let Some(name) = result else { return };
        if kind == 0 {
            st.add_workspace(&name);
        } else {
            st.rename_active_workspace(&name);
        }
    });
}

// ================= 消息分发 =================

fn dispatch(hwnd: HWND, cmd: Cmd) {
    match cmd {
        Cmd::AddApps => {
            let title = t("选择要添加的应用");
            let filter = t("应用程序或快捷方式 (*.exe;*.lnk)|*.exe;*.lnk|应用程序 (*.exe)|*.exe|快捷方式 (*.lnk)|*.lnk");
            let files = shell::pick_files(hwnd, &title, &filter);
            if !files.is_empty() {
                with_state(|st| st.add_files(files));
            }
        }
        Cmd::ShowAbout => {
            if let Err(e) = aboutwin::open(hwnd) {
                with_state(|st| st.show_toast(&e, true));
            }
        }
        Cmd::ShowSettings => {
            let existing = STATE.with(|s| s.borrow().as_ref().map(|st| st.settings_hwnd).unwrap_or(HWND(std::ptr::null_mut())));
            if !existing.0.is_null() && unsafe { w32::IsWindow(existing) } != 0 {
                unsafe {
                    if w32::IsIconic(existing) != 0 {
                        w32::ShowWindow(existing, w32::SW_RESTORE);
                    }
                    w32::SetForegroundWindow(existing);
                }
            } else if let Ok(h) = settingswin::open(hwnd) {
                set_settings_hwnd(h);
            }
        }
        Cmd::ShowGame => {
            let existing = STATE.with(|s| s.borrow().as_ref().map(|st| st.game_hwnd).unwrap_or(HWND(std::ptr::null_mut())));
            if !existing.0.is_null() && unsafe { w32::IsWindow(existing) } != 0 {
                unsafe {
                    if w32::IsIconic(existing) != 0 {
                        w32::ShowWindow(existing, w32::SW_RESTORE);
                    }
                    w32::SetForegroundWindow(existing);
                }
            } else if let Ok(h) = gamewin::open(hwnd) {
                set_game_hwnd(h);
            }
        }
        Cmd::NewWorkspace => {
            let (names, count) = STATE.with(|s| {
                s.borrow().as_ref().map(|st| (st.workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>(), st.workspaces.len())).unwrap_or_default()
            });
            let initial = format!("{}{}", t("分组 "), count + 1);
            let _ = dialog::open(hwnd, 0, &t("新建分组"), &t("给新的分组起个名字："), &initial, &t("创建"), names);
        }
        Cmd::RenameWorkspace => {
            let info = STATE.with(|s| s.borrow().as_ref().and_then(|st| {
                st.active_ws_ref().map(|w| {
                    let others: Vec<String> = st.workspaces.iter().enumerate().filter(|(i, _)| Some(*i) != st.active_ws).map(|(_, w)| w.name.clone()).collect();
                    (w.name.clone(), others)
                })
            }));
            if let Some((cur, others)) = info {
                if unsafe { w32::IsWindowVisible(hwnd) } != 0 {
                    let _ = dialog::open(hwnd, 1, &t("重命名分组"), &t("修改当前分组的名称："), &cur, &t("保存"), others);
                }
            }
        }
        Cmd::DeleteWorkspace => {
            let info = STATE.with(|s| s.borrow().as_ref().and_then(|st| st.active_ws_ref().map(|w| (w.name.clone(), st.workspaces.len()))));
            if let Some((name, count)) = info {
                if count <= 1 {
                    with_state(|st| st.show_toast(&t("至少保留一个分组。"), false));
                    return;
                }
                let text = tf("确定删除分组“{0}”吗？\n\n只会删除这个分组及其软件列表，不会关闭或删除其中的软件。", &[name]);
                let r = dialog::message(
                    hwnd,
                    &t("删除分组"),
                    &text,
                    dialog::MsgKind::Question,
                    vec![
                        dialog::MsgButton { label: t("取消"), kind: BtnKind::Secondary, result: w32::IDCANCEL },
                        dialog::MsgButton { label: t("删除"), kind: BtnKind::Danger, result: w32::IDYES },
                    ],
                    1,
                    w32::IDCANCEL,
                );
                dialog::restore_focus(hwnd);
                if r == w32::IDYES {
                    with_state(|st| st.delete_active_workspace());
                }
            }
        }
        Cmd::OpenAll => {
            with_state(|st| {
                if st.busy {
                    return;
                }
                if st.items.is_empty() {
                    st.show_toast(&t("请先添加要控制的应用"), false);
                    return;
                }
                let items = st.items.clone();
                st.start_items(items, false);
            });
        }
        Cmd::CloseAll => {
            with_state(|st| {
                if st.busy {
                    return;
                }
                if st.items.is_empty() {
                    st.show_toast(&t("请先添加要控制的应用"), false);
                    return;
                }
                let items = st.items.clone();
                st.close_items(items, false, true);
            });
        }
        Cmd::ToggleWorkspaceMode(v) => {
            with_state(|st| st.toggle_workspace_mode(v));
        }
        Cmd::ToggleGameMode(v) => {
            with_state(|st| st.toggle_game_mode(v));
        }
        Cmd::SwitchWorkspace(i) => {
            with_state(|st| st.switch_workspace(i));
        }
        Cmd::Exit => {
            with_state(|st| st.exit_application());
        }
        Cmd::RestoreWindow => {
            with_state(|st| st.show_main_window());
        }
        Cmd::MaximizeToggle => {
            unsafe {
                if w32::IsZoomed(hwnd) != 0 {
                    w32::ShowWindow(hwnd, w32::SW_RESTORE);
                } else {
                    w32::ShowWindow(hwnd, 3 /* SW_MAXIMIZE */);
                }
            }
        }
        Cmd::Minimize => {
            unsafe {
                w32::ShowWindow(hwnd, w32::SW_SHOWMINIMIZED);
            }
        }
        Cmd::CloseWindow => {
            let (exiting, chosen, background) = STATE
                .with(|s| s.borrow().as_ref().map(|st| (st.exiting, st.settings.close_behavior_chosen, st.settings.background)).unwrap_or((true, true, false)));
            if exiting {
                return;
            }
            if !chosen {
                // 首次点击关闭按钮：询问是“最小化到托盘”还是“直接退出”，并把选择记住
                let body = t("要把“最小化到托盘”设为以后点击关闭按钮时的默认行为吗？\n\n选择“最小化到托盘”：窗口隐藏到右下角系统托盘，程序继续在后台运行\n选择“直接退出”：结束程序并退出\n\n之后可在“设置”中随时修改。");
                let title = t("关闭应用一键开关");
                let choice = dialog::message_before_destroy(
                    hwnd,
                    &title,
                    &body,
                    dialog::MsgKind::Question,
                    vec![
                        dialog::MsgButton { label: t("取消"), kind: BtnKind::Secondary, result: w32::IDCANCEL },
                        dialog::MsgButton { label: t("直接退出"), kind: BtnKind::Secondary, result: w32::IDNO },
                        dialog::MsgButton { label: t("最小化到托盘"), kind: BtnKind::Primary, result: w32::IDYES },
                    ],
                    2,
                    w32::IDCANCEL,
                    MainState::on_close_prompt_before_destroy,
                );
                if choice != w32::IDYES && choice != w32::IDNO {
                    // 取消关闭询问：主窗口继续停留，弹窗销毁后再恢复焦点
                    dialog::restore_focus(hwnd);
                }
                // 直接关闭询问框则取消本次关闭，不改变任何设置
            } else if background {
                with_state(|st| st.hide_to_tray());
            } else {
                with_state(|st| {
                    st.exiting = true;
                    crate::quit_flag::set();
                    st.exit_application();
                });
            }
        }
        Cmd::RestartForLanguage => {
            restart_for_language_change();
        }
    }
}

fn render(hwnd: HWND) {
    let cmds = STATE.with(|s| {
        let mut b = match s.try_borrow_mut() {
            Ok(b) => b,
            Err(_) => return Vec::new(),
        };
        match b.as_mut() {
            Some(st) => st.frame(),
            None => Vec::new(),
        }
    });
    for c in cmds {
        dispatch(hwnd, c);
    }
}

fn taskbar_created_message() -> u32 {
    static MSG_ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG_ID.get_or_init(|| {
        let name: Vec<u16> = "TaskbarCreated".encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { w32::RegisterWindowMessageW(windows::core::PCWSTR(name.as_ptr())) }
    })
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == taskbar_created_message() {
        with_state(|st| {
            if let Some(tray) = st.tray.as_mut() {
                tray.re_add();
            }
        });
        return LRESULT(0);
    }
    match msg {
        w32::WM_NCCALCSIZE => shell::nc_calc_size(hwnd, wp, lp),
        w32::WM_ENTERSIZEMOVE => {
            shell::start_modal_anim_pump(hwnd);
            LRESULT(0)
        }
        w32::WM_EXITSIZEMOVE => {
            shell::stop_modal_anim_pump(hwnd);
            LRESULT(0)
        }
        w32::WM_NCACTIVATE => LRESULT(1),
        w32::WM_GETMINMAXINFO => shell::min_max_info(hwnd, lp),
        w32::WM_NCHITTEST => {
            let (w, resizable) = STATE
                .with(|s| s.borrow().as_ref().map(|st| (st.ui.width, !st.dialog_open)))
                .unwrap_or((880.0, true));
            let excludes = shell::caption_excludes(w, resizable);
            if resizable {
                shell::hit_test(hwnd, lp, true, &excludes)
            } else {
                
                shell::hit_test(hwnd, lp, false, &excludes)
            }
        }
        w32::WM_ERASEBKGND => LRESULT(1),
        w32::WM_PAINT => {
            unsafe {
                let mut ps = std::mem::zeroed();
                w32::BeginPaint(hwnd, &mut ps);
                render(hwnd);
                w32::EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        w32::WM_SIZE => {
            shell::apply_rounded_corners(hwnd);
            let size_type = wp.0;
            if size_type == 1 {
                // 最小化后暂停心电图层动画，恢复显示时重新开始
                ECG_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            with_state(|st| {
                st.ui.on_resize();
                if size_type == 0 {
                    // SIZE_RESTORED：记录最近一次普通状态下的窗口大小
                    st.capture_window_size();
                }
                if size_type == 0 || size_type == 1 {
                    // 最小化/恢复时同步后台状态，按需启动或停止后台 3 小时更新检查
                    st.update_polling_state();
                }
                if st.ui.width > 0.0 {
                    shell::invalidate(st.hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_DPICHANGED => {
            let rc = lp.0 as *const RECT;
            if !rc.is_null() {
                unsafe {
                    let r = *rc;
                    w32::SetWindowPos(hwnd, HWND(std::ptr::null_mut()), r.left, r.top, r.right - r.left, r.bottom - r.top, w32::SWP_NOZORDER | w32::SWP_NOACTIVATE);
                }
            }
            with_state(|st| st.ui.on_resize());
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_SHOWWINDOW => {
            if wp.0 != 0 {
                with_state(|st| {
                    st.ui.gfx.recommit_composition();
                    st.ui.on_resize();
                    shell::invalidate(hwnd);
                });
            } else {
                // 隐藏到托盘后停止动画节拍，避免“心电图”状态线在后台继续驱动重绘
                ECG_ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
                STATE.with(|s| {
                    if let Ok(mut b) = s.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.anim_on = false;
                        }
                    }
                });
                shell::stop_anim_window(hwnd);
            }
            LRESULT(0)
        }
        w32::WM_DISPLAYCHANGE => {
            // 显示器分辨率或数量变化：把窗口拉回可见工作区并重新应用圆角
            shell::ensure_window_visible(hwnd);
            shell::apply_rounded_corners(hwnd);
            shell::invalidate(hwnd);
            LRESULT(0)
        }
        w32::WM_MOUSEMOVE => {
            with_state(|st| {
                if shell::mouse_move(hwnd, &mut st.ui, lp) {
                    shell::invalidate(hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_MOUSELEAVE => {
            with_state(|st| {
                st.ui.mouse_inside = false;
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_LBUTTONDOWN => {
            with_state(|st| {
                shell::mouse_down(&mut st.ui, lp);
                // 捕获鼠标：拖动列表/滚动条时即使滑出窗口外松开，也能收到 WM_LBUTTONUP
                unsafe {
                    if st.search_rect.contains(st.ui.mouse.0, st.ui.mouse.1) {
                        w32::SetFocus(st.search_edit);
                        w32::SendMessageW(st.search_edit, w32::EM_SETSEL, WPARAM(usize::MAX), LPARAM(-1));
                    } else if w32::GetFocus() == st.search_edit {
                        w32::SetFocus(hwnd);
                    }
                    w32::SetCapture(hwnd);
                }
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_LBUTTONUP => {
            with_state(|st| {
                shell::mouse_up(&mut st.ui, lp);
                unsafe {
                    w32::ReleaseCapture();
                }
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_CAPTURECHANGED => {
            with_state(|st| {
                if st.ui.lbutton_down {
                    st.ui.lbutton_down = false;
                    st.ui.press_target = None;
                    st.ui.release_pending = false;
                    shell::invalidate(hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_MOUSEWHEEL => {
            with_state(|st| {
                shell::mouse_wheel(hwnd, &mut st.ui, wp, lp);
                shell::invalidate(hwnd);
            });
            LRESULT(0)
        }
        w32::WM_TIMER => {
            let id = wp.0;
            if id == TIMER_STATUS {
                with_state(|st| {
                    if st.busy || st.refresh_inflight {
                        return;
                    }
                    st.request_refresh();
                });
            } else if id == TIMER_AUTO {
                with_state(|st| st.on_task_timer());
            } else if id == TIMER_BG_UPDATE {
                with_state(|st| st.trigger_background_update_check());
            } else if id == TIMER_TOAST {
                with_state(|st| {
                    unsafe {
                        w32::KillTimer(hwnd, TIMER_TOAST);
                    }
                    st.toast_timer_on = false;
                    let now = ui::now_ms();
                    let before: Vec<u64> = st.toasts.iter().map(|t| t.id).collect();
                    st.toasts.retain(|t| t.expires > now);
                    for id in before {
                        if !st.toasts.iter().any(|t| t.id == id) {
                            st.ui.forget_anim(ui::wid(&format!("toast_y_{}", id)));
                        }
                    }
                    if !st.toasts.is_empty() {
                        st.schedule_toast_timer();
                    }
                    shell::invalidate(hwnd);
                });
            } else if id == TIMER_TRIM {
                // 进入后台 4 秒后尝试回收一次内存；若开启“强力后台内存回收”，此后后台期间每 60 秒再回收一次
                unsafe {
                    w32::KillTimer(hwnd, TIMER_TRIM);
                }
                let (in_bg, idle, periodic) = with_state(|st| {
                    st.trim_timer_on = false;
                    let in_bg = !st.is_active_for_polling();
                    let idle = !(st.busy || st.game_automation);
                    (in_bg, idle, st.settings.trim_periodic)
                })
                .unwrap_or((false, false, false));
                if in_bg && idle {
                    core::trim_working_set();
                }
                if in_bg && periodic {
                    with_state(|st| {
                        if !st.trim_timer_on && !st.is_active_for_polling() && st.settings.trim_periodic {
                            unsafe {
                                w32::SetTimer(hwnd, TIMER_TRIM, 60000, None);
                            }
                            st.trim_timer_on = true;
                        }
                    });
                }
            } else if id == 9 {
                unsafe {
                    w32::KillTimer(hwnd, 9);
                }
                let do_restart = STATE.with(|s| s.borrow().as_ref().map(|st| st.restarting).unwrap_or(false));
                if do_restart && std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() != Some("1") {
                    restart_for_language_change();
                }
            } else if id == shell::TIMER_ANIM {
                shell::anim_invalidate(hwnd);
            }
            LRESULT(0)
        }
        w32::WM_APP_JOB_DONE => {
            let job = wp.0 as u32;
            with_state(|st| {
                match job {
                    JOB_REFRESH => st.on_refresh_done(),
                    JOB_START => st.on_start_done(),
                    JOB_CLOSE => st.on_close_done(),
                    JOB_GAME_CLOSE => st.on_game_close_done(),
                    JOB_GAME_OPEN => st.on_game_open_done(),
                    JOB_DAILY_UPDATE => st.on_daily_update_done(),
                    JOB_TASK_PROCS => st.on_task_scan_done(),
                    JOB_BG_UPDATE => st.on_bg_update_done(),
                    _ => {}
                }
                shell::invalidate(hwnd);
            });
            // 启动失败的模态对话框必须在释放 STATE 借用后弹出，避免消息循环重入导致借用冲突
            if let Some((title, body)) = with_state(|st| st.pending_error_dialog.take()).flatten() {
                dialog::message(
                    hwnd,
                    &title,
                    &body,
                    dialog::MsgKind::Error,
                    vec![dialog::MsgButton { label: t("知道了"), kind: BtnKind::Primary, result: w32::IDOK }],
                    0,
                    w32::IDOK,
                );
                dialog::restore_focus(hwnd);
            }
            // 每日自动检查发现新版本：在释放 STATE 借用后再打开更新窗口（窗口内部会读取设置）
            if let Some(info) = with_state(|st| st.pending_auto_update.take()).flatten() {
                if let Err(e) = crate::updatewin::open(hwnd, info) {
                    crate::diag::log(&format!("打开更新窗口失败：{}", e));
                }
            }
            LRESULT(0)
        }
        x if x == shell::WM_APP_SHOW_MAIN => {
            // 兼容旧消息：直接显示主窗口
            with_state(|st| st.show_main_window());
            LRESULT(0)
        }
        x if x == shell::WM_APP_COMMAND => {
            // 第二实例请求：可能带命令行操作（--open-all / --close-all / --group=...），无命令则显示主窗口
            let args = take_pending_command();
            if args.is_empty() {
                with_state(|st| st.show_main_window());
            } else {
                apply_cli_args(&args);
            }
            LRESULT(0)
        }
        w32::WM_HOTKEY => {
            let id = wp.0 as i32;
            match id {
                HOTKEY_OPEN_ALL => dispatch(hwnd, Cmd::OpenAll),
                HOTKEY_CLOSE_ALL => dispatch(hwnd, Cmd::CloseAll),
                _ => {}
            }
            LRESULT(0)
        }
        w32::WM_APP_TRAY => {
            let ev = (lp.0 as usize & 0xFFFF) as u32;
            if ev == w32::NIN_BALLOONUSERCLICK {
                // 点击“发现新版本”系统通知：打开更新窗口，失败则回退到浏览器发布页
                let pending = with_state(|st| st.pending_notify_update.take()).flatten();
                if let Some(info) = pending {
                    let url = info.url.clone();
                    if let Err(e) = crate::updatewin::open(hwnd, info) {
                        crate::diag::log(&format!("点击更新通知后打开更新窗口失败：{}", e));
                        let _ = crate::diag::open_with_default(&url);
                    }
                }
                return LRESULT(0);
            }
            if ev == w32::WM_LBUTTONUP || ev == w32::WM_LBUTTONDBLCLK || ev == w32::NIN_SELECT || ev == w32::NIN_KEYSELECT {
                with_state(|st| st.show_main_window());
            } else if ev == w32::WM_RBUTTONUP || ev == w32::WM_CONTEXTMENU {
                // 先取出托盘对象并释放 STATE 借用，否则 TrackPopupMenu 的模态循环里 WM_PAINT 无法重绘
                let tray = STATE.with(|s| s.borrow_mut().as_mut().and_then(|st| st.tray.take()));
                let cmd = tray.as_ref().map(|t| t.popup_menu()).unwrap_or(0);
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        st.tray = tray;
                    }
                });
                match cmd {
                    1 => {
                        with_state(|st| st.show_main_window());
                    }
                    2 => dispatch(hwnd, Cmd::OpenAll),
                    3 => dispatch(hwnd, Cmd::CloseAll),
                    5 => dispatch(hwnd, Cmd::ShowSettings),
                    6 => open_run_log(),
                    7 => {
                        let (path, preview) = make_diagnostics();
                        diag::log(&format!("已生成诊断报告：{}", path));
                        let body = tf("诊断报告已生成：{0}\n\n{1}", &[path, preview]);
                        with_state(|st| st.pending_error_dialog = Some((t("诊断报告"), body)));
                        // 主动触发一次消息循环，让待弹出的对话框立即显示（托盘后台时尤其重要）
                        unsafe {
                            w32::PostMessageW(hwnd, w32::WM_APP_JOB_DONE, WPARAM(0), LPARAM(0));
                        }
                    }
                    4 => dispatch(hwnd, Cmd::Exit),
                    _ => {}
                }
            }
            LRESULT(0)
        }
        w32::WM_DROPFILES => {
            let files = shell::drop_files(windows::Win32::UI::Shell::HDROP(wp.0 as *mut std::ffi::c_void));
            if !files.is_empty() {
                let busy = STATE.with(|s| s.borrow().as_ref().map(|st| st.busy).unwrap_or(false));
                if busy {
                    with_state(|st| st.show_toast(&t("正在处理中，请稍候"), false));
                } else {
                    with_state(|st| {
                        st.drop_flash_until = ui::now_ms() + 900;
                        st.add_files(files);
                    });
                }
            }
            LRESULT(0)
        }
        w32::WM_COMMAND => {
            let notif = ((wp.0 >> 16) & 0xFFFF) as u32;
            let id = wp.0 & 0xFFFF;
            if notif == 0x0300 && id == EDIT_SEARCH_ID as usize {
                with_state(|st| {
                    let live = ui::get_edit_text(st.search_edit);
                    if live != st.search_query {
                        st.search_query = live;
                        st.drag_item = None;
                        st.drag_active = false;
                        st.ui.scroll_to_top(ui::wid("list_scroll"));
                        shell::invalidate(hwnd);
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_CTLCOLOREDIT => LRESULT(ui::handle_ctlcolor(wp, lp, (248, 250, 252), (15, 23, 42))),
        x if x == ui::WM_APP_EDIT_KEY => {
            let vk = wp.0 as u32;
            with_state(|st| {
                if vk == w32::VK_ESCAPE {
                    st.search_query.clear();
                    ui::set_edit_text(st.search_edit, "");
                    st.run_filter = RunFilter::All;
                    st.ui.scroll_to_top(ui::wid("list_scroll"));
                    unsafe {
                        w32::SetFocus(hwnd);
                    }
                    shell::invalidate(hwnd);
                } else if vk == w32::VK_RETURN {
                    unsafe {
                        w32::SetFocus(hwnd);
                    }
                    shell::invalidate(hwnd);
                }
            });
            LRESULT(0)
        }
        w32::WM_CTLCOLORSTATIC => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
        w32::WM_KEYDOWN => {
            let vk = wp.0 as u32;
            let ctrl = unsafe { (w32::GetKeyState(w32::VK_CONTROL) as u16 & 0x8000) != 0 };
            if ctrl && vk == 'O' as u32 {
                dispatch(hwnd, Cmd::AddApps);
            } else if ctrl && vk == 'F' as u32 {
                with_state(|st| {
                    ui::focus_edit(st.search_edit);
                    unsafe {
                        w32::SendMessageW(st.search_edit, w32::EM_SETSEL, WPARAM(0), LPARAM(-1));
                    }
                });
            }
            LRESULT(0)
        }
        w32::WM_QUERYENDSESSION => {
            with_state(|st| {
                // 关机 / 注销前先保存窗口尺寸和设置，避免这次调整丢失
                st.capture_window_size();
                st.save_settings();
                st.exiting = true;
                crate::quit_flag::set();
                st.stop_status_timer();
                st.dispose_tray();
            });
            LRESULT(1)
        }
        w32::WM_CLOSE => {
            let exiting = STATE.with(|s| s.borrow().as_ref().map(|st| st.exiting).unwrap_or(true));
            if exiting {
                // 退出流程自己投递的 WM_CLOSE：交回默认处理真正销毁窗口
                unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) }
            } else {
                // Alt+F4、任务栏关闭等系统关闭路径也走统一的关闭行为（首次询问/托盘/退出）
                dispatch(hwnd, Cmd::CloseWindow);
                LRESULT(0)
            }
        }
        x if x == dialog::WM_APP_ASK_FORCE => unsafe { dialog::handle_force_ask_message(hwnd, lp) },
        w32::WM_DESTROY => {
            dialog::unregister_owner_window();
            shell::drop_jobs_for_window(hwnd);
            with_state(|st| {
                st.stop_status_timer();
                st.unregister_hotkeys();
                st.dispose_tray();
            });
            STATE.with(|s| {
                *s.borrow_mut() = None;
            });
            unsafe {
                w32::PostQuitMessage(0);
            }
            LRESULT(0)
        }
        _ => unsafe { w32::DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

// ================= 主消息循环辅助 =================

pub fn handle_edit_key(msg: &MSG) -> bool {
    ui::intercept_edit_key(msg)
}

pub fn handle_tick() {
    let mut go = false;
    with_state(|st| {
        if st.restarting && std::env::var("ONECLICKAPPS_NO_RESTART").ok().as_deref() != Some("1") {
            st.restarting = false;
            go = true;
        }
    });
    if go {
        restart_for_language_change();
    }
}

#[allow(dead_code)]
fn _unused(_: RECT) {}
