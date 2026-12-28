// 启动追踪：记录本软件拉起的进程及其 PID 创建时间，用来识别“启动器退出后由改名的主程序继续运行”、
// 关闭时整棵进程树清理，以及 PID 被系统复用时的误判。
use crate::config::{config_directory, AppEntry};
use crate::w32;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use windows::Win32::Foundation::FILETIME;

#[derive(Clone, Debug)]
struct Record {
    key: String,
    pid: u32,
    created: u64,
    exe: String,
}

pub fn entry_key(entry: &AppEntry) -> String {
    if !entry.id.trim().is_empty() {
        format!("id:{}", entry.id.trim().to_lowercase())
    } else {
        format!("path:{}", entry.executable_path.trim().to_lowercase())
    }
}

fn tracker_file() -> PathBuf {
    config_directory().join("tracked_processes.txt")
}

fn creation_time(pid: u32) -> Result<u64, u32> {
    unsafe {
        let h = w32::OpenProcess(w32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_invalid() || h == w32::INVALID_HANDLE_VALUE {
            return Err(w32::GetLastError());
        }
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = w32::GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user);
        let err = if ok == 0 { w32::GetLastError() } else { 0 };
        w32::CloseHandle(h);
        if ok == 0 {
            return Err(err);
        }
        Ok(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
    }
}

fn clean_field(s: &str) -> String {
    s.chars().filter(|c| *c != '\t' && *c != '\r' && *c != '\n').collect()
}

fn read_raw() -> Vec<Record> {
    let Ok(text) = fs::read_to_string(tracker_file()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(4, '\t');
        let (Some(key), Some(pid), Some(created), Some(exe)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        let Ok(created) = created.parse::<u64>() else { continue };
        if pid == 0 || key.is_empty() {
            continue;
        }
        out.push(Record { key: key.to_string(), pid, created, exe: exe.to_string() });
    }
    out
}

fn append_records(records: &[Record]) {
    if records.is_empty() {
        return;
    }
    let _ = fs::create_dir_all(config_directory());
    let mut text = String::new();
    for r in records {
        text.push_str(&format!("{}\t{}\t{}\t{}\n", clean_field(&r.key), r.pid, r.created, clean_field(&r.exe)));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(tracker_file()) {
        let _ = f.write_all(text.as_bytes());
    }
}

fn exe_name(pid: u32) -> String {
    match crate::core::process_image_path(pid) {
        crate::core::ImagePath::Path(p) => crate::util::file_name(&p).to_lowercase(),
        _ => String::new(),
    }
}

/// 校验记录是否仍对应同一个进程（存活且创建时间一致）。
/// 对管理员进程可能查不到创建时间，此时用“进程仍存在 + 进程名一致”保守确认。
fn record_alive(rec: &Record, snap_names: &HashMap<u32, String>) -> bool {
    let Some(snap_name) = snap_names.get(&rec.pid) else {
        return false;
    };
    let snap_name_low = snap_name.to_lowercase();
    match creation_time(rec.pid) {
        Ok(ct) => {
            if rec.created != 0 {
                ct == rec.created
            } else {
                rec.exe.is_empty() || rec.exe == snap_name_low
            }
        }
        Err(5) => {
            // 无权限查询创建时间：只有名字一致才保守视为同一进程，避免把无关 PID 当成目标
            rec.exe.is_empty() || rec.exe == snap_name_low
        }
        Err(_) => false,
    }
}

/// 读取所有仍存活的追踪记录，按条目 key 分组。
pub fn load_live_map() -> HashMap<String, Vec<u32>> {
    let raw = read_raw();
    if raw.is_empty() {
        return HashMap::new();
    }
    let snap = crate::core::process_snapshot();
    let snap_names: HashMap<u32, String> = snap.iter().map(|p| (p.pid, p.exe.clone())).collect();
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    for rec in raw {
        if !record_alive(&rec, &snap_names) {
            continue;
        }
        let list = out.entry(rec.key).or_default();
        if !list.contains(&rec.pid) {
            list.push(rec.pid);
        }
    }
    out
}

pub fn live_pids_for_key(key: &str) -> Vec<u32> {
    let raw = read_raw();
    if raw.is_empty() {
        return Vec::new();
    }
    let snap = crate::core::process_snapshot();
    let snap_names: HashMap<u32, String> = snap.iter().map(|p| (p.pid, p.exe.clone())).collect();
    let mut out = Vec::new();
    for rec in raw {
        if rec.key != key || !record_alive(&rec, &snap_names) {
            continue;
        }
        if !out.contains(&rec.pid) {
            out.push(rec.pid);
        }
    }
    out
}

/// 记录一个由本软件拉起的进程（若已记录则跳过）。
pub fn record_pid(key: &str, pid: u32) {
    if pid == 0 || pid == crate::core::self_pid() {
        return;
    }
    let created = creation_time(pid).unwrap_or(0);
    let exe = exe_name(pid);
    if created == 0 && exe.is_empty() {
        return;
    }
    let raw = read_raw();
    if raw.iter().any(|r| r.key == key && r.pid == pid && (r.created == created || created == 0)) {
        return;
    }
    append_records(&[Record { key: key.to_string(), pid, created, exe }]);
}

/// 记录 roots 及当前快照中它们的全部子孙进程。
pub fn record_tree(key: &str, roots: &[u32]) {
    if roots.is_empty() {
        return;
    }
    let mut pids: Vec<u32> = roots.to_vec();
    pids.extend(crate::core::find_descendant_pids(roots));
    let mut known: HashSet<u32> = raw_existing_pids(key);
    let me = crate::core::self_pid();
    let mut new_records = Vec::new();
    for pid in pids {
        if pid == 0 || pid == me || known.contains(&pid) {
            continue;
        }
        let created = creation_time(pid).unwrap_or(0);
        let exe = exe_name(pid);
        if created == 0 && exe.is_empty() {
            continue;
        }
        known.insert(pid);
        new_records.push(Record { key: key.to_string(), pid, created, exe });
    }
    append_records(&new_records);
}

fn raw_existing_pids(key: &str) -> HashSet<u32> {
    read_raw().into_iter().filter(|r| r.key == key).map(|r| r.pid).collect()
}

/// 关闭成功后清除该条目的追踪记录。
pub fn clear_key(key: &str) {
    let raw = read_raw();
    if raw.is_empty() {
        return;
    }
    let mut text = String::new();
    for r in raw {
        if r.key == key {
            continue;
        }
        text.push_str(&format!("{}\t{}\t{}\t{}\n", clean_field(&r.key), r.pid, r.created, clean_field(&r.exe)));
    }
    let path = tracker_file();
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text.as_bytes()).is_ok() {
        let _ = fs::rename(tmp, path);
    }
}

