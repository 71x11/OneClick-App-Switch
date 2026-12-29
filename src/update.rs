// 检查 GitHub Releases 最新版本（使用系统自带 WinHTTP，不引入额外依赖）
#![allow(clippy::upper_case_acronyms)]
use crate::l10n::{t, tf};
use std::ffi::c_void;
use std::path::{Path, PathBuf};

const REPO_API_LATEST: &str = "https://api.github.com/repos/Allezs/OneClick-App-Switch/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/Allezs/OneClick-App-Switch/releases";
const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/Allezs/OneClick-App-Switch/releases/latest";

type HINTERNET = *mut c_void;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(agent: *const u16, access_type: u32, proxy: *const u16, proxy_bypass: *const u16, flags: u32) -> HINTERNET;
    fn WinHttpConnect(session: HINTERNET, server: *const u16, port: u16, reserved: u32) -> HINTERNET;
    fn WinHttpOpenRequest(
        connect: HINTERNET,
        verb: *const u16,
        object: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> HINTERNET;
    fn WinHttpSetTimeouts(handle: HINTERNET, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
    fn WinHttpSendRequest(
        request: HINTERNET,
        headers: *const u16,
        headers_len: u32,
        optional: *mut c_void,
        optional_len: u32,
        total_len: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: HINTERNET, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        request: HINTERNET,
        info_level: u32,
        name: *const u16,
        buffer: *mut c_void,
        buffer_len: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpQueryDataAvailable(request: HINTERNET, available: *mut u32) -> i32;
    fn WinHttpReadData(request: HINTERNET, buffer: *mut c_void, to_read: u32, read: *mut u32) -> i32;
    fn WinHttpSetOption(handle: HINTERNET, option: u32, buffer: *const c_void, buffer_len: u32) -> i32;
    fn WinHttpCloseHandle(handle: HINTERNET) -> i32;
}

struct InetHandle(HINTERNET);
impl Drop for InetHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[derive(Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    /// 发布附件中首选安装包（.exe）的直接下载地址
    pub download_url: Option<String>,
    /// 附件文件名
    pub asset_name: Option<String>,
    /// 附件大小（字节）
    pub asset_size: Option<u64>,
}

fn json_string_field(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let mut pos = body.find(&needle)? + needle.len();
    let bytes = body.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() || bytes[pos] != b':' {
        return None;
    }
    pos += 1;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() || bytes[pos] != b'"' {
        return None;
    }
    pos += 1;
    let mut out = String::new();
    let mut chars = body[pos..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '/' => out.push('/'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'u' => {
                            let hex: String = chars.by_ref().take(4).collect();
                            if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                        }
                        other => out.push(other),
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn normalize_version(v: &str) -> String {
    v.trim().trim_start_matches(['v', 'V']).to_string()
}

/// 解析 GitHub Release 的 assets 数组：提取每个附件的 name、browser_download_url 与 size
fn parse_assets(body: &str) -> Vec<(String, String, Option<u64>)> {
    let mut out: Vec<(String, String, Option<u64>)> = Vec::new();
    let mut search = 0usize;
    while let Some(rel) = body[search..].find("\"browser_download_url\"") {
        let abs = search + rel;
        let after_key = abs + "\"browser_download_url\"".len();
        let Some(colon_rel) = body[after_key..].find(':') else { break };
        let value_start = after_key + colon_rel + 1;
        let Some(url) = json_string_value_at(body, value_start) else {
            search = after_key;
            continue;
        };
        if url.trim().is_empty() {
            search = after_key;
            continue;
        }
        // 在当前附件对象范围内向前查找 name / size（避免误取到前一个附件）
        let obj_start = body[..abs].rfind("\"name\"").unwrap_or(0);
        let name = json_string_field(&body[obj_start..abs], "name").unwrap_or_default();
        let size = json_number_field(&body[obj_start..abs], "size");
        out.push((name, url, size));
        search = abs + "\"browser_download_url\"".len();
    }
    out
}

fn json_string_value_at(body: &str, mut pos: usize) -> Option<String> {
    let bytes = body.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() || bytes[pos] != b'"' {
        return None;
    }
    pos += 1;
    let mut out = String::new();
    let mut chars = body[pos..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '/' => out.push('/'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'u' => {
                            let hex: String = chars.by_ref().take(4).collect();
                            if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                        }
                        other => out.push(other),
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn json_number_field(body: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{}\"", key);
    let start = body.find(&needle)? + needle.len();
    let bytes = body.as_bytes();
    let mut pos = start;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() || bytes[pos] != b':' {
        return None;
    }
    pos += 1;
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    let num_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos == num_start {
        return None;
    }
    body[num_start..pos].parse::<u64>().ok()
}

/// 判断 latest 是否比 current 新（按数字段比较，忽略前缀 v）
pub fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        normalize_version(s)
            .split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let a = parse(latest);
    let b = parse(current);
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn http_get(host: &str, path: &str) -> Result<(u32, String), String> {
    let agent = wide(&format!("OneClickAppSwitch/{}", current_version()));
    let session = InetHandle(unsafe { WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0) });
    if session.0.is_null() {
        return Err(t("无法初始化网络连接"));
    }
    unsafe {
        WinHttpSetTimeouts(session.0, 5000, 8000, 8000, 10000);
    }
    let w_host = wide(host);
    let connect = InetHandle(unsafe { WinHttpConnect(session.0, w_host.as_ptr(), 443, 0) });
    if connect.0.is_null() {
        return Err(t("无法连接到 GitHub"));
    }
    let w_verb = wide("GET");
    let w_path = wide(path);
    // WINHTTP_FLAG_SECURE = 0x00800000
    let request = InetHandle(unsafe { WinHttpOpenRequest(connect.0, w_verb.as_ptr(), w_path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0x0080_0000) });
    if request.0.is_null() {
        return Err(t("无法创建网络请求"));
    }
    let headers = format!(
        "Accept: application/vnd.github+json\r\nUser-Agent: OneClickAppSwitch/{}\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
        current_version()
    );
    let w_headers = wide(&headers);
    let send_ok = unsafe { WinHttpSendRequest(request.0, w_headers.as_ptr(), headers.len() as u32, std::ptr::null_mut(), 0, 0, 0) };
    if send_ok == 0 {
        return Err(t("网络请求发送失败"));
    }
    let recv_ok = unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) };
    if recv_ok == 0 {
        return Err(t("等待 GitHub 响应超时或失败"));
    }
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        );
    }
    let mut body = Vec::<u8>::new();
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) } == 0 {
            break;
        }
        if avail == 0 {
            break;
        }
        let mut buf = vec![0u8; avail.min(64 * 1024) as usize];
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read) } == 0 {
            break;
        }
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buf[..read as usize]);
        if body.len() > 1024 * 1024 {
            break;
        }
    }
    Ok((status, String::from_utf8_lossy(&body).to_string()))
}

/// 返回 GitHub 上最新 Release 的版本号与页面地址（无论比本地新、相同还是比本地旧）
pub fn check_latest() -> Result<UpdateInfo, String> {
    let (status, body) = http_get(API_HOST, API_PATH)?;
    if status == 404 {
        return Err(t("仓库还没有发布 Release 版本"));
    }
    if status == 403 {
        return Err(t("GitHub API 访问受限，请稍后再试"));
    }
    if status != 200 {
        return Err(format!("GitHub 返回状态码 {}", status));
    }
    let tag = json_string_field(&body, "tag_name").unwrap_or_default();
    let url = json_string_field(&body, "html_url").filter(|u| !u.trim().is_empty()).unwrap_or_else(|| RELEASES_PAGE.to_string());
    if tag.trim().is_empty() {
        return Err(t("未能解析最新版本信息"));
    }
    let assets = parse_assets(&body);
    // 只直接下载 .exe 安装包；多个 .exe 时选择与本地当前程序文件名匹配度最高的附件
    let local_name = local_exe_filename();
    let chosen = choose_download_asset(&assets, &local_name);
    let (download_url, asset_name, asset_size) = match chosen {
        Some((name, dl, size)) => (
            Some(dl.clone()),
            if name.trim().is_empty() { None } else { Some(name.clone()) },
            *size,
        ),
        None => (None, None, None),
    };
    let latest = normalize_version(&tag);
    Ok(UpdateInfo { version: latest, url, download_url, asset_name, asset_size })
}

fn local_exe_filename() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "OneClick App Switch.exe".to_string())
}

fn normalize_filename(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn edit_distance_chars(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// 计算 Release 附件文件名与本地旧版本 exe 文件名的匹配度（0～10000，越高越像）。
fn filename_match_score(asset_name: &str, local_name: &str) -> u32 {
    let a = asset_name.trim().to_lowercase();
    let b = local_name.trim().to_lowercase();
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    if a == b {
        return 10000;
    }
    let an = normalize_filename(&a);
    let bn = normalize_filename(&b);
    if an.is_empty() || bn.is_empty() {
        return 0;
    }
    if an == bn {
        return 9000;
    }
    let a_stem = normalize_filename(a.strip_suffix(".exe").unwrap_or(&a));
    let b_stem = normalize_filename(b.strip_suffix(".exe").unwrap_or(&b));
    if !a_stem.is_empty() && a_stem == b_stem {
        return 8800;
    }
    if !a_stem.is_empty() && !b_stem.is_empty() && (a_stem.contains(&b_stem) || b_stem.contains(&a_stem)) {
        return 8200;
    }
    let ac: Vec<char> = an.chars().collect();
    let bc: Vec<char> = bn.chars().collect();
    let max_len = ac.len().max(bc.len());
    if max_len == 0 {
        return 0;
    }
    let dist = edit_distance_chars(&ac, &bc);
    ((max_len.saturating_sub(dist) as u64 * 8000 / max_len as u64) as u32).min(8000)
}

type ReleaseAsset = (String, String, Option<u64>);

/// 从 Release 附件中挑选要直接下载的安装包：仅考虑 .exe，并按与本地旧版本文件名的匹配度从高到低选。
fn choose_download_asset<'a>(assets: &'a [ReleaseAsset], local_name: &str) -> Option<&'a ReleaseAsset> {
    let mut best: Option<(&'a ReleaseAsset, u32)> = None;
    for asset in assets {
        let (name, url, _) = asset;
        if !name.trim().to_ascii_lowercase().ends_with(".exe") || url.trim().is_empty() {
            continue;
        }
        let score = filename_match_score(name, local_name);
        if best.map(|(_, s)| score > s).unwrap_or(true) {
            best = Some((asset, score));
        }
    }
    best.map(|(a, _)| a)
}

pub fn releases_page() -> &'static str {
    RELEASES_PAGE
}

/// 校验下载好的新版程序并启动独立的更新助手进程：
/// 助手会在当前进程退出后把新版程序替换到当前 exe 路径并重新启动。
pub fn start_install(downloaded: &Path) -> Result<(), String> {
    if !downloaded.is_file() {
        return Err(t("下载的更新文件不存在，请重新下载").to_string());
    }
    let data = std::fs::read(downloaded).map_err(|e| format!("{}{}", t("无法读取更新文件："), e))?;
    if data.len() < 1024 || &data[..2] != b"MZ" {
        return Err(t("更新文件无效，请重新下载").to_string());
    }
    let current = std::env::current_exe().map_err(|e| format!("{}{}", t("无法确定当前程序位置："), e))?;
    let cur_cmp = current.to_string_lossy().replace('/', "\\").to_lowercase();
    let dl_cmp = downloaded.to_string_lossy().replace('/', "\\").to_lowercase();
    if cur_cmp == dl_cmp {
        return Err(t("下载的更新文件与当前程序路径相同，无法替换").to_string());
    }
    let helper = std::env::temp_dir().join(format!("OneClickAppSwitchUpdater_{}.exe", std::process::id()));
    if helper.exists() {
        let _ = std::fs::remove_file(&helper);
    }
    let cur_bytes = std::fs::read(&current).map_err(|e| format!("{}{}", t("无法读取当前程序："), e))?;
    std::fs::write(&helper, &cur_bytes).map_err(|e| format!("{}{}", t("无法创建临时更新文件："), e))?;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let spawned = std::process::Command::new(&helper)
        .arg("--apply-update")
        .arg(current.as_os_str())
        .arg(downloaded.as_os_str())
        .arg(std::process::id().to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    match spawned {
        Ok(_) => {
            crate::diag::log(&format!("自动安装更新：已启动更新助手，准备替换 {}", current.display()));
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&helper);
            Err(format!("{}{}", t("无法启动更新助手："), e))
        }
    }
}

/// 更新助手入口（通过 --apply-update 由新启动的临时副本调用）：
/// 等待旧进程退出 → 替换目标 exe → 删除下载的安装包 → 启动新版程序。
pub fn run_apply_update(target: &str, downloaded: &str, pid: u32) {
    let target_path = PathBuf::from(target);
    let downloaded_path = PathBuf::from(downloaded);
    if let Err(e) = apply_update_helper(&target_path, &downloaded_path, pid) {
        let text = tf("自动安装更新失败：\n{0}", &[e]);
        let cap = t("自动安装更新失败");
        let wt = crate::util::to_wide(&text);
        let wc = crate::util::to_wide(&cap);
        unsafe {
            crate::w32::MessageBoxW(
                windows::Win32::Foundation::HWND(std::ptr::null_mut()),
                windows::core::PCWSTR(wt.as_ptr()),
                windows::core::PCWSTR(wc.as_ptr()),
                crate::w32::MB_OK | crate::w32::MB_ICONERROR | crate::w32::MB_TOPMOST,
            );
        }
        // 失败时重新打开原程序（若已完成替换则是新版），避免更新失败后程序直接消失
        if target_path.is_file() {
            let mut cmd = std::process::Command::new(&target_path);
            cmd.arg("--show");
            if let Some(parent) = target_path.parent() {
                cmd.current_dir(parent);
            }
            let _ = cmd.spawn();
        }
    }
    schedule_helper_cleanup();
}

fn apply_update_helper(target: &Path, downloaded: &Path, pid: u32) -> Result<(), String> {
    // 1. 等待旧进程退出（最多 15 秒）
    if pid != 0 {
        unsafe {
            let h = crate::w32::OpenProcess(0x0010_0000 /* SYNCHRONIZE */, 0, pid);
            if !h.0.is_null() {
                let r = crate::w32::WaitForSingleObject(h, 15000);
                let _ = crate::w32::CloseHandle(h);
                if r != 0 {
                    return Err(t("当前程序未能正常退出，请手动关闭后重试").to_string());
                }
            }
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    if !downloaded.is_file() {
        return Err(t("下载的更新文件不存在，请重新下载").to_string());
    }
    let data = std::fs::read(downloaded).map_err(|e| format!("{}{}", t("无法读取更新文件："), e))?;
    if data.len() < 1024 || &data[..2] != b"MZ" {
        return Err(t("更新文件无效，请重新下载").to_string());
    }
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| t("无法确定当前程序位置").to_string())?;
    let file_name = target.file_name().and_then(|s| s.to_str()).unwrap_or("OneClick App Switch.exe");
    let tmp = parent.join(format!("{}.new", file_name));
    if let Ok(meta) = std::fs::metadata(target) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(target, perms);
        }
    }
    let mut last_err = String::new();
    let mut replaced = false;
    for attempt in 0..40 {
        if let Err(e) = std::fs::write(&tmp, &data) {
            last_err = e.to_string();
        } else {
            match std::fs::rename(&tmp, target) {
                Ok(()) => {
                    replaced = true;
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        if attempt < 39 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    if !replaced {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}{}", t("替换程序文件失败："), last_err));
    }
    let _ = std::fs::remove_file(&tmp);
    // 清理 Downloads 里的安装包副本（不删除目标程序自身）
    if downloaded != target {
        let _ = std::fs::remove_file(downloaded);
    }
    // 启动替换后的新版程序
    let mut cmd = std::process::Command::new(target);
    if let Some(p) = target.parent() {
        cmd.current_dir(p);
    }
    cmd.spawn().map_err(|e| format!("{}{}", t("更新已安装，但启动新版程序失败："), e))?;
    Ok(())
}

fn schedule_helper_cleanup() {
    let Ok(me) = std::env::current_exe() else { return };
    let name = me.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if !name.starts_with("OneClickAppSwitchUpdater_") {
        return;
    }
    use std::os::windows::process::CommandExt;
    let line = format!("/C ping -n 4 127.0.0.1 >nul & del /f /q \"{}\"", me.display());
    let _ = std::process::Command::new("cmd")
        .raw_arg(&line)
        .creation_flags(0x0800_0000)
        .spawn();
}

fn split_url(url: &str) -> Option<(&str, &str, bool)> {
    let (rest, secure) = if let Some(r) = url.strip_prefix("https://") {
        (r, true)
    } else {
        let r = url.strip_prefix("http://")?;
        (r, false)
    };
    let (host_port, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host = host_port.split(':').next().unwrap_or(host_port);
    if host.is_empty() {
        return None;
    }
    Some((host, path, secure))
}

/// 下载文件到指定路径（支持 HTTPS / HTTP，自动跟随重定向）。
/// progress 回调参数为（已下载字节数，总字节数）。
pub fn download_file(
    url: &str,
    dest: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::Ordering;
    let Some((host, path, secure)) = split_url(url) else {
        return Err(t("下载链接无效"));
    };
    let agent = wide(&format!("OneClickAppSwitch/{}", current_version()));
    let session = InetHandle(unsafe { WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0) });
    if session.0.is_null() {
        return Err(t("无法初始化网络连接"));
    }
    unsafe {
        WinHttpSetTimeouts(session.0, 8000, 10000, 10000, 20000);
    }
    let w_host = wide(host);
    let connect = InetHandle(unsafe { WinHttpConnect(session.0, w_host.as_ptr(), if secure { 443 } else { 80 }, 0) });
    if connect.0.is_null() {
        return Err(t("无法连接到下载服务器"));
    }
    let w_verb = wide("GET");
    let w_path = wide(path);
    let flags = if secure { 0x0080_0000 } else { 0 };
    let request = InetHandle(unsafe { WinHttpOpenRequest(connect.0, w_verb.as_ptr(), w_path.as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), flags) });
    if request.0.is_null() {
        return Err(t("无法创建网络请求"));
    }
    // 允许自动跟随 GitHub Release 的重定向（302 → objects.githubusercontent.com）
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    let policy: u32 = 2; // WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS
    unsafe {
        WinHttpSetOption(request.0, WINHTTP_OPTION_REDIRECT_POLICY, &policy as *const u32 as *const c_void, 4);
    }
    let headers = format!("User-Agent: OneClickAppSwitch/{}\r\nAccept: */*\r\n", current_version());
    let w_headers = wide(&headers);
    let send_ok = unsafe { WinHttpSendRequest(request.0, w_headers.as_ptr(), headers.len() as u32, std::ptr::null_mut(), 0, 0, 0) };
    if send_ok == 0 {
        return Err(t("下载请求失败"));
    }
    let recv_ok = unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) };
    if recv_ok == 0 {
        return Err(t("等待下载服务器响应超时或失败"));
    }
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
        );
    }
    if status != 200 && status != 206 {
        return Err(format!("{} {}", t("下载失败，服务器返回状态码"), status));
    }
    // 优先用响应头 Content-Length 作为总大小
    let mut total: Option<u64> = None;
    const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    let mut clen: u32 = 0;
    let mut clen_len = std::mem::size_of::<u32>() as u32;
    let got_len = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut clen as *mut u32 as *mut c_void,
            &mut clen_len,
            std::ptr::null_mut(),
        )
    };
    if got_len != 0 && clen > 0 {
        total = Some(clen as u64);
    }
    let mut file = std::fs::File::create(dest).map_err(|_| t("无法创建下载文件"))?;
    let mut progress = progress;
    progress(0, total);
    let mut downloaded: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(t("下载已取消"));
        }
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) } == 0 {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(t("下载被中断"));
        }
        if avail == 0 {
            break;
        }
        let mut buf = vec![0u8; avail.min(64 * 1024) as usize];
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut read) } == 0 {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(t("下载被中断"));
        }
        if read == 0 {
            break;
        }
        file.write_all(&buf[..read as usize]).map_err(|_| t("写入下载文件失败"))?;
        downloaded += read as u64;
        progress(downloaded, total);
    }
    if let Some(total_bytes) = total {
        if downloaded < total_bytes {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(t("下载被中断"));
        }
    }
    file.flush().map_err(|_| t("写入下载文件失败"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_release_assets_and_sizes() {
        let body = r#"{
            "tag_name": "v1.1.5",
            "html_url": "https://github.com/Allezs/OneClick-App-Switch/releases/tag/v1.1.5",
            "assets": [
                {
                    "url": "https://api.github.com/repos/Allezs/OneClick-App-Switch/releases/assets/1",
                    "name": "checksums.txt",
                    "size": 128,
                    "uploader": { "login": "Allezs", "id": 1, "type": "User" },
                    "browser_download_url": "https://github.com/Allezs/OneClick-App-Switch/releases/download/v1.1.5/checksums.txt"
                },
                {
                    "url": "https://api.github.com/repos/Allezs/OneClick-App-Switch/releases/assets/2",
                    "name": "OneClick.App.Switch.exe",
                    "size": 2737664,
                    "uploader": { "login": "Allezs", "id": 1, "type": "User" },
                    "browser_download_url": "https://github.com/Allezs/OneClick-App-Switch/releases/download/v1.1.5/OneClick.App.Switch.exe"
                }
            ]
        }"#;
        let assets = parse_assets(body);
        assert_eq!(assets.len(), 2);
        assert_eq!(assets[0].0, "checksums.txt");
        assert_eq!(assets[0].2, Some(128));
        assert_eq!(assets[1].0, "OneClick.App.Switch.exe");
        assert_eq!(assets[1].2, Some(2737664));
        assert!(assets[1].1.ends_with("OneClick.App.Switch.exe"));
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("1.2.0", "1.1.6"));
        assert!(!is_newer("1.1.5", "1.2.0"));
        assert!(!is_newer("1.2.0", "1.2.0"));
        assert!(is_newer("v1.10.0", "1.9.9"));
    }

    fn test_asset(name: &str) -> ReleaseAsset {
        (name.to_string(), format!("https://example.invalid/{name}"), Some(1024))
    }

    #[test]
    fn picks_exe_asset_closest_to_local_exe_filename() {
        let assets = vec![
            test_asset("checksums.txt"),
            test_asset("OtherTool.exe"),
            test_asset("OneClick.App.Switch.Setup.exe"),
            test_asset("OneClick.App.Switch.exe"),
        ];
        let chosen = choose_download_asset(&assets, "OneClick App Switch.exe").expect("asset");
        assert_eq!(chosen.0, "OneClick.App.Switch.exe");
        assert!(filename_match_score("OneClick.App.Switch.exe", "OneClick App Switch.exe") > filename_match_score("OtherTool.exe", "OneClick App Switch.exe"));
    }

    #[test]
    fn exact_filename_match_wins_regardless_of_order() {
        let assets = vec![test_asset("OneClick.App.Switch.exe"), test_asset("OneClick App Switch.exe")];
        let chosen = choose_download_asset(&assets, "OneClick App Switch.exe").expect("asset");
        assert_eq!(chosen.0, "OneClick App Switch.exe");
    }

    #[test]
    fn no_exe_asset_means_no_direct_download() {
        let assets = vec![test_asset("checksums.txt"), test_asset("readme.pdf")];
        assert!(choose_download_asset(&assets, "OneClick App Switch.exe").is_none());
    }
}