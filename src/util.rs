// 通用小工具：宽字符、路径、GUID、时间
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Storage::FileSystem::GetFullPathNameW;
use windows::core::PCWSTR;

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
            if len > 32768 {
                break;
            }
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

/// 对应 .NET 的 Path.GetFullPath：解析相对路径与 . / ..，不做符号链接解析。
pub fn full_path(p: &str) -> String {
    let trimmed = p.trim().trim_matches('"');
    if trimmed.is_empty() {
        return String::new();
    }
    let w = to_wide(trimmed);
    let mut buf = vec![0u16; 1024];
    loop {
        let n = unsafe { GetFullPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf), None) };
        if n == 0 {
            return trimmed.to_string();
        }
        let n = n as usize;
        if n < buf.len() {
            return from_wide(&buf[..n]);
        }
        buf.resize(n + 1, 0);
    }
}

pub fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn file_stem(p: &str) -> String {
    Path::new(p)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn extension_lower(p: &str) -> String {
    Path::new(p)
        .extension()
        .map(|s| s.to_string_lossy().to_string().to_lowercase())
        .unwrap_or_default()
}

pub fn parent_dir(p: &str) -> String {
    Path::new(p)
        .parent()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn path_exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).exists()
}

pub fn dir_exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).is_dir()
}

pub fn file_exists(p: &str) -> bool {
    !p.is_empty() && Path::new(p).is_file()
}

pub fn paths_equal(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let pa = full_path(a);
    let pb = full_path(b);
    let pa = pa.trim_end_matches('\\').to_lowercase();
    let pb = pb.trim_end_matches('\\').to_lowercase();
    !pa.is_empty() && pa == pb
}

static GUID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 生成 32 位十六进制 GUID 字符串（与 Guid.NewGuid().ToString("N") 的格式一致）。
pub fn guid_new() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let c = GUID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let a = {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(now);
        h.write_u64(pid);
        h.write_u64(c);
        h.finish()
    };
    let b = {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(now.rotate_left(17));
        h.write_u64(c.wrapping_mul(0x9E3779B97F4A7C15));
        h.write_u64(a);
        h.finish()
    };
    format!("{:016x}{:016x}", a, b)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 本地时间，格式 YYYY-MM-DD HH:MM:SS，用于运行日志与诊断信息
pub fn timestamp_local() -> String {
    let mut st = crate::w32::SYSTEMTIME::default();
    unsafe {
        crate::w32::GetLocalTime(&mut st);
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}