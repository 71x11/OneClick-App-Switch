// 启动追踪：记录本软件拉起的进程及其 PID 创建时间，用来识别“启动器退出后由改名的主程序继续运行”、
// 关闭时整棵进程树清理，以及 PID 被系统复用时的误判。
use crate::config::{config_directory, AppEntry};
use crate::w32;
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::sync::Mutex;
use std::io::Write;
use std::path::PathBuf;
use windows::Win32::Foundation::FILETIME;

// 进程追踪文件的所有读改写都经过同一把进程内互斥锁，避免 UI / 刷新 / 后台线程交叉操作
static TRACKER_LOCK: Mutex<()> = Mutex::new(());
const MAX_TRACK_RECORDS: usize = 1024;

fn lock_tracker() -> std::sync::MutexGuard<'static, ()> {
    TRACKER_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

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

fn write_records(records: &[Record]) {
    let _ = fs::create_dir_all(config_directory());
    let mut text = String::new();
    for r in records {
        text.push_str(&format!("{}\t{}\t{}\t{}\n", clean_field(&r.key), r.pid, r.created, clean_field(&r.exe)));
    }
    let path = tracker_file();
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text.as_bytes()).is_ok() {
        if fs::rename(&tmp, &path).is_ok() {
            return;
        }
        let _ = fs::remove_file(&tmp);
    }
    let _ = fs::write(&path, text.as_bytes());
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
    if crate::core::pid_exited(rec.pid) {
        return false;
    }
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

/// 读取所有仍存活的追踪记录，按条目 key 分组；同时顺手清理死进程记录，防止文件只增不减。
pub fn load_live_map() -> HashMap<String, Vec<u32>> {
    let snap = crate::core::process_snapshot();
    let snap_names: HashMap<u32, String> = snap.iter().map(|p| (p.pid, p.exe.clone())).collect();
    let _guard = lock_tracker();
    let raw = read_raw();
    if raw.is_empty() {
        return HashMap::new();
    }
    let total = raw.len();
    let mut alive_records: Vec<Record> = Vec::with_capacity(total);
    let mut out: HashMap<String, Vec<u32>> = HashMap::new();
    let mut seen: HashSet<(String, u32)> = HashSet::new();
    for rec in raw {
        if !record_alive(&rec, &snap_names) {
            continue;
        }
        if seen.insert((rec.key.clone(), rec.pid)) {
            let list = out.entry(rec.key.clone()).or_default();
            list.push(rec.pid);
        }
        alive_records.push(rec);
    }
    if alive_records.len() != total || total > MAX_TRACK_RECORDS {
        write_records(&alive_records);
    }
    out
}

pub fn live_pids_for_key(key: &str) -> Vec<u32> {
    load_live_map().get(key).cloned().unwrap_or_default()
}

/// 批量记录由本软件拉起的进程（若已记录则跳过），一次文件读写完成多个 PID。
/// 查询进程创建时间（FILETIME 100ns）；无法查询时返回 0。
pub fn creation_time_of(pid: u32) -> u64 {
    creation_time(pid).unwrap_or(0)
}

pub fn record_pids(key: &str, pids: &[u32]) {    let me = crate::core::self_pid();
    let mut candidates = Vec::new();
    for &pid in pids {
        if pid == 0 || pid == me {
            continue;
        }
        let created = creation_time(pid).unwrap_or(0);
        let exe = exe_name(pid);
        if created == 0 && exe.is_empty() {
            continue;
        }
        candidates.push(Record { key: key.to_string(), pid, created, exe });
    }
    if candidates.is_empty() {
        return;
    }
    let _guard = lock_tracker();
    let raw = read_raw();
    let mut add = Vec::new();
    for rec in candidates {
        let dup = raw.iter().chain(add.iter()).any(|r| r.key == rec.key && r.pid == rec.pid && (r.created == rec.created || rec.created == 0));
        if !dup {
            add.push(rec);
        }
    }
    if !add.is_empty() {
        append_records(&add);
    }
}

/// 记录一个由本软件拉起的进程（若已记录则跳过）。
pub fn record_pid(key: &str, pid: u32) {
    record_pids(key, &[pid]);
}

/// 记录 roots 及当前快照中它们的全部子孙进程。
pub fn record_tree(key: &str, roots: &[u32]) {
    if roots.is_empty() {
        return;
    }
    let mut pids: Vec<u32> = roots.to_vec();
    pids.extend(crate::core::find_descendant_pids(roots));
    let me = crate::core::self_pid();
    let mut candidates = Vec::new();
    let mut seen: HashSet<u32> = HashSet::new();
    for pid in pids {
        if pid == 0 || pid == me || !seen.insert(pid) {
            continue;
        }
        let created = creation_time(pid).unwrap_or(0);
        let exe = exe_name(pid);
        if created == 0 && exe.is_empty() {
            continue;
        }
        candidates.push(Record { key: key.to_string(), pid, created, exe });
    }
    if candidates.is_empty() {
        return;
    }
    let _guard = lock_tracker();
    let raw = read_raw();
    let known: HashSet<u32> = raw.iter().filter(|r| r.key == key).map(|r| r.pid).collect();
    let add: Vec<Record> = candidates.into_iter().filter(|r| !known.contains(&r.pid)).collect();
    append_records(&add);
}

/// 关闭成功后清除该条目的追踪记录。
pub fn clear_key(key: &str) {
    let _guard = lock_tracker();
    let raw = read_raw();
    if raw.is_empty() {
        return;
    }
    let kept: Vec<Record> = raw.into_iter().filter(|r| r.key != key).collect();
    write_records(&kept);
}
