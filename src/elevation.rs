// 管理员工作进程：管理员身份启动时，界面仍以普通权限运行（保证拖放可用），
// 当前进程退化为隐藏的管理员工作进程，通过命名管道替界面执行启动/关闭。
use crate::config::AppEntry;
use crate::core::{self, CloseResult, LaunchResult};
use crate::l10n::t;
use crate::util::to_wide;
use crate::w32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, HANDLE};
use windows::Win32::UI::Shell::SHELLEXECUTEINFOW;

const CMD_LAUNCH: u8 = 1;
const CMD_CLOSE: u8 = 2;
const CMD_SHUTDOWN: u8 = 3;
const CMD_CLOSE_INTERACTIVE: u8 = 4;
const CMD_CLOSE_INTERACTIVE_NO_CONFIRM: u8 = 5;
const SHOW_EVENT_NAME: &str = "OneClickApps_ShowWindow_Event";

fn session_id() -> u32 {
    let mut sid = 0u32;
    unsafe {
        w32::ProcessIdToSessionId(std::process::id(), &mut sid);
    }
    sid
}

fn user_name() -> String {
    std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string())
}

pub fn pipe_name() -> String {
    let u = user_name();
    let safe: String = u.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    let safe = if safe.is_empty() { "user".to_string() } else { safe };
    format!("OneClickApps_Worker_v2_{}_{}", session_id(), safe)
}

pub fn full_pipe_path() -> String {
    format!("\\\\.\\pipe\\{}", pipe_name())
}

fn worker_mutex_name() -> String {
    let safe: String = user_name().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    format!("OneClickApps_Worker_Mutex_v2_{}_{}", session_id(), safe)
}

fn worker_disabled() -> bool {
    std::env::var("ONECLICKAPPS_NO_WORKER").map(|v| v == "1").unwrap_or(false)
}

// ---------------- 管道读写辅助 ----------------

fn write_all(h: HANDLE, data: &[u8]) -> bool {
    let mut off = 0usize;
    while off < data.len() {
        let mut written: u32 = 0;
        let ok = unsafe { w32::WriteFile(h, data[off..].as_ptr() as *const std::ffi::c_void, (data.len() - off) as u32, &mut written, std::ptr::null_mut()) };
        if ok == 0 || written == 0 {
            return false;
        }
        off += written as usize;
    }
    true
}

fn read_exact(h: HANDLE, buf: &mut [u8]) -> bool {
    let mut off = 0usize;
    while off < buf.len() {
        let mut got: u32 = 0;
        let ok = unsafe { w32::ReadFile(h, buf[off..].as_mut_ptr() as *mut std::ffi::c_void, (buf.len() - off) as u32, &mut got, std::ptr::null_mut()) };
        if ok == 0 || got == 0 {
            return false;
        }
        off += got as usize;
    }
    true
}

fn write_string(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let mut len = bytes.len();
    loop {
        let mut b = (len & 0x7F) as u8;
        len >>= 7;
        if len != 0 {
            b |= 0x80;
        }
        out.push(b);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(bytes);
}

fn write_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn write_entry(out: &mut Vec<u8>, e: &AppEntry) {
    write_string(out, &e.id);
    write_string(out, &e.name);
    write_string(out, &e.executable_path);
    write_string(out, &e.arguments);
    write_string(out, &e.working_directory);
    write_string(out, &e.shortcut_path);
    out.push(if e.silent_launch { 1 } else { 0 });
    out.push(if e.tray_on_silent { 1 } else { 0 });
}

// ---------------- 客户端（界面进程用） ----------------

fn wait_pipe(timeout_ms: u32) -> bool {
    let w = to_wide(&full_pipe_path());
    unsafe { w32::WaitNamedPipeW(PCWSTR(w.as_ptr()), timeout_ms) != 0 }
}

/// 是否曾经成功连上过管理员工作进程（对应原版 C# 的 _workerSeen）
static WORKER_SEEN: AtomicBool = AtomicBool::new(false);

fn open_pipe(access: u32, connect_timeout_ms: u32) -> Option<HANDLE> {
    let w = to_wide(&full_pipe_path());
    let start = Instant::now();
    loop {
        let h = unsafe {
            w32::CreateFileW(
                PCWSTR(w.as_ptr()),
                access,
                w32::FILE_SHARE_READ | w32::FILE_SHARE_WRITE,
                std::ptr::null(),
                w32::OPEN_EXISTING,
                0,
                w32::INVALID_HANDLE_VALUE,
            )
        };
        if !h.is_invalid() && h != w32::INVALID_HANDLE_VALUE {
            return Some(h);
        }
        let err = unsafe { w32::GetLastError() };
        if err != w32::ERROR_PIPE_BUSY {
            if start.elapsed().as_millis() as u32 >= connect_timeout_ms {
                return None;
            }
            thread::sleep(Duration::from_millis(25));
            continue;
        }
        let remain = connect_timeout_ms.saturating_sub(start.elapsed().as_millis() as u32);
        if remain == 0 || !wait_pipe(remain.min(500)) {
            if start.elapsed().as_millis() as u32 >= connect_timeout_ms {
                return None;
            }
            continue;
        }
    }
}

pub fn notify_shutdown() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if worker_disabled() {
        return;
    }
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    // 与原版 ElevationWorker.NotifyShutdown 一致：从未见过工作进程且管道不存在时直接返回，不白白等待
    let seen = WORKER_SEEN.load(Ordering::SeqCst);
    if !seen && !wait_pipe(0) {
        return;
    }
    for _ in 0..24 {
        if wait_pipe(0) {
            if let Some(h) = open_pipe(w32::GENERIC_WRITE, 300) {
                write_all(h, &[CMD_SHUTDOWN]);
                unsafe {
                    w32::CloseHandle(h);
                }
                return;
            }
        } else if seen {
            // 之前见过工作进程但管道已消失：说明它已退出，无需再等
            return;
        }
        thread::sleep(Duration::from_millis(150));
    }
}

const MAX_PIPE_ENTRIES: usize = 512;
const MAX_PIPE_FIELD: usize = 64 * 1024;
const MAX_PIPE_TOTAL: usize = 2 * 1024 * 1024;
const MAX_PIPE_ERRORS: usize = 512;

/// 读取无符号 LEB128 变长整数，带严格上限和防溢出校验。
fn read_varint(h: HANDLE, limit: usize) -> Option<usize> {
    let mut val: usize = 0;
    let mut shift: u32 = 0;
    loop {
        let mut b = [0u8; 1];
        if !read_exact(h, &mut b) {
            return None;
        }
        let part = (b[0] & 0x7F) as usize;
        if shift >= usize::BITS || part > (usize::MAX >> shift) {
            return None;
        }
        val |= part << shift;
        if val > limit {
            return None;
        }
        if b[0] & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
        if shift > 35 {
            return None;
        }
    }
}

fn wait_pipe_ready(timeout_ms: u32) -> bool {
    let start = Instant::now();
    loop {
        if wait_pipe(0) {
            return true;
        }
        if start.elapsed().as_millis() as u32 >= timeout_ms {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn try_send(command: u8, entries: &[AppEntry]) -> Option<(i32, i32, i32, i32, Vec<String>)> {
    try_send_wait(command, entries, 600)
}

fn try_send_wait(command: u8, entries: &[AppEntry], timeout: u32) -> Option<(i32, i32, i32, i32, Vec<String>)> {
    if !wait_pipe_ready(timeout) {
        return None;
    }
    let h = open_pipe(w32::GENERIC_READ | w32::GENERIC_WRITE, 1500)?;
    WORKER_SEEN.store(true, Ordering::SeqCst);
    let mut req: Vec<u8> = Vec::new();
    req.push(command);
    write_i32(&mut req, entries.len() as i32);
    for e in entries {
        write_entry(&mut req, e);
    }
    if !write_all(h, &req) {
        unsafe {
            w32::CloseHandle(h);
        }
        return None;
    }
    // 读取响应：byte ok (+ 失败时的错误字符串)
    let mut okb = [0u8; 1];
    if !read_exact(h, &mut okb) {
        unsafe {
            w32::CloseHandle(h);
        }
        return None;
    }
    if okb[0] != 1 {
        let _ = read_exact(h, &mut [0u8; 1]);
        unsafe {
            w32::CloseHandle(h);
        }
        return None;
    }
    // 启动与关闭响应格式一致：5 个 i32（关闭/启动计数、已跳过/未运行、失败、已取消/已置前、错误条数）+ 错误字符串
    let mut nums = [0u8; 20];
    if !read_exact(h, &mut nums) {
        unsafe {
            w32::CloseHandle(h);
        }
        return None;
    }
    let a = i32::from_le_bytes([nums[0], nums[1], nums[2], nums[3]]);
    let b = i32::from_le_bytes([nums[4], nums[5], nums[6], nums[7]]);
    let c = i32::from_le_bytes([nums[8], nums[9], nums[10], nums[11]]);
    let d = i32::from_le_bytes([nums[12], nums[13], nums[14], nums[15]]);
    let count = i32::from_le_bytes([nums[16], nums[17], nums[18], nums[19]]).max(0) as usize;
    if count > MAX_PIPE_ERRORS {
        unsafe {
            w32::CloseHandle(h);
        }
        return None;
    }
    let mut errors = Vec::new();
    for _ in 0..count {
        let Some(len) = read_varint(h, MAX_PIPE_FIELD) else {
            unsafe {
                w32::CloseHandle(h);
            }
            return None;
        };
        let mut data = vec![0u8; len];
        if len > 0 && !read_exact(h, &mut data) {
            unsafe {
                w32::CloseHandle(h);
            }
            return None;
        }
        errors.push(String::from_utf8_lossy(&data).to_string());
    }
    unsafe {
        w32::CloseHandle(h);
    }
    Some((a, b, c, d, errors))
}

fn merge_result(dst: &mut LaunchResult, src: LaunchResult) {
    dst.started += src.started;
    dst.skipped += src.skipped;
    dst.failed += src.failed;
    dst.focused += src.focused;
    dst.errors.extend(src.errors);
}

fn launch_elevated_pending(pending: &[AppEntry], result: &mut LaunchResult) {
    if pending.is_empty() {
        return;
    }
    if !worker_disabled() {
        if let Some((started, skipped, failed, focused, errors)) = try_send(CMD_LAUNCH, pending) {
            result.started += started;
            result.skipped += skipped;
            result.failed += failed;
            result.focused += focused;
            result.errors.extend(errors);
            return;
        }
    }
    // 没有管理员工作进程：按桌面双击方式走 ShellExecuteEx("open")，由 Windows 决定是否弹 UAC
    merge_result(result, core::launch_entries_shell(pending));
}

pub fn launch_entries_smart(entries: &[AppEntry], focus_running: bool) -> LaunchResult {
    // 普通应用一律由当前普通权限界面进程直接启动（与桌面双击同一会话/桌面），
    // 避免被管理员工作进程或 explorer 转发带到后台不可见状态；只有需要提权的应用才交给工作进程。
    let split = core::launch_entries_ui_split(entries, false, focus_running);
    let mut result = split.result;
    launch_elevated_pending(&split.elevated_pending, &mut result);
    result
}

/// 游戏模式退出后的恢复：同样先由界面直接拉起普通应用，残留无窗口进程也会重新拉起一次
pub fn launch_entries_for_restore_smart(entries: &[AppEntry]) -> LaunchResult {
    let split = core::launch_entries_ui_split(entries, true, false);
    let mut result = split.result;
    launch_elevated_pending(&split.elevated_pending, &mut result);
    result
}

/// 通过 UAC 按需启动一个隐藏的管理员工作进程（只运行命名管道服务，不再打开第二个界面）。
fn spawn_elevated_worker() -> Result<(), u32> {
    let exe = core::current_exe_path();
    if exe.is_empty() {
        return Err(87);
    }
    let w_file = to_wide(&exe);
    let w_params = to_wide("--elevated-worker");
    let w_dir = to_wide(&crate::util::parent_dir(&exe));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: windows::Win32::UI::Shell::SEE_MASK_NOCLOSEPROCESS,
        hwnd: HWND(std::ptr::null_mut()),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(w_file.as_ptr()),
        lpParameters: PCWSTR(w_params.as_ptr()),
        lpDirectory: PCWSTR(w_dir.as_ptr()),
        nShow: w32::SW_HIDE,
        ..Default::default()
    };
    let ok = unsafe { w32::ShellExecuteExW(&mut info) };
    if ok == 0 {
        return Err(unsafe { w32::GetLastError() });
    }
    if !info.hProcess.is_invalid() {
        unsafe {
            w32::CloseHandle(info.hProcess);
        }
    }
    Ok(())
}

/// 管理员工作进程专用入口：仅运行后台管道服务。
pub fn run_worker_only() {
    run_worker_server();
}

pub fn close_entries_smart(entries: &[AppEntry], interactive: bool, confirm_force_close: bool) -> CloseResult {
    if !worker_disabled() {
        let cmd = if !interactive {
            CMD_CLOSE
        } else if confirm_force_close {
            CMD_CLOSE_INTERACTIVE
        } else {
            CMD_CLOSE_INTERACTIVE_NO_CONFIRM
        };
        if let Some((closed, not_running, failed, cancelled, errors)) = try_send(cmd, entries) {
            return CloseResult { closed, not_running, failed, cancelled, errors };
        }
        // 有高权限进程（当前权限打不开/结束不了）且没有现成的管理员工作进程：按需走 UAC 启动一次，
        // 用户允许后由管理员工作进程结束目标；用户取消 UAC 则回退并如实提示“需要管理员权限”。
        if core::entries_need_elevation(entries) {
            let retry = if wait_pipe(0) {
                try_send_wait(cmd, entries, 2000)
            } else if spawn_elevated_worker().is_ok() {
                try_send_wait(cmd, entries, 8000)
            } else {
                None
            };
            if let Some((closed, not_running, failed, cancelled, errors)) = retry {
                return CloseResult { closed, not_running, failed, cancelled, errors };
            }
        }
    }
    core::close_entries(entries, interactive, confirm_force_close)
}

// ---------------- 服务端（管理员工作进程） ----------------

fn create_pipe_instance() -> Option<HANDLE> {
    let w = to_wide(&full_pipe_path());
    let h = unsafe {
        w32::CreateNamedPipeW(
            PCWSTR(w.as_ptr()),
            w32::PIPE_ACCESS_DUPLEX,
            // PIPE_REJECT_REMOTE_CLIENTS（0x8）：只允许本机进程连接命名管道
            w32::PIPE_TYPE_BYTE | w32::PIPE_READMODE_BYTE | w32::PIPE_WAIT | 0x0000_0008,
            4,
            4096,
            4096,
            0,
            std::ptr::null(),
        )
    };
    if h.is_invalid() || h == w32::INVALID_HANDLE_VALUE {
        None
    } else {
        Some(h)
    }
}

fn send_error(h: HANDLE, msg: &str) {
    let mut out = Vec::new();
    out.push(0u8);
    write_string(&mut out, msg);
    write_all(h, &out);
}

/// 只信任当前软件自身的可执行文件连入管理管道：防止本机其它程序伪造提权指令。
fn client_is_self(h: HANDLE) -> bool {
    let mut pid: u32 = 0;
    if unsafe { w32::GetNamedPipeClientProcessId(h, &mut pid) } == 0 || pid == 0 {
        return false;
    }
    let self_exe = core::current_exe_path();
    if self_exe.is_empty() {
        return false;
    }
    match core::process_image_path(pid) {
        core::ImagePath::Path(path) => path.eq_ignore_ascii_case(&self_exe),
        _ => false,
    }
}

fn handle_client(h: HANDLE, shutdown: &AtomicBool) {
    if !client_is_self(h) {
        return;
    }
    let mut cmd = [0u8; 1];
    if !read_exact(h, &mut cmd) {
        return;
    }
    let command = cmd[0];
    if command == CMD_SHUTDOWN {
        shutdown.store(true, Ordering::SeqCst);
        return;
    }
    if command != CMD_LAUNCH && command != CMD_CLOSE && command != CMD_CLOSE_INTERACTIVE && command != CMD_CLOSE_INTERACTIVE_NO_CONFIRM {
        send_error(h, &t("未知命令"));
        return;
    }
    let mut count_buf = [0u8; 4];
    if !read_exact(h, &mut count_buf) {
        return;
    }
    let count_raw = i32::from_le_bytes(count_buf);
    if count_raw < 0 || count_raw as usize > MAX_PIPE_ENTRIES {
        send_error(h, &t("请求数据无效"));
        return;
    }
    let count = count_raw as usize;
    let mut total: usize = 0;
    let mut entries = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let mut fields: [String; 6] = Default::default();
        let mut bad = false;
        for f in fields.iter_mut() {
            let remaining = MAX_PIPE_TOTAL.saturating_sub(total).min(MAX_PIPE_FIELD);
            let Some(len) = read_varint(h, remaining) else {
                bad = true;
                break;
            };
            total += len;
            let mut data = vec![0u8; len];
            if len > 0 && !read_exact(h, &mut data) {
                bad = true;
                break;
            }
            *f = String::from_utf8_lossy(&data).to_string();
        }
        let mut flags = [0u8; 2];
        if bad || !read_exact(h, &mut flags) {
            send_error(h, &t("请求数据无效"));
            return;
        }
        entries.push(AppEntry {
            id: std::mem::take(&mut fields[0]),
            name: std::mem::take(&mut fields[1]),
            executable_path: std::mem::take(&mut fields[2]),
            arguments: std::mem::take(&mut fields[3]),
            working_directory: std::mem::take(&mut fields[4]),
            shortcut_path: std::mem::take(&mut fields[5]),
            silent_launch: flags[0] != 0,
            tray_on_silent: flags[1] != 0,
            is_game: false,
            auto_restart: false,
        });
    }

    let mut out: Vec<u8> = Vec::new();
    if command == CMD_LAUNCH {
        let r = core::launch_entries_elevated_direct(&entries);
        out.push(1);
        write_i32(&mut out, r.started);
        write_i32(&mut out, r.skipped);
        write_i32(&mut out, r.failed);
        write_i32(&mut out, r.focused);
        write_i32(&mut out, r.errors.len() as i32);
        for e in &r.errors {
            write_string(&mut out, e);
        }
    } else {
        let interactive = command == CMD_CLOSE_INTERACTIVE || command == CMD_CLOSE_INTERACTIVE_NO_CONFIRM;
        let confirm_force_close = command == CMD_CLOSE_INTERACTIVE;
        let r = core::close_entries(&entries, interactive, confirm_force_close);
        out.push(1);
        write_i32(&mut out, r.closed);
        write_i32(&mut out, r.not_running);
        write_i32(&mut out, r.failed);
        write_i32(&mut out, r.cancelled);
        write_i32(&mut out, r.errors.len() as i32);
        for e in &r.errors {
            write_string(&mut out, e);
        }
    }
    write_all(h, &out);
}

fn has_other_same_exe_process() -> bool {
    let self_exe = core::current_exe_path();
    let self_name = crate::util::file_name(&self_exe).to_lowercase();
    let me = std::process::id();
    let snap = core::process_snapshot();
    if snap.is_empty() {
        return true;
    }
    for p in snap {
        if p.pid == me {
            continue;
        }
        if p.exe.to_lowercase() != self_name {
            continue;
        }
        match core::process_image_path(p.pid) {
            core::ImagePath::Path(path) => {
                if path.to_lowercase() == self_exe.to_lowercase() {
                    return true;
                }
            }
            core::ImagePath::NoAccess => return true,
            core::ImagePath::Gone => {}
        }
    }
    false
}

pub fn run_worker_server() {
    let shutdown = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let mut last_activity = Instant::now();
    let (tx, rx) = mpsc::channel::<bool>();

    while !shutdown.load(Ordering::SeqCst) {
        let Some(pipe) = create_pipe_instance() else {
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        let tx2 = tx.clone();
        let pipe_addr = pipe.0 as usize;
        let acceptor = thread::spawn(move || {
            let h = HANDLE(pipe_addr as *mut std::ffi::c_void);
            let ok = unsafe { w32::ConnectNamedPipe(h, std::ptr::null_mut()) };
            let connected = if ok != 0 {
                true
            } else {
                let err = unsafe { w32::GetLastError() };
                err == w32::ERROR_PIPE_CONNECTED || err == w32::ERROR_IO_PENDING
            };
            let _ = tx2.send(connected);
        });

        // 等待连接（带超时，以便检查退出条件）
        let mut connected = false;
        loop {
            match rx.recv_timeout(Duration::from_millis(300)) {
                Ok(ok) => {
                    connected = ok;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if shutdown.load(Ordering::SeqCst) || crate::quit_flag::is_set() {
                        shutdown.store(true, Ordering::SeqCst);
                        poke_pipe();
                        break;
                    }
                    if started.elapsed().as_secs() > 8 && last_activity.elapsed().as_secs() > 10 && !has_other_same_exe_process() {
                        shutdown.store(true, Ordering::SeqCst);
                        poke_pipe();
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = acceptor.join();
        if shutdown.load(Ordering::SeqCst) {
            unsafe {
                w32::DisconnectNamedPipe(pipe);
                w32::CloseHandle(pipe);
            }
            break;
        }
        if connected {
            handle_client(pipe, &shutdown);
            last_activity = Instant::now();
        }
        unsafe {
            w32::DisconnectNamedPipe(pipe);
            w32::CloseHandle(pipe);
        }
    }
}

fn poke_pipe() {
    let w = to_wide(&full_pipe_path());
    unsafe {
        let h = w32::CreateFileW(
            PCWSTR(w.as_ptr()),
            w32::GENERIC_WRITE,
            w32::FILE_SHARE_READ | w32::FILE_SHARE_WRITE,
            std::ptr::null(),
            w32::OPEN_EXISTING,
            0,
            w32::INVALID_HANDLE_VALUE,
        );
        if !h.is_invalid() && h != w32::INVALID_HANDLE_VALUE {
            w32::CloseHandle(h);
        }
    }
}

fn signal_ui_show() {
    let w = to_wide(SHOW_EVENT_NAME);
    unsafe {
        let h = w32::OpenEventW(w32::EVENT_MODIFY_STATE, 0, PCWSTR(w.as_ptr()));
        if !h.is_invalid() && h != w32::INVALID_HANDLE_VALUE {
            w32::SetEvent(h);
            w32::CloseHandle(h);
        }
    }
}

fn launch_medium_ui(auto_start: bool) -> Result<(), String> {
    let exe_path = core::current_exe_path();
    if exe_path.is_empty() {
        return Err(t("找不到程序自身路径"));
    }
    let workdir = crate::util::parent_dir(&exe_path);
    let w_exe = to_wide(&exe_path);
    let w_dir = to_wide(&workdir);
    let cmdline = if auto_start {
        format!("\"{}\" --ui --autostart", exe_path)
    } else {
        format!("\"{}\" --ui", exe_path)
    };
    let mut cmd_w = to_wide(&cmdline);

    unsafe {
        // 用桌面外壳 explorer.exe 的普通权限令牌启动界面，得到与桌面双击一致的普通权限进程；
        // 不能再通过 explorer.exe 打开临时快捷方式转发（从管理员进程调用只会弹出文件资源管理器窗口，界面起不来）。
        let shell = w32::GetShellWindow();
        if shell.0.is_null() {
            return Err(t("无法获取桌面外壳窗口"));
        }
        let mut explorer_pid: u32 = 0;
        w32::GetWindowThreadProcessId(shell, &mut explorer_pid);
        if explorer_pid == 0 {
            return Err(t("无法获取桌面外壳进程"));
        }
        let hp = w32::OpenProcess(w32::PROCESS_QUERY_LIMITED_INFORMATION, 0, explorer_pid);
        if hp.0.is_null() {
            return Err(t("无法打开桌面外壳进程"));
        }
        let mut token = HANDLE::default();
        // TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY
        let ok_tok = w32::OpenProcessToken(hp, 0x0002 | 0x0008 | 0x0001, &mut token) != 0;
        w32::CloseHandle(hp);
        if !ok_tok {
            return Err(t("无法读取桌面外壳令牌"));
        }
        let mut dup = HANDLE::default();
        // MAXIMUM_ALLOWED, SecurityImpersonation(2), TokenPrimary(1)
        let ok_dup = w32::DuplicateTokenEx(token, 0x0200_0000, std::ptr::null(), 2, 1, &mut dup) != 0;
        w32::CloseHandle(token);
        if !ok_dup {
            return Err(t("无法创建普通权限令牌"));
        }

        let mut si: windows::Win32::System::Threading::STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<windows::Win32::System::Threading::STARTUPINFOW>() as u32;
        si.dwFlags = windows::Win32::System::Threading::STARTUPINFOW_FLAGS(w32::STARTF_USESHOWWINDOW);
        si.wShowWindow = w32::SW_SHOWNORMAL as u16;
        let mut pi: windows::Win32::System::Threading::PROCESS_INFORMATION = std::mem::zeroed();
        let ok = w32::CreateProcessWithTokenW(
            dup,
            0x0000_0001, // LOGON_WITH_PROFILE
            PCWSTR(w_exe.as_ptr()),
            windows::core::PWSTR(cmd_w.as_mut_ptr()),
            0,
            std::ptr::null(),
            PCWSTR(w_dir.as_ptr()),
            &si,
            &mut pi,
        ) != 0;
        let err = w32::GetLastError();
        w32::CloseHandle(dup);
        if !ok {
            return Err(format!("{}（错误码 {}）", t("无法启动普通权限界面"), err));
        }
        w32::WaitForSingleObject(pi.hProcess, 1500);
        w32::CloseHandle(pi.hProcess);
        w32::CloseHandle(pi.hThread);
    }
    Ok(())
}

/// 管理员进程入口：尝试作为隐藏工作进程运行；返回 false 表示应退回直接显示界面。
pub fn try_run_elevated_host(args: &[String]) -> bool {
    let auto_start = args.iter().any(|a| a.eq_ignore_ascii_case("--autostart"));
    let mname = to_wide(&worker_mutex_name());
    unsafe {
        let mutex = w32::CreateMutexW(std::ptr::null(), 1, PCWSTR(mname.as_ptr()));
        if mutex.is_invalid() || mutex == w32::INVALID_HANDLE_VALUE {
            return false;
        }
        let already = w32::GetLastError() == w32::ERROR_ALREADY_EXISTS;
        if already {
            signal_ui_show();
            w32::CloseHandle(mutex);
            return true;
        }
        // 首次创建：自己持有互斥体，结束时关闭句柄即可释放
        if launch_medium_ui(auto_start).is_err() {
            w32::CloseHandle(mutex);
            return false;
        }
        run_worker_server();
        w32::CloseHandle(mutex);
        true
    }
}