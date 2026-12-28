// 检查 GitHub Releases 最新版本（使用系统自带 WinHTTP，不引入额外依赖）
use crate::l10n::t;
use std::ffi::c_void;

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
    let latest = normalize_version(&tag);
    Ok(UpdateInfo { version: latest, url })
}

pub fn releases_page() -> &'static str {
    RELEASES_PAGE
}