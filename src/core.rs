// 核心系统逻辑：进程枚举/启动/关闭、静默启动监听、快捷方式、游戏扫描、开机自启、图标提取
use crate::config::AppEntry;
use crate::l10n::{t, tf};
use crate::tracker;
use crate::util::*;
use crate::w32::{self, HKEY};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::core::{w, Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W;
use windows::Win32::System::Threading::{PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::UI::Shell::{IShellLinkW, SHELLEXECUTEINFOW, SHFILEINFOW};
use windows::Win32::UI::WindowsAndMessaging::HICON;

pub const CREATE_NO_WINDOW: u32 = 0x08000000;
pub const DETACHED_PROCESS: u32 = 0x00000008;

// ---------------- 宽字符小工具 ----------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn null_hwnd() -> HWND {
    HWND(std::ptr::null_mut())
}

pub fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let src = wide(s);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { w32::ExpandEnvironmentStringsW(PCWSTR(src.as_ptr()), PWSTR(buf.as_mut_ptr()), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        return s.to_string();
    }
    from_wide(&buf[..n as usize])
}

// ---------------- 进程句柄 ----------------

pub struct ProcHandle {
    pub handle: HANDLE,
    pub pid: u32,
    pub can_kill: bool,
}

impl ProcHandle {
    pub fn open(pid: u32) -> Option<ProcHandle> {
        unsafe {
            let h = w32::OpenProcess(w32::PROCESS_QUERY_LIMITED_INFORMATION | w32::SYNCHRONIZE | w32::PROCESS_TERMINATE, 0, pid);
            if !h.is_invalid() {
                return Some(ProcHandle { handle: h, pid, can_kill: true });
            }
            let h = w32::OpenProcess(w32::PROCESS_QUERY_LIMITED_INFORMATION | w32::SYNCHRONIZE, 0, pid);
            if !h.is_invalid() {
                return Some(ProcHandle { handle: h, pid, can_kill: false });
            }
            None
        }
    }

    pub fn alive(&self) -> bool {
        unsafe { w32::WaitForSingleObject(self.handle, 0) == w32::WAIT_TIMEOUT }
    }

    pub fn wait(&self, ms: u32) {
        unsafe {
            w32::WaitForSingleObject(self.handle, ms);
        }
    }

    /// 返回 Err(win32 错误码) 表示失败
    pub fn kill(&self) -> Result<(), u32> {
        unsafe {
            if w32::TerminateProcess(self.handle, 1) != 0 {
                Ok(())
            } else {
                Err(w32::GetLastError())
            }
        }
    }
}

impl Drop for ProcHandle {
    fn drop(&mut self) {
        unsafe {
            w32::CloseHandle(self.handle);
        }
    }
}

pub fn tick_ms() -> u64 {
    unsafe { w32::GetTickCount64() }
}

pub fn sleep_ms(ms: u64) {
    unsafe { w32::Sleep(ms as u32) }
}

// ---------------- 进程枚举 ----------------

pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    pub exe: String,
}

pub fn process_snapshot() -> Vec<ProcInfo> {
    let mut out = Vec::new();
    unsafe {
        let snap = w32::CreateToolhelp32Snapshot(0x2 /* TH32CS_SNAPPROCESS */, 0);
        if snap.is_invalid() {
            return out;
        }
        let mut pe = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if w32::Process32FirstW(snap, &mut pe) != 0 {
            loop {
                out.push(ProcInfo {
                    pid: pe.th32ProcessID,
                    ppid: pe.th32ParentProcessID,
                    exe: from_wide(&pe.szExeFile),
                });
                pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if w32::Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        w32::CloseHandle(snap);
    }
    out
}

pub enum ImagePath {
    Path(String),
    NoAccess,
    Gone,
}

/// 判断一个仍在进程快照中的 PID 是否其实已经退出（只差还有句柄没关闭的僵尸进程对象）。
/// 普通权限打不开的高权限进程无法据此判断，按“仍在运行”保守处理。
pub fn pid_exited(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    unsafe {
        let h = w32::OpenProcess(w32::PROCESS_SYNCHRONIZE | w32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_invalid() || h == w32::INVALID_HANDLE_VALUE {
            return w32::GetLastError() == 87; // ERROR_INVALID_PARAMETER：进程对象已不存在
        }
        let r = w32::WaitForSingleObject(h, 0);
        w32::CloseHandle(h);
        r == w32::WAIT_OBJECT_0
    }
}

pub fn process_image_path(pid: u32) -> ImagePath {
    unsafe {
        let h = w32::OpenProcess(w32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_invalid() {
            let err = w32::GetLastError();
            // 87 = ERROR_INVALID_PARAMETER：进程已经退出
            if err == 87 || err == 1168 {
                return ImagePath::Gone;
            }
            return ImagePath::NoAccess;
        }
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = w32::QueryFullProcessImageNameW(h, 0, PWSTR(buf.as_mut_ptr()), &mut size);
        w32::CloseHandle(h);
        if ok != 0 && size > 0 {
            ImagePath::Path(from_wide(&buf[..size as usize]))
        } else {
            let err = w32::GetLastError();
            if err == 87 || err == 1168 {
                ImagePath::Gone
            } else {
                ImagePath::NoAccess
            }
        }
    }
}

pub fn self_pid() -> u32 {
    unsafe { w32::GetCurrentProcessId() }
}

fn strip_exe(name: &str) -> String {
    let mut s = name;
    if s.to_lowercase().ends_with(".exe") {
        s = &s[..s.len() - 4];
    }
    s.to_string()
}

fn is_protected_name(name: &str) -> bool {
    const PROTECTED: &[&str] = &[
        "system", "idle", "registry", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "lsaiso",
        "svchost", "dwm", "explorer", "taskhostw", "taskhost", "sihost", "fontdrvhost", "ctfmon", "audiodg",
        "conhost", "spoolsv", "searchhost", "startmenuexperiencehost", "shellexperiencehost",
        "applicationframehost", "systemsettings", "lockapp", "logonui", "userinit", "msmpeng",
        "securityhealthservice", "nissrv", "wmiprvse", "dllhost", "runtimebroker",
        "searchapp", "searchui", "textinputhost", "smartscreen", "shellhost", "backgroundtaskhost",
        "securityhealthsystray", "startmenuexperiencehost", "shellexperiencehost", "comsurrogate",
    ];
    let n = strip_exe(name).to_lowercase();
    PROTECTED.contains(&n.as_str())
}

// ---------------- 条目运行状态 ----------------

/// 条目对应的可执行文件路径集合。
/// 除了条目自身的 exe，还识别同目录下“启动器 + 主程序”的组合
/// （例如 etalien_launcher.exe 启动器拉起 etalien.exe 后自身退出）。
fn entry_target_paths(entry: &AppEntry) -> Vec<String> {
    let mut out = Vec::new();
    if entry.executable_path.is_empty() {
        return out;
    }
    out.push(entry.executable_path.clone());
    let p = std::path::Path::new(&entry.executable_path);
    let (Some(dir), Some(stem_os)) = (p.parent(), p.file_stem()) else {
        return out;
    };
    let stem = stem_os.to_string_lossy();
    let low = stem.to_lowercase();
    let mut prefix: Option<String> = None;
    for suf in ["_launcher", "-launcher", ".launcher", " launcher", "launcher", "_start", "-start"] {
        if low.ends_with(suf) && stem.len() > suf.len() {
            let cut = stem.len() - suf.len();
            let pre = stem[..cut].trim_end_matches(['_', '-', '.', ' ']);
            if !pre.is_empty() {
                prefix = Some(pre.to_string());
                break;
            }
        }
    }
    if let Some(pre) = prefix {
        let cand = dir.join(format!("{}.exe", pre));
        if cand.is_file() {
            if let Some(s) = cand.to_str() {
                if !out.iter().any(|x| paths_equal(x, s)) {
                    out.push(s.to_string());
                }
            }
        }
    }
    out
}

/// 在给定进程快照中，展开 roots 及其全部子孙进程（包含已退出中间节点留下的孙进程）。
fn family_in_snapshot(snap: &[ProcInfo], roots: &[u32]) -> Vec<u32> {
    if roots.is_empty() {
        return Vec::new();
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut name_by_pid: HashMap<u32, String> = HashMap::new();
    for p in snap {
        children.entry(p.ppid).or_default().push(p.pid);
        name_by_pid.insert(p.pid, p.exe.clone());
    }
    let me = self_pid();
    let self_exe = file_name(&current_exe_path()).to_lowercase();
    let mut included: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    for &r in roots {
        if included.insert(r) {
            queue.push_back(r);
        }
    }
    let mut root_set: HashSet<u32> = HashSet::new();
    for &r in roots {
        root_set.insert(r);
    }
    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = children.get(&parent) {
            for &k in kids {
                if k == me || included.contains(&k) {
                    continue;
                }
                included.insert(k);
                queue.push_back(k);
            }
        }
    }
    let mut out = Vec::new();
    for pid in included {
        if pid == me || !name_by_pid.contains_key(&pid) {
            continue;
        }
        if !root_set.contains(&pid) {
            if let Some(n) = name_by_pid.get(&pid) {
                let low = n.to_lowercase();
                if is_protected_name(n) || (!self_exe.is_empty() && low == self_exe) {
                    continue;
                }
            }
        }
        out.push(pid);
    }
    out
}

/// 一次进程快照批量判断每个条目是否正在运行（与 C# GetEntriesRunning 相同的策略）。
pub fn entries_running(entries: &[AppEntry]) -> Vec<bool> {
    entries_running_impl(entries, true)
}

/// 只按进程名和可执行文件路径判断，不参考本软件的进程轨迹。
/// 用于游戏条目检测：避免历史轨迹或 PID 复用导致的孤儿进程误认成游戏仍在运行。
pub fn entries_running_direct(entries: &[AppEntry]) -> Vec<bool> {
    entries_running_impl(entries, false)
}

fn entries_running_impl(entries: &[AppEntry], use_tracker: bool) -> Vec<bool> {
    let count = entries.len();
    let mut result = vec![false; count];
    if count == 0 {
        return result;
    }
    let mut targets: Vec<Vec<(String, String)>> = vec![Vec::new(); count];
    let mut target_names: HashSet<String> = HashSet::new();
    for (i, e) in entries.iter().enumerate() {
        let entry_targets = entry_target_paths(e);
        for path in entry_targets {
            let name = file_stem(&path).to_lowercase();
            if name.is_empty() {
                continue;
            }
            target_names.insert(name.clone());
            targets[i].push((name, path));
        }
    }

    let snap = process_snapshot();
    if use_tracker {
        let tracked_map = tracker::load_live_map();
        // 先根据本软件记录的启动轨迹判断运行状态：即使启动器改名、退出，也能认出它拉起的主程序。
        for (i, e) in entries.iter().enumerate() {
            let key = tracker::entry_key(e);
            let Some(tracked) = tracked_map.get(&key) else { continue };
            if tracked.is_empty() {
                continue;
            }
            // 防 PID 复用：系统里其他孤儿进程的父 PID 可能恰好被当前进程复用，
            // 它们创建时间早于当前追踪根进程，不能当成该条目的子孙进程。
            let root_created = tracked
                .iter()
                .filter_map(|pid| {
                    let c = tracker::creation_time_of(*pid);
                    (c > 0).then_some(c)
                })
                .min()
                .unwrap_or(0);
            let family: Vec<u32> = family_in_snapshot(&snap, tracked)
                .into_iter()
                .filter(|pid| !pid_exited(*pid))
                .filter(|pid| {
                    if tracked.contains(pid) || root_created == 0 {
                        return true;
                    }
                    let created = tracker::creation_time_of(*pid);
                    created == 0 || created.saturating_add(2_000_000) >= root_created
                })
                .collect();
            if !family.is_empty() {
                result[i] = true;
                // 运行期间持续把新出现的孙进程记入轨迹，防止中间父进程退出后丢失（批量写入，避免反复读盘）
                let new_pids: Vec<u32> = family.into_iter().filter(|pid| !tracked.contains(pid)).collect();
                if !new_pids.is_empty() {
                    tracker::record_pids(&key, &new_pids);
                }
            }
        }
    }

    if target_names.is_empty() {
        return result;
    }
    let mut pids_by_name: HashMap<String, Vec<u32>> = HashMap::new();
    for p in &snap {
        let base = strip_exe(&p.exe).to_lowercase();
        if target_names.contains(&base) {
            pids_by_name.entry(base).or_default().push(p.pid);
        }
    }
    if pids_by_name.is_empty() {
        return result;
    }

    let me = self_pid();
    let mut path_cache: HashMap<u32, Option<ImagePath>> = HashMap::new();
    for i in 0..count {
        if result[i] {
            continue;
        }
        let key = tracker::entry_key(&entries[i]);
        'target: for (target_key, expected) in &targets[i] {
            let pids = match pids_by_name.get(target_key) {
                Some(v) if !v.is_empty() => v.clone(),
                _ => continue,
            };
            for pid in pids {
                if pid == me || pid_exited(pid) {
                    continue;
                }
                let entry = path_cache.entry(pid).or_insert_with(|| Some(process_image_path(pid)));
                match entry.as_ref().unwrap() {
                    ImagePath::Gone => continue,
                    ImagePath::NoAccess => {
                        result[i] = true;
                        tracker::record_pid(&key, pid);
                        break 'target;
                    }
                    ImagePath::Path(path) => {
                        if paths_equal(path, expected) {
                            result[i] = true;
                            tracker::record_pid(&key, pid);
                            break 'target;
                        }
                    }
                }
            }
        }
    }
    result
}

pub fn is_any_entry_running(entries: &[AppEntry]) -> bool {
    if entries.is_empty() {
        return false;
    }
    entries_running(entries).into_iter().any(|b| b)
}

pub fn entry_running(entry: &AppEntry) -> bool {
    entries_running(std::slice::from_ref(entry)).first().copied().unwrap_or(false)
}

/// 该应用当前是否有任一进程存在可见的顶层窗口
fn entry_has_visible_window(entry: &AppEntry) -> bool {
    for pid in find_process_pids(entry) {
        if has_visible_top_level_window(pid) {
            return true;
        }
    }
    false
}

/// 找出属于该条目的进程 PID（路径核对；无权限时按进程名保守匹配，并把启动轨迹一并纳入）。
pub fn find_process_pids(entry: &AppEntry) -> Vec<u32> {
    let mut out = Vec::new();
    if entry.executable_path.is_empty() {
        return out;
    }
    let key = tracker::entry_key(entry);
    let snap = process_snapshot();
    let tracked = tracker::live_pids_for_key(&key);
    if !tracked.is_empty() {
        for pid in family_in_snapshot(&snap, &tracked) {
            if !pid_exited(pid) && !out.contains(&pid) {
                out.push(pid);
            }
        }
    }
    let targets: HashMap<String, Vec<String>> = entry_target_paths(entry)
        .into_iter()
        .filter_map(|path| {
            let name = file_stem(&path).to_lowercase();
            if name.is_empty() { None } else { Some((name, path)) }
        })
        .fold(HashMap::new(), |mut acc: HashMap<String, Vec<String>>, (name, path)| {
            acc.entry(name).or_default().push(path);
            acc
        });
    if targets.is_empty() {
        return out;
    }
    let me = self_pid();
    for p in &snap {
        if p.pid == me || pid_exited(p.pid) {
            continue;
        }
        let proc_name = strip_exe(&p.exe).to_lowercase();
        let Some(paths) = targets.get(&proc_name) else { continue };
        match process_image_path(p.pid) {
            ImagePath::Gone => continue,
            ImagePath::NoAccess => {
                if !out.contains(&p.pid) { out.push(p.pid); }
            }
            ImagePath::Path(path) => {
                if paths.iter().any(|expected| paths_equal(&path, expected))
                    && !out.contains(&p.pid) { out.push(p.pid); }
            }
        }
    }
    out
}

/// 查找给定 PID 的所有子孙进程 PID（排除本程序自身与系统关键/共享宿主进程）。
pub fn find_descendant_pids(roots: &[u32]) -> Vec<u32> {
    let snap = process_snapshot();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut name_by_pid: HashMap<u32, String> = HashMap::new();
    for p in &snap {
        children.entry(p.ppid).or_default().push(p.pid);
        name_by_pid.insert(p.pid, p.exe.clone());
    }
    let me = self_pid();
    let self_exe = file_name(&current_exe_path()).to_lowercase();
    let mut included: HashSet<u32> = HashSet::new();
    let mut queue: VecDeque<u32> = VecDeque::new();
    for &r in roots {
        if r == me {
            continue;
        }
        if included.insert(r) {
            queue.push_back(r);
        }
    }
    let root_set: HashSet<u32> = included.iter().copied().collect();
    let mut out = Vec::new();
    while let Some(parent) = queue.pop_front() {
        if let Some(kids) = children.get(&parent) {
            for &k in kids {
                if k == me || included.contains(&k) {
                    continue;
                }
                included.insert(k);
                queue.push_back(k);
            }
        }
    }
    for pid in included {
        if root_set.contains(&pid) {
            continue;
        }
        if !name_by_pid.contains_key(&pid) {
            // 中间父进程已退出，但更下层可能还有进程；继续保留，不直接输出
            continue;
        }
        if let Some(n) = name_by_pid.get(&pid) {
            let low = n.to_lowercase();
            if is_protected_name(n) || (!self_exe.is_empty() && low == self_exe) {
                continue;
            }
        }
        out.push(pid);
    }
    out
}

// ---------------- 窗口辅助 ----------------

fn collect_windows_of_pid(pid: u32) -> Vec<HWND> {
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);
        let mut wp: u32 = 0;
        w32::GetWindowThreadProcessId(hwnd, &mut wp);
        if wp == ctx.pid {
            ctx.windows.push((hwnd, w32::IsWindowVisible(hwnd) != 0));
            if ctx.stop_on_visible && ctx.windows.last().unwrap().1 {
                return 0;
            }
        }
        1
    }
    struct EnumCtx {
        pid: u32,
        windows: Vec<(HWND, bool)>,
        stop_on_visible: bool,
    }
    let mut ctx = EnumCtx { pid, windows: Vec::new(), stop_on_visible: false };
    unsafe {
        w32::EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    ctx.windows.into_iter().map(|(h, _)| h).collect()
}

pub fn hide_visible_top_level_windows(pid: u32) -> i32 {
    let mut hidden = 0;
    for h in collect_windows_of_pid(pid) {
        unsafe {
            if w32::IsWindowVisible(h) != 0 && w32::ShowWindow(h, w32::SW_HIDE) != 0 {
                hidden += 1;
            }
        }
    }
    hidden
}

pub fn post_close_to_tray_windows(pid: u32, closed: &mut HashSet<isize>) -> i32 {
    let mut posted = 0;
    for h in collect_windows_of_pid(pid) {
        unsafe {
            let key = h.0 as isize;
            if w32::IsWindowVisible(h) != 0 && !closed.contains(&key)
                && w32::PostMessageW(h, w32::WM_CLOSE, WPARAM(0), LPARAM(0)) != 0 {
                    closed.insert(key);
                    posted += 1;
                }
        }
    }
    posted
}

pub fn has_visible_top_level_window(pid: u32) -> bool {
    for h in collect_windows_of_pid(pid) {
        unsafe {
            if w32::IsWindowVisible(h) != 0 {
                return true;
            }
        }
    }
    false
}

fn window_is_foreground_candidate(h: HWND, allow_hidden: bool) -> bool {
    unsafe {
        if !w32::GetWindow(h, w32::GW_OWNER).0.is_null() {
            return false;
        }
        let ex = w32::GetWindowLongPtrW(h, w32::GWL_EXSTYLE) as usize;
        if ex & w32::WS_EX_TOOLWINDOW as usize != 0 {
            return false;
        }
        let visible = w32::IsWindowVisible(h) != 0;
        if !visible {
            if !allow_hidden || w32::GetWindowTextLengthW(h) == 0 {
                return false;
            }
            let mut title_buf = [0u16; 256];
            let tn = w32::GetWindowTextW(h, PWSTR(title_buf.as_mut_ptr()), title_buf.len() as i32);
            if tn <= 0 {
                return false;
            }
            let title = from_wide(&title_buf[..tn as usize]);
            if title.eq_ignore_ascii_case("Hidden Window") {
                return false;
            }
            let mut cls_buf = [0u16; 256];
            let cn = w32::GetClassNameW(h, PWSTR(cls_buf.as_mut_ptr()), cls_buf.len() as i32);
            if cn > 0 {
                let cls = from_wide(&cls_buf[..cn as usize]).to_ascii_lowercase();
                // AutoHotkey 脚本主窗口、WPF 的隐藏辅助窗口（Hidden Window）不是应用界面，不能恢复显示。
                if cls.starts_with("autohotkey") || cls.starts_with("hwndwrapper[") {
                    return false;
                }
            }
        }
        let mut rc = windows::Win32::Foundation::RECT::default();
        if w32::GetWindowRect(h, &mut rc) == 0 {
            return false;
        }
        let ww = rc.right - rc.left;
        let hh = rc.bottom - rc.top;
        ww >= 60 && hh >= 40
    }
}

fn bring_pid_windows_to_front(pid: u32) -> bool {
    let wins = collect_windows_of_pid(pid);
    for allow_hidden in [false, true] {
        for &h in &wins {
            if !window_is_foreground_candidate(h, allow_hidden) {
                continue;
            }
            unsafe {
                if w32::IsIconic(h) != 0 {
                    w32::ShowWindow(h, w32::SW_RESTORE);
                } else if w32::IsWindowVisible(h) == 0 {
                    w32::ShowWindow(h, w32::SW_SHOW);
                }
                let topmost = HWND((-1isize) as *mut std::ffi::c_void);
                let not_topmost = HWND((-2isize) as *mut std::ffi::c_void);
                let flags = w32::SWP_NOMOVE | w32::SWP_NOSIZE | w32::SWP_SHOWWINDOW;
                w32::SetWindowPos(h, topmost, 0, 0, 0, 0, flags);
                w32::SetWindowPos(h, not_topmost, 0, 0, 0, 0, flags);
                w32::BringWindowToTop(h);
                w32::SetForegroundWindow(h);
            }
            return true;
        }
    }
    false
}

/// 应用已经在运行时，尝试把它已有的窗口恢复并切换到前台；托盘程序没有可见窗口时返回 false。
pub fn bring_entry_to_front(entry: &AppEntry) -> bool {
    for pid in find_process_pids(entry) {
        if bring_pid_windows_to_front(pid) {
            return true;
        }
    }
    false
}

/// 该条目的进程当前是否仍有可见顶层窗口（用于判断应用是否卡在“只有后台进程、没有界面”的状态）。
pub fn entry_has_any_window(entry: &AppEntry) -> bool {
    entry_has_visible_window(entry)
}

// ---------------- 启动 ----------------

#[derive(Default)]
pub struct LaunchResult {
    pub started: i32,
    pub skipped: i32,
    pub failed: i32,
    /// 已在运行并成功切换到前台的条目数
    pub focused: i32,
    pub errors: Vec<String>,
}

struct SilentWatchItem {
    entry: AppEntry,
    baseline_pids: HashSet<u32>,
    known_pids: HashSet<u32>,
    close_to_tray: bool,
}

#[derive(Default)]
pub struct LaunchSplit {
    pub result: LaunchResult,
    /// 直接创建进程返回 ERROR_ELEVATION_REQUIRED（740），需要交给管理员工作进程或 Shell 提权通道的应用
    pub elevated_pending: Vec<AppEntry>,
}

pub fn launch_entries(entries: &[AppEntry]) -> LaunchResult {
    launch_entries_core(entries, false, true, true, false).result
}

/// 界面进程启动应用：普通应用由当前会话直接启动；遇到需要提权的应用先收集起来，不阻塞界面等 UAC。
/// `focus_running` 只在用户单独点击某个已运行应用时打开；一键打开全部 / 分组打开 / 自动拉起不抢焦点。
pub fn launch_entries_ui_split(entries: &[AppEntry], restore_mode: bool, focus_running: bool) -> LaunchSplit {
    // 界面进程始终直接创建进程，不再经由 explorer.exe 转发：管理员模式下界面是普通权限进程，
    // 直接启动即可；同时避免 explorer.exe 在提权环境里额外弹出文件资源管理器窗口。
    launch_entries_core(entries, restore_mode, false, true, focus_running)
}

/// 管理员工作进程启动应用：自身已是管理员权限，直接创建进程，避免再走 explorer 绕回错误桌面。
pub fn launch_entries_elevated_direct(entries: &[AppEntry]) -> LaunchResult {
    launch_entries_core(entries, false, true, true, false).result
}

fn launch_precheck(entry: &AppEntry) -> Option<String> {
    let path = entry.executable_path.trim();
    if path.is_empty() {
        return Some(format!("{}{}", entry.name, t("：未配置程序路径")));
    }
    let low = path.replace('/', "\\").to_lowercase();
    if low.contains("\\windowsapps\\") {
        return Some(format!("{}{}", entry.name, t("：这是 Microsoft Store 应用，暂不支持直接通过程序路径启动")));
    }
    if !file_exists(path) {
        return Some(format!("{}{}", entry.name, t("：找不到程序文件")));
    }
    None
}

/// 没有管理员工作进程时，对需要提权的应用按桌面双击方式走 ShellExecuteEx("open")
pub fn launch_entries_shell(entries: &[AppEntry]) -> LaunchResult {
    let mut result = LaunchResult::default();
    unsafe {
        let _ = w32::CoInitializeEx(std::ptr::null(), w32::COINIT_APARTMENTTHREADED);
    }
    for entry in entries {
        if let Some(err) = launch_precheck(entry) {
            result.failed += 1;
            result.errors.push(err);
            continue;
        }
        if entry_running(entry) {
            result.skipped += 1;
            continue;
        }
        let silent_launch = entry.silent_launch;
        let close_to_tray = silent_launch && entry.tray_on_silent;
        let show_state = if silent_launch && !close_to_tray {
            w32::SW_HIDE
        } else if close_to_tray {
            w32::SW_SHOWMINNOACTIVE
        } else {
            w32::SW_SHOWNORMAL
        };
        match launch_via_shell_open(entry, show_state) {
            Ok(pid_opt) => {
                result.started += 1;
                let key = tracker::entry_key(entry);
                if let Some(pid) = pid_opt {
                    tracker::record_pid(&key, pid);
                }
                start_entry_tracker(entry.clone(), key, pid_opt.into_iter().collect());
            }
            Err(code) => {
                result.failed += 1;
                result.errors.push(tf("{0}：{1}", &[entry.name.clone(), describe_launch_error(code)]));
            }
        }
    }
    result
}

fn launch_entries_core(entries: &[AppEntry], restore_mode: bool, allow_shell_fallback: bool, force_direct: bool, focus_running: bool) -> LaunchSplit {
    let mut out = LaunchSplit::default();
    let delegate_to_explorer = !force_direct && should_launch_through_explorer();
    let mut used_explorer = false;
    let mut silent_watches: Vec<SilentWatchItem> = Vec::new();
    // (条目, 进程句柄, 是否已确认启动成功)
    let mut verify_list: Vec<(AppEntry, Option<ProcHandle>, bool)> = Vec::new();

    unsafe {
        // 启动线程里也确保 COM 可用（快捷方式解析）
        let _ = w32::CoInitializeEx(std::ptr::null(), w32::COINIT_APARTMENTTHREADED);
    }

    for entry in entries {
        let silent_launch = entry.silent_launch;
        let close_to_tray = silent_launch && entry.tray_on_silent;
        if let Some(err) = launch_precheck(entry) {
            out.result.failed += 1;
            out.result.errors.push(err);
            continue;
        }
        if entry_running(entry) {
            let has_window = entry_has_visible_window(entry);
            if !restore_mode || has_window {
                if !restore_mode && focus_running && bring_entry_to_front(entry) {
                    out.result.focused += 1;
                }
                out.result.skipped += 1;
                continue;
            }
            // 恢复模式下发现卡在后台、没有可见窗口的残留进程：继续重新启动，让单实例程序恢复窗口或托盘。
        }
        let mut baseline = HashSet::new();
        if silent_launch {
            for pid in find_process_pids(entry) {
                baseline.insert(pid);
            }
        }
        let key = tracker::entry_key(entry);
        if delegate_to_explorer {
            match launch_via_explorer(entry, silent_launch) {
                Ok(()) => {
                    out.result.started += 1;
                    used_explorer = true;
                    start_entry_tracker(entry.clone(), key.clone(), Vec::new());
                    if silent_launch {
                        silent_watches.push(SilentWatchItem {
                            entry: entry.clone(),
                            baseline_pids: baseline,
                            known_pids: HashSet::new(),
                            close_to_tray,
                        });
                    }
                }
                Err(err) => {
                    out.result.failed += 1;
                    let reason = if err.is_empty() { t("启动失败") } else { err };
                    out.result.errors.push(tf("{0}：{1}", &[entry.name.clone(), reason]));
                }
            }
            continue;
        }
        let show_state = if silent_launch && !close_to_tray {
            w32::SW_HIDE
        } else if close_to_tray {
            w32::SW_SHOWMINNOACTIVE
        } else {
            w32::SW_SHOWNORMAL
        };
        match launch_directly(entry, show_state, allow_shell_fallback) {
            Ok(pid_opt) => {
                out.result.started += 1;
                if let Some(pid) = pid_opt {
                    tracker::record_pid(&key, pid);
                }
                start_entry_tracker(entry.clone(), key.clone(), pid_opt.into_iter().collect());
                let handle = pid_opt.and_then(ProcHandle::open);
                verify_list.push((entry.clone(), handle, false));
                if silent_launch {
                    let mut known = HashSet::new();
                    if let Some(pid) = pid_opt {
                        known.insert(pid);
                    }
                    silent_watches.push(SilentWatchItem {
                        entry: entry.clone(),
                        baseline_pids: baseline,
                        known_pids: known,
                        close_to_tray,
                    });
                }
            }
            Err(code) => {
                if code == 740 && !allow_shell_fallback {
                    out.elevated_pending.push(entry.clone());
                } else {
                    out.result.failed += 1;
                    out.result.errors.push(tf("{0}：{1}", &[entry.name.clone(), describe_launch_error(code)]));
                }
            }
        }
    }

    // 启动结果校验：直接创建成功但进程马上退出、且没有拉起任何子进程时，给出明确失败原因，
    // 避免界面显示“已打开”但实际什么都没运行。
    if !verify_list.is_empty() && !used_explorer {
        let deadline = Instant::now() + Duration::from_millis(1600);
        loop {
            let mut pending = false;
            for (entry, handle, ok) in verify_list.iter_mut() {
                if *ok {
                    continue;
                }
                let alive = handle.as_ref().map(|h| h.alive()).unwrap_or(false);
                if alive || entry_running(entry) {
                    *ok = true;
                } else {
                    pending = true;
                }
            }
            if !pending || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        for (entry, _handle, ok) in &verify_list {
            let still_run = entry_running(entry);
            if *ok || still_run {
                continue;
            }
            out.result.started = (out.result.started - 1).max(0);
            out.result.failed += 1;
            out.result.errors.push(tf("{0}：{1}", &[entry.name.clone(), t("程序启动后立即退出，可能缺少运行环境或未获得所需权限")]));
        }
    }

    if !silent_watches.is_empty() {
        start_silent_hide_watcher(silent_watches);
    }
    if used_explorer {
        std::thread::sleep(Duration::from_millis(600));
    }
    out
}

/// 对拿不到 PID 的启动方式（如 explorer / 关联启动），后台观察一段时间并记录新出现的进程。
fn start_entry_tracker(entry: AppEntry, key: String, roots: Vec<u32>) {
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut tracked_roots = roots;
        while start.elapsed().as_millis() < 9000 {
            let current = find_process_pids(&entry);
            for pid in &current {
                if !tracked_roots.contains(pid) {
                    tracked_roots.push(*pid);
                }
            }
            if !tracked_roots.is_empty() {
                tracker::record_tree(&key, &tracked_roots);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

pub fn describe_launch_error(code: u32) -> String {
    match code {
        1223 => t("已取消管理员授权"),
        2 => t("找不到程序文件"),
        5 => t("没有权限启动"),
        193 => t("程序格式与当前系统不兼容，无法启动"),
        740 => t("需要管理员权限，但没有获得授权"),
        _ => tf("{0}（错误码 {1}）", &[t("启动失败"), code.to_string()]),
    }
}

/// 直接通过 CreateProcessW 启动；返回新进程 PID（如果拿得到）。
/// 不走 ShellExecuteEx / .lnk，避免加载第三方 Shell 扩展（如 360 MenuEx.dll）导致崩溃，
/// 同时让 SW_HIDE / SW_SHOWMINNOACTIVE 真正作用于目标进程。
fn launch_directly(entry: &AppEntry, show_state: i32, allow_shell_fallback: bool) -> Result<Option<u32>, u32> {
    let exe = if file_exists(&entry.executable_path) {
        entry.executable_path.clone()
    } else if !entry.shortcut_path.is_empty() && file_exists(&entry.shortcut_path) {
        match resolve_shortcut(&entry.shortcut_path) {
            Ok((target, _, _)) => target,
            Err(_) => entry.executable_path.clone(),
        }
    } else {
        entry.executable_path.clone()
    };
    let mut wd = entry.working_directory.trim().to_string();
    if wd.is_empty() || !dir_exists(&wd) {
        wd = parent_dir(&exe);
    }
    let arguments = entry.arguments.trim();
    let cmdline = if arguments.is_empty() {
        format!("\"{}\"", exe)
    } else {
        format!("\"{}\" {}", exe, arguments)
    };
    let w_exe = wide(&exe);
    let mut cmd_w = wide(&cmdline);
    let w_dir = wide(&wd);
    let mut si = unsafe { std::mem::zeroed::<STARTUPINFOW>() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    si.dwFlags = windows::Win32::System::Threading::STARTUPINFOW_FLAGS(w32::STARTF_USESHOWWINDOW);
    si.wShowWindow = show_state as u16;
    let mut pi = unsafe { std::mem::zeroed::<PROCESS_INFORMATION>() };
    let ok = unsafe {
        w32::CreateProcessW(
            PCWSTR(w_exe.as_ptr()),
            PWSTR(cmd_w.as_mut_ptr()),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            if wd.is_empty() { PCWSTR::null() } else { PCWSTR(w_dir.as_ptr()) },
            &si,
            &mut pi,
        ) != 0
    };
    if ok {
        let pid = pi.dwProcessId;
        unsafe {
            w32::CloseHandle(pi.hProcess);
            w32::CloseHandle(pi.hThread);
        }
        return Ok(Some(pid));
    }
    let err = unsafe { w32::GetLastError() };
    // 740 = ERROR_ELEVATION_REQUIRED：目标程序要求提权（如声明了 uiAccess=true 的已签名程序）。
    // 退回 ShellExecuteExW 的普通 "open" 动词，走与桌面双击相同的 Shell 自动提权通道；
    // 不能使用 "runas"，那会强制弹出 UAC 确认框（Quicker 等程序用 open 可静默提权）。
    if err == 740 && allow_shell_fallback {
        return launch_via_shell_open(entry, show_state);
    }
    Err(err)
}

/// 用 ShellExecuteExW("open") 打开目标 exe，让 Windows 按桌面双击的规则处理 uiAccess/提权。
fn launch_via_shell_open(entry: &AppEntry, show_state: i32) -> Result<Option<u32>, u32> {
    let exe = entry.executable_path.clone();
    let w_file = wide(&exe);
    let arguments = entry.arguments.trim();
    let w_params = wide(arguments);
    let mut wd = entry.working_directory.trim().to_string();
    if wd.is_empty() || !dir_exists(&wd) {
        wd = parent_dir(&exe);
    }
    let w_dir = wide(&wd);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: windows::Win32::UI::Shell::SEE_MASK_NOCLOSEPROCESS,
        hwnd: null_hwnd(),
        lpVerb: w!("open"),
        lpFile: PCWSTR(w_file.as_ptr()),
        lpParameters: if arguments.is_empty() { PCWSTR::null() } else { PCWSTR(w_params.as_ptr()) },
        lpDirectory: if wd.is_empty() { PCWSTR::null() } else { PCWSTR(w_dir.as_ptr()) },
        nShow: show_state,
        ..Default::default()
    };
    unsafe {
        if w32::ShellExecuteExW(&mut info) != 0 {
            let mut pid = None;
            if !info.hProcess.is_invalid() {
                let p = w32::GetProcessId(info.hProcess);
                pid = Some(p);
                w32::CloseHandle(info.hProcess);
            }
            Ok(pid)
        } else {
            Err(w32::GetLastError())
        }
    }
}

fn should_launch_through_explorer() -> bool {
    if !is_process_elevated() {
        return false;
    }
    unsafe {
        if w32::GetShellWindow().0.is_null() {
            return false;
        }
    }
    process_snapshot().iter().any(|p| strip_exe(&p.exe).eq_ignore_ascii_case("explorer"))
}

fn launch_via_explorer(entry: &AppEntry, silent: bool) -> Result<(), String> {
    let use_existing = !silent && !entry.shortcut_path.is_empty() && file_exists(&entry.shortcut_path);
    let mut temp_shortcut: Option<String> = None;
    // 静默启动时不能直接用原快捷方式（快捷方式自带“常规窗口”显示状态，explorer 会忽略隐藏意图），
    // 改为生成一个“最小化且不激活”的临时快捷方式，再由监视器迅速隐藏窗口。
    let target = if use_existing {
        entry.shortcut_path.clone()
    } else if silent || !entry.arguments.is_empty() {
        {
            let p = create_temporary_shortcut(entry, silent)?;
            temp_shortcut = Some(p.clone());
            p
        }
    } else {
        entry.executable_path.clone()
    };
    let mut win_dir = vec![0u16; 520];
    let n = unsafe { w32::GetWindowsDirectoryW(PWSTR(win_dir.as_mut_ptr()), 520) };
    let win_dir_s = if n > 0 { from_wide(&win_dir[..n as usize]) } else { "C:\\Windows".to_string() };
    let explorer = format!("{}\\explorer.exe", win_dir_s);
    let cmdline = format!("\"{}\" \"{}\"", explorer, target);
    let mut cmd_w = wide(&cmdline);
    let mut si = unsafe { std::mem::zeroed::<STARTUPINFOW>() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi = unsafe { std::mem::zeroed::<PROCESS_INFORMATION>() };
    let ok = unsafe {
        w32::CreateProcessW(
            PCWSTR::null(),
            PWSTR(cmd_w.as_mut_ptr()),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            PCWSTR::null(),
            &si,
            &mut pi,
        ) != 0
    };
    if !ok {
        let err = unsafe { w32::GetLastError() };
        if let Some(p) = &temp_shortcut {
            let _ = fs::remove_file(p);
        }
        return Err(describe_launch_error(err));
    }
    unsafe {
        w32::CloseHandle(pi.hProcess);
        w32::CloseHandle(pi.hThread);
    }
    if let Some(p) = temp_shortcut {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(15000));
            let _ = fs::remove_file(&p);
        });
    }
    Ok(())
}

fn create_temporary_shortcut(entry: &AppEntry, minimized: bool) -> Result<String, String> {
    let temp = format!(
        "{}\\OneClickAppSwitch_launch_{}.lnk",
        std::env::temp_dir().to_string_lossy(),
        guid_new()
    );
    let mut wd = entry.working_directory.clone();
    if wd.is_empty() || !dir_exists(&wd) {
        wd = parent_dir(&entry.executable_path);
    }
    let show = if minimized { Some(w32::SW_SHOWMINNOACTIVE) } else { None };
    create_shortcut_with_show(&temp, &entry.executable_path, &entry.arguments, &wd, show)
        .map_err(|_| t("无法创建启动用的临时快捷方式"))?;
    Ok(temp)
}

fn start_silent_hide_watcher(items: Vec<SilentWatchItem>) {
    std::thread::spawn(move || {
        let start = Instant::now();
        let max_watch_ms = 9000u64;
        let grace_after_hidden_ms = 1500u64;
        let mut finished: HashSet<u32> = HashSet::new();
        let mut first_hidden_at: HashMap<u32, u64> = HashMap::new();
        let mut closed_tray_windows: HashSet<isize> = HashSet::new();
        let mut items = items;

        loop {
            let elapsed = start.elapsed().as_millis() as u64;
            if elapsed >= max_watch_ms {
                break;
            }
            for item in items.iter_mut() {
                // 每轮都重新发现新进程：即使启动器自身很快退出，它拉起的同名进程也会被发现。
                for pid in find_process_pids(&item.entry) {
                    if !item.baseline_pids.contains(&pid) {
                        item.known_pids.insert(pid);
                    }
                }
                // 同时跟踪已发现进程的子进程，覆盖改名/换 exe 的启动器与子进程模型。
                let roots: Vec<u32> = item.known_pids.iter().copied().collect();
                if !roots.is_empty() {
                    for pid in find_descendant_pids(&roots) {
                        item.known_pids.insert(pid);
                    }
                }
                let pids: Vec<u32> = item.known_pids.iter().copied().collect();
                for pid in pids {
                    if finished.contains(&pid) || item.baseline_pids.contains(&pid) {
                        continue;
                    }
                    let alive = ProcHandle::open(pid).map(|h| h.alive()).unwrap_or(false);
                    if !alive {
                        finished.insert(pid);
                        continue;
                    }
                    if let Some(&hidden_at) = first_hidden_at.get(&pid) {
                        if elapsed.saturating_sub(hidden_at) > grace_after_hidden_ms {
                            finished.insert(pid);
                            continue;
                        }
                    }
                    let hidden;
                    if item.close_to_tray {
                        if let Some(&action_at) = first_hidden_at.get(&pid) {
                            if elapsed.saturating_sub(action_at) > 1200 {
                                hidden = hide_visible_top_level_windows(pid);
                            } else {
                                hidden = post_close_to_tray_windows(pid, &mut closed_tray_windows);
                            }
                        } else {
                            hidden = post_close_to_tray_windows(pid, &mut closed_tray_windows);
                        }
                    } else {
                        hidden = hide_visible_top_level_windows(pid);
                    }
                    if hidden > 0 && !first_hidden_at.contains_key(&pid) {
                        first_hidden_at.insert(pid, elapsed);
                    }
                }
            }
            // 所有条目都已发现进程，且这些进程都已隐藏过并进入稳定期，才提前结束。
            let all_settled = !items.is_empty()
                && items.iter().all(|item| {
                    !item.known_pids.is_empty()
                        && item.known_pids.iter().all(|pid| {
                            finished.contains(pid)
                                || first_hidden_at
                                    .get(pid)
                                    .map(|&t| elapsed.saturating_sub(t) > grace_after_hidden_ms)
                                    .unwrap_or(false)
                        })
                });
            if all_settled {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

// ---------------- 关闭 ----------------

#[derive(Default)]
pub struct CloseResult {
    pub closed: i32,
    pub not_running: i32,
    pub failed: i32,
    /// 用户在“是否强制关闭”提示中选择了取消
    pub cancelled: i32,
    pub errors: Vec<String>,
}

fn post_close_all_windows(pid: u32) -> bool {
    let mut posted = false;
    for h in collect_windows_of_pid(pid) {
        unsafe {
            if w32::PostMessageW(h, w32::WM_CLOSE, WPARAM(0), LPARAM(0)) != 0 {
                posted = true;
            }
        }
    }
    posted
}

/// 进程是否带有 AutoHotkey 的隐藏主窗口（编译后的 AHK 脚本，例如会全局替换鼠标指针的 InputTip）。
fn process_has_autohotkey_window(pid: u32) -> bool {
    for h in collect_windows_of_pid(pid) {
        let mut buf = [0u16; 128];
        let n = unsafe { w32::GetClassNameW(h, PWSTR(buf.as_mut_ptr()), buf.len() as i32) };
        if n > 0 {
            let cls = from_wide(&buf[..n as usize]).to_ascii_lowercase();
            if cls.starts_with("autohotkey") {
                return true;
            }
        }
    }
    false
}

/// 重新载入系统鼠标指针。部分托盘小工具（如 AutoHotkey 编写的 InputTip）通过 SetSystemCursor
/// 全局替换了系统光标，只在托盘菜单“退出”里手动还原；被强制结束后光标的修改仍留在系统里。
fn restore_system_cursors() -> bool {
    unsafe { w32::SystemParametersInfoW(0x0057 /* SPI_SETCURSORS */, 0, std::ptr::null_mut(), 0) != 0 }
}

struct CloseGroup {
    entry: AppEntry,
    handles: Vec<ProcHandle>,
    /// 确实存在、但当前权限打不开的进程（典型是管理员权限运行的程序）
    unopenable_pids: Vec<u32>,
    had_process: bool,
    cancelled: bool,
    /// 关闭前存在 AutoHotkey 的隐藏主窗口（其脚本可能在退出时忘了还原系统光标）
    had_ahk_window: bool,
}

/// 重新扫描该条目的主进程与整棵进程树，把新出现的子孙进程也纳入追踪
fn close_rescan_group(g: &mut CloseGroup) {
    let roots = find_process_pids(&g.entry);
    let mut probe: Vec<u32> = roots.clone();
    for h in &g.handles {
        if !probe.contains(&h.pid) {
            probe.push(h.pid);
        }
    }
    g.unopenable_pids.retain(|pid| !pid_exited(*pid));
    let add_pid = |pid: u32,
                   handles: &mut Vec<ProcHandle>,
                   had: &mut bool,
                   unopenable: &mut Vec<u32>| {
        if let Some(pos) = handles.iter().position(|h| h.pid == pid) {
            if handles[pos].alive() {
                return;
            }
            // 原进程已退出，但 PID 可能被重新拉起的新进程复用：替换为新的进程句柄
            if let Some(nh) = ProcHandle::open(pid) {
                handles[pos] = nh;
                *had = true;
            } else {
                *had = true;
                if !unopenable.contains(&pid) {
                    unopenable.push(pid);
                }
            }
            return;
        }
        if let Some(h) = ProcHandle::open(pid) {
            handles.push(h);
            *had = true;
        } else {
            // 进程确实存在但拿不到句柄（例如高权限进程）：不能当成“没有在运行”
            *had = true;
            if !unopenable.contains(&pid) {
                unopenable.push(pid);
            }
        }
    };
    for pid in roots {
        add_pid(pid, &mut g.handles, &mut g.had_process, &mut g.unopenable_pids);
    }
    for pid in find_descendant_pids(&probe) {
        add_pid(pid, &mut g.handles, &mut g.had_process, &mut g.unopenable_pids);
    }
}

/// 批量关闭前判断：是否有条目当前有进程存在、但当前权限无法打开/结束（例如以管理员身份运行的高权限程序）。
/// 若为 true，界面可先通过 UAC 启动管理员工作进程再关闭。
pub fn entries_need_elevation(entries: &[AppEntry]) -> bool {
    if is_process_elevated() {
        return false;
    }
    for e in entries {
        for pid in find_process_pids(e) {
            if pid_exited(pid) {
                continue;
            }
            match ProcHandle::open(pid) {
                Some(h) if h.can_kill => {}
                _ => return true,
            }
        }
    }
    false
}

pub fn close_entries(entries: &[AppEntry], interactive: bool, confirm_force_close: bool) -> CloseResult {
    let mut result = CloseResult::default();
    let mut groups: Vec<CloseGroup> = entries
        .iter()
        .map(|entry| CloseGroup {
            entry: entry.clone(),
            handles: Vec::new(),
            unopenable_pids: Vec::new(),
            had_process: false,
            cancelled: false,
            had_ahk_window: false,
        })
        .collect();

    for g in &mut groups {
        close_rescan_group(g);
        g.had_ahk_window = g.handles.iter().any(|h| h.alive() && process_has_autohotkey_window(h.pid));
    }

    // 第一轮：向整棵进程树的所有窗口发送正常关闭消息，并在等待期间持续补扫新出现的子进程
    let mut asked_pids: HashSet<u32> = HashSet::new();
    let mut any_asked = false;
    for g in &groups {
        for h in &g.handles {
            if h.alive() && asked_pids.insert(h.pid)
                && post_close_all_windows(h.pid) {
                    any_asked = true;
                }
        }
    }

    if any_asked {
        let start = Instant::now();
        let mut next_scan = 0u64;
        while start.elapsed().as_millis() < 2500 {
            let elapsed = start.elapsed().as_millis() as u64;
            let mut any_alive = false;
            for g in &mut groups {
                if elapsed >= next_scan {
                    close_rescan_group(g);
                }
                for h in &g.handles {
                    if !h.alive() {
                        continue;
                    }
                    any_alive = true;
                    if asked_pids.insert(h.pid) {
                        post_close_all_windows(h.pid);
                    }
                }
            }
            if !any_alive {
                break;
            }
            if elapsed >= next_scan {
                next_scan = elapsed + 250;
            }
            std::thread::sleep(Duration::from_millis(60));
        }
    }

    // 交互式关闭时，如果应用过了正常关闭等待时间仍有可见窗口（可能正在显示未保存提示或确认框），
    // 先询问用户是否强制结束；自动化关闭（游戏模式/定时任务）不弹窗以免打断用户。
    if interactive && confirm_force_close {
        for g in &mut groups {
            if !g.handles.iter().any(|h| h.alive()) {
                continue;
            }
            let has_window = g.handles.iter().any(|h| h.alive() && has_visible_top_level_window(h.pid));
            if !has_window {
                continue;
            }
            let title = t("强制关闭确认");
            let body_ui = tf(
                "“{0}”没有在等待时间内正常退出，可能有未保存的内容或正在等待程序内的确认。\n\n要强制结束它吗？选择“保留应用”会让它继续运行。",
                std::slice::from_ref(&g.entry.name),
            );
            let r = match crate::dialog::ask_force_close_from_thread(&title, &body_ui) {
                Some(r) => r,
                None => {
                    // 独立的管理员工作进程没有主窗口，回退系统原生确认框
                    let body = tf(
                        "“{0}”没有在等待时间内正常退出，可能有未保存的内容或正在等待程序内的确认。\n\n仍要强制结束它吗？\n选择“否”将保留该应用继续运行。",
                        std::slice::from_ref(&g.entry.name),
                    );
                    let w_title = wide(&title);
                    let w_body = wide(&body);
                    let flags = 0x0004 | 0x0030 | 0x00010000 | 0x00040000; // MB_YESNO | ICONWARNING | SETFOREGROUND | TOPMOST
                    unsafe { w32::MessageBoxW(null_hwnd(), PCWSTR(w_body.as_ptr()), PCWSTR(w_title.as_ptr()), flags) }
                }
            };
            if r != w32::IDYES {
                g.cancelled = true;
            }
        }
    }

    // 第二轮：强制结束整棵进程树；多轮补扫，连同退出期间新生成的子进程一并清理
    let mut failure_reasons: HashMap<u32, String> = HashMap::new();
    for round in 0..8 {
        let mut alive_count = 0usize;
        let mut killable_count = 0usize;
        for g in &mut groups {
            if g.cancelled {
                continue;
            }
            close_rescan_group(g);
            for h in &g.handles {
                if !h.alive() {
                    continue;
                }
                alive_count += 1;
                if h.can_kill {
                    killable_count += 1;
                } else {
                    failure_reasons.entry(h.pid).or_insert_with(|| t("需要管理员权限"));
                }
            }
        }
        if alive_count == 0 {
            break;
        }
        if killable_count == 0 {
            // 只剩无权结束的进程，继续等待也无法清除
            break;
        }
        let mut kill_error = false;
        for g in &groups {
            if g.cancelled {
                continue;
            }
            for h in &g.handles {
                if !h.alive() || !h.can_kill {
                    continue;
                }
                if let Err(code) = h.kill() {
                    kill_error = true;
                    let reason = if code == 5 || code == 740 {
                        t("需要管理员权限")
                    } else if code == 6 {
                        t("应用仍在运行")
                    } else {
                        tf("{0}（错误码 {1}）", &[t("关闭失败"), code.to_string()])
                    };
                    failure_reasons.entry(h.pid).or_insert(reason);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(if round == 0 { 160 } else { 80 }));
        if kill_error && round >= 2 {
            // 连续失败时不再空转太多轮
            break;
        }
    }

    // 最终兜底：静置后再补扫一次，清掉刚被拉起的残留子进程
    std::thread::sleep(Duration::from_millis(150));
    let mut extra_killed = false;
    for g in &mut groups {
        if g.cancelled {
            continue;
        }
        close_rescan_group(g);
        for h in &g.handles {
            if h.alive() && h.can_kill
                && h.kill().is_ok() {
                    extra_killed = true;
                }
        }
    }
    if extra_killed {
        std::thread::sleep(Duration::from_millis(200));
        for g in &mut groups {
            if g.cancelled {
                continue;
            }
            close_rescan_group(g);
        }
    }

    // 关闭后观察期：一些程序带守护进程/自动更新器，主进程结束后会被重新拉起。
    // 观察约 1.3 秒，发现新拉起的进程继续清掉；反复拉起则报告失败并说明原因。
    let any_target = groups.iter().any(|g| g.had_process && !g.cancelled);
    if any_target {
        let obs_start = Instant::now();
        let mut respawn_kills = 0u32;
        let mut last_all_dead_at: Option<Instant> = None;
        while obs_start.elapsed().as_millis() < 1300 {
            std::thread::sleep(Duration::from_millis(130));
            let mut killed_now = false;
            let mut unkillable_alive = false;
            for g in &mut groups {
                if g.cancelled {
                    continue;
                }
                close_rescan_group(g);
                for h in &g.handles {
                    if !h.alive() {
                        continue;
                    }
                    if h.can_kill {
                        if h.kill().is_ok() {
                            killed_now = true;
                        }
                    } else {
                        unkillable_alive = true;
                    }
                }
            }
            if killed_now {
                if last_all_dead_at.is_some() {
                    respawn_kills += 1;
                }
                last_all_dead_at = None;
                std::thread::sleep(Duration::from_millis(80));
                if respawn_kills >= 3 {
                    failure_reasons.entry(0).or_insert_with(|| t("关闭后反复被自动拉起，可能由守护进程或计划任务托管"));
                    break;
                }
            } else if !unkillable_alive && last_all_dead_at.is_none() {
                last_all_dead_at = Some(Instant::now());
            }
        }
        if respawn_kills > 0 {
            crate::diag::log(&format!("关闭后检测到应用被重新拉起，已额外结束 {} 轮", respawn_kills));
        }
        if respawn_kills >= 3 {
            // 标记所有仍有进程的条目为失败
            for g in &groups {
                if g.cancelled {
                    continue;
                }
                for h in &g.handles {
                    if h.alive() {
                        failure_reasons.entry(h.pid).or_insert_with(|| t("关闭后反复被自动拉起，可能由守护进程或计划任务托管"));
                    }
                }
            }
        }
        // 观察期结束后再补一次，确保最后一刻被拉起的也能结束
        for g in &mut groups {
            if g.cancelled {
                continue;
            }
            close_rescan_group(g);
            for h in &g.handles {
                if h.alive() && h.can_kill {
                    let _ = h.kill();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(60));
        for g in &mut groups {
            if g.cancelled {
                continue;
            }
            close_rescan_group(g);
        }
    }

    // 针对 AutoHotkey 编写的托盘工具（典型如 InputTip）：它们的“还原系统鼠标指针”绑定在托盘菜单的
    // 退出回调里，程序收不到这个回调就被结束时会留下被替换的系统光标。确认进程已退出后重新载入系统光标。
    let need_restore_cursors = groups.iter().any(|g| {
        !g.cancelled
            && g.had_ahk_window
            && g.handles.iter().all(|h| !h.alive())
            && g.unopenable_pids.is_empty()
    });
    if need_restore_cursors {
        if restore_system_cursors() {
            crate::diag::log("已重新载入系统鼠标指针（关闭了会修改系统光标的 AutoHotkey 托盘程序）");
        }
    }

    for g in &groups {
        if g.cancelled {
            result.cancelled += 1;
            continue;
        }
        if !g.had_process {
            result.not_running += 1;
            continue;
        }
        let mut failed = false;
        let mut reason: Option<String> = None;
        for h in &g.handles {
            if h.alive() {
                failed = true;
                reason = Some(
                    failure_reasons
                        .get(&h.pid)
                        .cloned()
                        .unwrap_or_else(|| t("未能结束进程（可能需要管理员权限）")),
                );
                break;
            }
        }
        if !failed && !g.unopenable_pids.is_empty() {
            let still_present = find_process_pids(&g.entry);
            if g.unopenable_pids
                .iter()
                .any(|pid| still_present.contains(pid) && !pid_exited(*pid))
            {
                failed = true;
                reason = Some(t("需要管理员权限"));
            }
        }
        if failed {
            result.failed += 1;
            let r = reason.unwrap_or_else(|| t("关闭失败"));
            result.errors.push(tf("{0}：{1}", &[g.entry.name.clone(), r]));
        } else {
            result.closed += 1;
            tracker::clear_key(&tracker::entry_key(&g.entry));
        }
    }
    result
}

fn pid_of_handle(h: &ProcHandle) -> Option<u32> {
    Some(h.pid)
}

// ---------------- 游戏模式规划 ----------------

fn normalize_path_key(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let trimmed = p.trim().trim_matches('"').trim_end_matches('\\');
    let fp = full_path(trimmed);
    if fp.is_empty() {
        trimmed.to_string()
    } else {
        fp.trim_end_matches('\\').to_lowercase()
    }
}

pub fn select_entries_to_close(entries: &[AppEntry], running_ids: &[String], games: &[AppEntry]) -> Vec<AppEntry> {
    let running: HashSet<String> = running_ids.iter().map(|s| s.to_lowercase()).collect();
    let game_paths: HashSet<String> = games.iter().filter(|g| !g.executable_path.is_empty()).map(|g| normalize_path_key(&g.executable_path)).collect();
    let mut out = Vec::new();
    for e in entries {
        if !e.executable_path.is_empty() && game_paths.contains(&normalize_path_key(&e.executable_path)) {
            continue;
        }
        if !e.id.is_empty() && running.contains(&e.id.to_lowercase()) {
            out.push(e.clone());
        }
    }
    out
}

pub fn select_entries_to_reopen(entries: &[AppEntry], previously_closed_ids: &[String]) -> Vec<AppEntry> {
    let closed: HashSet<String> = previously_closed_ids.iter().map(|s| s.to_lowercase()).collect();
    entries
        .iter()
        .filter(|e| !e.id.is_empty() && closed.contains(&e.id.to_lowercase()))
        .cloned()
        .collect()
}

// ---------------- 管理员 / 权限 / 开机自启 ----------------

pub fn is_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if w32::OpenProcessToken(w32::GetCurrentProcess(), w32::TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevated: u32 = 0;
        let mut ret_len = 0u32;
        let ok = w32::GetTokenInformation(
            token,
            w32::TOKEN_ELEVATION_CLASS,
            &mut elevated as *mut u32 as *mut core::ffi::c_void,
            4,
            &mut ret_len,
        );
        w32::CloseHandle(token);
        ok != 0 && elevated != 0
    }
}

pub fn trim_working_set() {
    unsafe {
        w32::SetProcessWorkingSetSize(w32::GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

pub fn set_background_priority(background: bool) {
    unsafe {
        let h = w32::GetCurrentProcess();
        let cur = w32::GetPriorityClass(h);
        let target = if background { w32::BELOW_NORMAL_PRIORITY_CLASS } else { w32::NORMAL_PRIORITY_CLASS };
        if cur != target {
            w32::SetPriorityClass(h, target);
        }
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "OneClick App Switch";
const RUN_VALUE_OLD: &str = "OneClickApps";

pub fn build_auto_start_command() -> String {
    format!("\"{}\" --autostart", current_exe_path())
}

pub fn current_exe_path() -> String {
    let mut buf = vec![0u16; 1024];
    let n = unsafe { w32::GetModuleFileNameW(windows::Win32::Foundation::HMODULE(std::ptr::null_mut()), PWSTR(buf.as_mut_ptr()), buf.len() as u32) };
    if n == 0 {
        return String::new();
    }
    from_wide(&buf[..n as usize])
}

fn query_run_value_named(value_name: &str) -> Option<String> {
    unsafe {
        let key_path = wide(RUN_KEY);
        let mut hkey: HKEY = std::ptr::null_mut();
        if w32::RegOpenKeyExW(w32::HKEY_CURRENT_USER, PCWSTR(key_path.as_ptr()), 0, w32::KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let name = wide(value_name);
        let mut ty: u32 = 0;
        let mut size = 0u32;
        let err = w32::RegQueryValueExW(hkey, PCWSTR(name.as_ptr()), std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut size);
        if err != 0 || size == 0 {
            w32::RegCloseKey(hkey);
            return None;
        }
        let mut data = vec![0u8; size as usize];
        let err = w32::RegQueryValueExW(hkey, PCWSTR(name.as_ptr()), std::ptr::null(), &mut ty, data.as_mut_ptr(), &mut size);
        w32::RegCloseKey(hkey);
        if err != 0 {
            return None;
        }
        let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Some(from_wide(&units))
    }
}

fn query_run_value() -> Option<String> {
    query_run_value_named(RUN_VALUE).or_else(|| query_run_value_named(RUN_VALUE_OLD))
}

pub fn is_auto_start_registered() -> bool {
    query_run_value().is_some()
}

/// 是否仍使用旧版 OneClickApps 启动项值名（需要迁移到新名）
pub fn has_legacy_auto_start_value() -> bool {
    query_run_value_named(RUN_VALUE).is_none() && query_run_value_named(RUN_VALUE_OLD).is_some()
}

pub fn is_auto_start_enabled() -> bool {
    let cmd = build_auto_start_command();
    match query_run_value() {
        Some(v) => v.trim().eq_ignore_ascii_case(&cmd),
        None => false,
    }
}

/// 删除旧版本使用的 OneClickApps 启动项值名；返回是否删除或本就不存在
pub fn remove_old_auto_start_value(hkey: HKEY) -> bool {
    unsafe {
        let old_name = wide(RUN_VALUE_OLD);
        let e = w32::RegDeleteValueW(hkey, PCWSTR(old_name.as_ptr()));
        e == 0 || e as u32 == w32::ERROR_FILE_NOT_FOUND
    }
}

pub fn try_set_auto_start(enabled: bool) -> Result<(), String> {
    unsafe {
        let key_path = wide(RUN_KEY);
        let mut hkey: HKEY = std::ptr::null_mut();
        let err = w32::RegCreateKeyExW(
            w32::HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            0,
            PCWSTR::null(),
            0,
            w32::KEY_READ | w32::KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        );
        if err != 0 {
            return Err(t("无法打开当前用户的启动项"));
        }
        let name = wide(RUN_VALUE);
        let res = if enabled {
            let cmd: Vec<u16> = build_auto_start_command().encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(cmd.as_ptr() as *const u8, cmd.len() * 2);
            let e = w32::RegSetValueExW(hkey, PCWSTR(name.as_ptr()), 0, w32::REG_SZ, bytes.as_ptr(), bytes.len() as u32);
            if e == 0 {
                // 迁移：写入新值名后清理旧版 OneClickApps 启动项
                let _ = remove_old_auto_start_value(hkey);
                Ok(())
            } else {
                Err(tf("{0}（错误码 {1}）", &[t("保存失败"), e.to_string()]))
            }
        } else {
            let e = w32::RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
            let ok_new = e == 0 || e as u32 == w32::ERROR_FILE_NOT_FOUND;
            let ok_old = remove_old_auto_start_value(hkey);
            if ok_new && ok_old { Ok(()) } else { Err(tf("{0}（错误码 {1}）", &[t("保存失败"), e.to_string()])) }
        };
        w32::RegCloseKey(hkey);
        res
    }
}

// ---------------- 快捷方式 ----------------

const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);

fn shell_link() -> Result<IShellLinkW, String> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    unsafe { CoCreateInstance::<_, IShellLinkW>(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER).map_err(|_| t("无法读取快捷方式")) }
}

pub fn resolve_shortcut(lnk_path: &str) -> Result<(String, String, String), String> {
    use windows::Win32::System::Com::{IPersistFile, STGM_READ};
    unsafe {
        let link = shell_link()?;
        let pf: IPersistFile = link.cast().map_err(|_| t("无法读取快捷方式"))?;
        let w_path = wide(lnk_path);
        if pf.Load(PCWSTR(w_path.as_ptr()), STGM_READ).is_err() {
            return Err(t("无法读取快捷方式"));
        }
        let mut buf = [0u16; 1024];
        if link.GetPath(&mut buf, std::ptr::null_mut(), 0).is_err() {
            return Err(t("无法读取快捷方式"));
        }
        let target = expand_env(&from_wide(&buf));
        if target.is_empty() {
            return Err(t("快捷方式没有指向有效的程序"));
        }
        if !target.to_lowercase().ends_with(".exe") {
            return Err(t("快捷方式指向的不是 .exe 程序，暂不支持"));
        }
        if !file_exists(&target) {
            return Err(t("快捷方式指向的程序不存在"));
        }
        let exe = full_path(&target);
        let mut abuf = [0u16; 4096];
        let args = if link.GetArguments(&mut abuf).is_ok() { from_wide(&abuf).trim().to_string() } else { String::new() };
        let mut wbuf = [0u16; 1024];
        let wd = if link.GetWorkingDirectory(&mut wbuf).is_ok() { from_wide(&wbuf).trim().to_string() } else { String::new() };
        Ok((exe, args, wd))
    }
}

pub fn create_shortcut(lnk_path: &str, target: &str, arguments: &str, workdir: &str) -> Result<(), String> {
    create_shortcut_with_show(lnk_path, target, arguments, workdir, None)
}

pub fn create_shortcut_with_show(
    lnk_path: &str,
    target: &str,
    arguments: &str,
    workdir: &str,
    show_cmd: Option<i32>,
) -> Result<(), String> {
    use windows::Win32::System::Com::IPersistFile;
    unsafe {
        let link = shell_link().map_err(|_| t("快捷方式组件不可用"))?;
        let w_target = wide(target);
        let w_args = wide(arguments);
        let w_dir = wide(workdir);
        link.SetPath(PCWSTR(w_target.as_ptr())).map_err(|e| e.to_string())?;
        if !arguments.is_empty() {
            let _ = link.SetArguments(PCWSTR(w_args.as_ptr()));
        }
        if !workdir.is_empty() {
            let _ = link.SetWorkingDirectory(PCWSTR(w_dir.as_ptr()));
        }
        if let Some(cmd) = show_cmd {
            let _ = link.SetShowCmd(windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD(cmd));
        }
        let pf: IPersistFile = link.cast().map_err(|e| e.to_string())?;
        let w_lnk = wide(lnk_path);
        pf.Save(PCWSTR(w_lnk.as_ptr()), true).map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn clean_shortcut_name(name: &str) -> String {
    let suffixes = [" - 快捷方式", " - Shortcut", " 快捷方式"];
    for s in suffixes {
        if name.to_lowercase().ends_with(&s.to_lowercase()) {
            return name[..name.len() - s.len()].trim_end().to_string();
        }
    }
    name.to_string()
}

// ---------------- 创建条目 ----------------

pub fn is_protected_executable(exe_path: &str) -> bool {
    is_protected_name(exe_path)
}

pub fn try_create_entry(file_path: &str, existing: &[AppEntry]) -> Result<AppEntry, String> {
    if file_path.trim().is_empty() {
        return Err(t("无效的文件"));
    }
    let full = full_path(file_path.trim().trim_matches('"'));
    if full.is_empty() {
        return Err(t("无效的文件路径"));
    }
    if dir_exists(&full) {
        return Err(t("不支持直接添加文件夹"));
    }
    if !file_exists(&full) {
        return Err(format!("{}{}", t("文件不存在："), full));
    }
    let ext = extension_lower(&full);
    let mut arguments = String::new();
    let mut working_dir;
    let mut shortcut_path = String::new();
    let (exe_path, name);
    if ext == "exe" {
        exe_path = full.clone();
        name = file_stem(&full);
        working_dir = parent_dir(&full);
    } else if ext == "lnk" {
        let (exe, args, wd) = resolve_shortcut(&full)?;
        exe_path = exe;
        arguments = args;
        working_dir = wd;
        name = clean_shortcut_name(&file_stem(&full));
        shortcut_path = full.clone();
        if working_dir.is_empty() || !dir_exists(&working_dir) {
            working_dir = parent_dir(&exe_path);
        }
    } else {
        return Err(t("只支持 .exe 程序和 .lnk 快捷方式"));
    }
    if is_protected_executable(&exe_path) {
        return Err(t("为保护系统安全，不能添加系统关键进程"));
    }
    let self_exe = current_exe_path();
    if !self_exe.is_empty() && paths_equal(&self_exe, &exe_path) {
        return Err(t("不能添加本工具自身"));
    }
    for e in existing {
        if paths_equal(&e.executable_path, &exe_path) {
            return Err(tf("“{0}”已经在列表中", std::slice::from_ref(&e.name)));
        }
    }
    Ok(AppEntry {
        id: guid_new(),
        name,
        executable_path: exe_path,
        arguments,
        working_directory: working_dir,
        shortcut_path,
        silent_launch: false,
        tray_on_silent: false,
        is_game: false,
        auto_restart: false,
    })
}

// ---------------- 图标 ----------------

pub fn load_executable_hicon_sized(exe_path: &str, size: i32) -> Option<HICON> {
    if exe_path.is_empty() || !file_exists(exe_path) {
        return None;
    }
    unsafe {
        let w = wide(exe_path);
        let mut hicon = HICON::default();
        let mut id: u32 = 0;
        let count = w32::PrivateExtractIconsW(PCWSTR(w.as_ptr()), 0, size, size, &mut hicon, &mut id, 1, 0);
        if count != 0 && count != u32::MAX && !hicon.0.is_null() {
            return Some(hicon);
        }
        // 退回资源管理器式关联图标
        let mut sfi = SHFILEINFOW::default();
        let r = w32::SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            0,
            &mut sfi,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            0x100, // SHGFI_ICON | SHGFI_LARGEICON
        );
        if r != 0 && !sfi.hIcon.0.is_null() {
            return Some(sfi.hIcon);
        }
    }
    None
}

pub fn load_executable_hicon(exe_path: &str) -> Option<HICON> {
    load_executable_hicon_sized(exe_path, 64)
}

pub fn destroy_icon(icon: HICON) {
    unsafe {
        w32::DestroyIcon(icon);
    }
}

// ---------------- 版本信息与游戏扫描 ----------------

fn version_strings(exe_path: &str) -> (String, String, String) {
    unsafe {
        let w = wide(exe_path);
        let mut handle: u32 = 0;
        let size = w32::GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), &mut handle);
        if size == 0 {
            return (String::new(), String::new(), String::new());
        }
        let mut data = vec![0u8; size as usize];
        if w32::GetFileVersionInfoW(PCWSTR(w.as_ptr()), 0, size, data.as_mut_ptr() as *mut core::ffi::c_void) == 0 {
            return (String::new(), String::new(), String::new());
        }
        // 查询 Translation 表
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let mut lang = 0x0409u16;
        let mut cp = 0x04B0u16;
        let trans_key: Vec<u16> = "\\VarFileInfo\\Translation".encode_utf16().chain(std::iter::once(0)).collect();
        if w32::VerQueryValueW(data.as_ptr() as *const core::ffi::c_void, PCWSTR(trans_key.as_ptr()), &mut ptr, &mut len) != 0
            && len >= 4
            && !ptr.is_null()
        {
            let vals = std::slice::from_raw_parts(ptr as *const u16, 2);
            lang = vals[0];
            cp = vals[1];
        }
        let query = |key: &str| -> String {
            let full = format!("\\StringFileInfo\\{:04x}{:04x}\\{}", lang, cp, key);
            let wkey: Vec<u16> = full.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut l: u32 = 0;
            if w32::VerQueryValueW(data.as_ptr() as *const core::ffi::c_void, PCWSTR(wkey.as_ptr()), &mut p, &mut l) != 0 && !p.is_null() && l > 0 {
                from_wide_ptr(p as *const u16)
            } else {
                String::new()
            }
        };
        (query("FileDescription"), query("ProductName"), query("OriginalFilename"))
    }
}

fn is_excluded_non_game_name(lower: &str) -> bool {
    if lower.is_empty() {
        return false;
    }
    const EXACT: &[&str] = &[
        "7z", "7za", "7zfm", "ffmpeg", "ffplay", "ffprobe", "dxdiag", "vulkaninfo", "glview", "createdump",
        "dotnet", "steam", "steamwebhelper", "gameoverlayui", "steamerrorreporter", "steamservice",
        "steamtours", "msiexec", "vcredist", "dxsetup", "setup", "install",
    ];
    if EXACT.contains(&lower) {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "unins", "uninstall", "setup", "install", "vcredist", "dxsetup", "dxwebsetup", "dotnet", "directx",
        "redist", "prereq", "ue4prereq", "ueprereq", "unitycrashhandler", "crashreport", "crashhandler",
        "crashsender", "bugreport", "xnafx", "instmsi", "msiexec", "eac_", "easyanticheat", "beservice",
        "beclient", "cefsharp", "nwjs", "qtwebengine", "ucrtbase", "vc_redist", "windowsdesktop-runtime",
    ];
    for p in PREFIXES {
        if lower.starts_with(p) {
            return true;
        }
    }
    const CONTAINS: &[&str] = &[
        "updater", "update", "uninstall", "install", "setup", "installer", "installshield", "redistributable",
        "prerequisite", "crashhandler", "crashreport", "crashsender", "bugreport", "webhelper", "easyanticheat",
        "battleye", "eaclauncher", "vcredist", "dxsetup", "dxwebsetup", "prereq", "_setup", "setup_", "unins",
    ];
    for c in CONTAINS {
        if lower.contains(c) {
            return true;
        }
    }
    false
}

pub fn is_likely_game_program(exe_path: &str, display_name: &str) -> bool {
    if exe_path.trim().is_empty() {
        return false;
    }
    let file_name = file_stem(exe_path);
    let name_lower = file_name.to_lowercase();
    let display_lower = display_name.to_lowercase();
    if is_excluded_non_game_name(&name_lower) || is_excluded_non_game_name(&display_lower) {
        return false;
    }
    let (desc_raw, prod_raw, orig_raw) = version_strings(exe_path);
    let description = desc_raw.to_lowercase();
    let product_name = prod_raw.to_lowercase();
    let original = orig_raw.to_lowercase();
    let meta = format!("{} {} {}", description, product_name, original);
    const BAD_META: &[&str] = &[
        "uninstall", "setup", "installer", "updater", "crash report", "crash handler", "crash sender",
        "redistributable", "prerequisite", "directx", "visual c++", "vcredist", "update service",
    ];
    for bad in BAD_META {
        if meta.contains(bad) {
            return false;
        }
    }
    let directory = parent_dir(exe_path);
    if !directory.is_empty() {
        let d = Path::new(&directory);
        if d.join("UnityPlayer.dll").is_file() || d.join("GameAssembly.dll").is_file() {
            return true;
        }
        if let Ok(rd) = fs::read_dir(d) {
            for ent in rd.flatten() {
                if ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    let n = ent.file_name().to_string_lossy().to_lowercase();
                    if n.ends_with("_data") {
                        return true;
                    }
                }
            }
        }
    }
    if name_lower.contains("-win64-shipping") || name_lower.contains("-win32-shipping") || name_lower.contains("-shipping") {
        return true;
    }
    let path_lower = exe_path.to_lowercase();
    const GAME_PATH_HINTS: &[&str] = &[
        "\\steamapps\\common\\", "\\steamapps\\workshop\\", "\\gog games\\", "\\epic games\\", "\\wegameapps\\",
        "\\wegame\\", "\\games\\", "\\game\\", "\\游戏\\",
    ];
    for hint in GAME_PATH_HINTS {
        if path_lower.contains(hint) {
            return true;
        }
    }
    if name_lower.contains("game") || name_lower.contains("游戏") || display_lower.contains("game") || display_lower.contains("游戏") {
        return true;
    }
    if !directory.is_empty() {
        if let Ok(rd) = fs::read_dir(&directory) {
            for ent in rd.flatten() {
                let fn_l = ent.file_name().to_string_lossy().to_lowercase();
                if fn_l == "data.win" || fn_l.ends_with(".rgss3a") || fn_l.ends_with(".rgss2a") || fn_l.ends_with(".rgssad") {
                    return true;
                }
            }
        }
    }
    if let Ok(md) = fs::metadata(exe_path) {
        if md.is_file() && md.len() >= 6 * 1024 * 1024 {
            return true;
        }
    }
    description.contains("game") || description.contains("游戏") || product_name.contains("game") || product_name.contains("游戏")
}

#[derive(Clone)]
pub struct ScanCandidate {
    pub source_path: String,
    pub name: String,
    pub executable_path: String,
}

#[derive(Default)]
pub struct ScanResult {
    pub candidates: Vec<ScanCandidate>,
    pub skipped_count: i32,
    pub filtered_out_count: i32,
    pub omitted_count: i32,
    pub error: Option<String>,
}


pub fn scan_programs_in_directory(directory: &str) -> ScanResult {
    let mut result = ScanResult::default();
    if directory.trim().is_empty() {
        result.error = Some(t("还没有选择游戏文件夹"));
        return result;
    }
    let root = full_path(directory.trim().trim_matches('"'));
    if root.is_empty() {
        result.error = Some(t("无效的文件夹路径"));
        return result;
    }
    if !dir_exists(&root) {
        result.error = Some(format!("{}{}", t("文件夹不存在："), root));
        return result;
    }
    let self_exe = full_path(&current_exe_path());
    let mut found: Vec<ScanCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut pending: Vec<String> = vec![root];

    while let Some(dir) = pending.pop() {
        let rd = fs::read_dir(&dir);
        if let Ok(rd) = rd {
            for ent in rd.flatten() {
                let path = ent.path();
                let is_file = ent.file_type().map(|t| t.is_file()).unwrap_or(false);
                if !is_file {
                    continue;
                }
                let file = path.to_string_lossy().to_string();
                let ext = extension_lower(&file);
                let (exe_path, name);
                if ext == "exe" {
                    exe_path = file.clone();
                    name = file_stem(&file);
                } else if ext == "lnk" {
                    match resolve_shortcut(&file) {
                        Ok((exe, _a, _w)) => {
                            exe_path = exe;
                            name = clean_shortcut_name(&file_stem(&file));
                        }
                        Err(_) => {
                            result.skipped_count += 1;
                            continue;
                        }
                    }
                } else {
                    continue;
                }
                if exe_path.is_empty() || is_protected_executable(&exe_path) {
                    result.skipped_count += 1;
                    continue;
                }
                if !self_exe.is_empty() && paths_equal(&self_exe, &exe_path) {
                    result.skipped_count += 1;
                    continue;
                }
                let key = full_path(&exe_path).trim_end_matches('\\').to_lowercase();
                if !seen.insert(key) {
                    continue;
                }
                if !is_likely_game_program(&exe_path, &name) {
                    result.filtered_out_count += 1;
                    continue;
                }
                if found.len() >= 1000 {
                    result.omitted_count += 1;
                    continue;
                }
                found.push(ScanCandidate { source_path: file, executable_path: exe_path, name });
            }
        }
        if let Ok(rd) = fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if !is_dir {
                    continue;
                }
                // 跳过符号链接/联接点
                if let Ok(md) = fs::symlink_metadata(&p) {
                    use std::os::windows::fs::MetadataExt;
                    if md.file_attributes() & 0x400 != 0 {
                        continue;
                    }
                }
                let fname = ent.file_name().to_string_lossy().to_string();
                if fname.eq_ignore_ascii_case("System Volume Information") || fname.eq_ignore_ascii_case("$RECYCLE.BIN") {
                    continue;
                }
                pending.push(p.to_string_lossy().to_string());
            }
        }
    }
    found.sort_by(|a, b| {
        let an = a.name.to_lowercase();
        let bn = b.name.to_lowercase();
        an.cmp(&bn).then_with(|| a.executable_path.to_lowercase().cmp(&b.executable_path.to_lowercase()))
    });
    result.candidates = found;
    result
}

// 供 worker 读取的进程 ID 辅助（避免未使用告警）
#[allow(dead_code)]
pub fn current_thread_id() -> u32 {
    unsafe { w32::GetCurrentThreadId() }
}