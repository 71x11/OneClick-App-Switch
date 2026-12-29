// 定时 / 触发任务：解析 tasks.txt 并在主窗口定时器中调度
use crate::config::self;
use crate::core;
use crate::{diag, w32};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq)]
pub enum TaskKind {
    Daily { hour: u16, minute: u16 },
    Every { minutes: u64 },
    When { running: bool, proc_key: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TaskAction {
    Open,
    Close,
}

#[derive(Clone, Debug)]
pub struct TaskDef {
    pub kind: TaskKind,
    pub action: TaskAction,
    pub group: Option<String>,
}

impl TaskDef {
    pub fn to_line(&self) -> String {
        let act = match self.action {
            TaskAction::Open => "open",
            TaskAction::Close => "close",
        };
        let mut s = match &self.kind {
            TaskKind::Daily { hour, minute } => format!("{:02}:{:02} {}", hour, minute, act),
            TaskKind::Every { minutes } => format!("every {} {}", minutes, act),
            TaskKind::When { running, proc_key } => format!("when {} {} {}", if *running { "running" } else { "stopped" }, proc_key, act),
        };
        if let Some(g) = &self.group {
            let g = g.trim();
            if !g.is_empty() {
                s.push(' ');
                s.push_str(g);
            }
        }
        s
    }

    pub fn kind_label(&self) -> String {
        match &self.kind {
            TaskKind::Daily { hour, minute } => format!("{} {:02}:{:02}", crate::l10n::t("每天定时"), hour, minute),
            TaskKind::Every { minutes } => crate::l10n::tf("每隔 {0} 分钟", &[minutes.to_string()]),
            TaskKind::When { running, proc_key } => {
                if *running {
                    crate::l10n::tf("当进程 {0} 启动时", std::slice::from_ref(proc_key))
                } else {
                    crate::l10n::tf("当进程 {0} 退出时", std::slice::from_ref(proc_key))
                }
            }
        }
    }

    pub fn action_label(&self) -> String {
        match self.action {
            TaskAction::Open => crate::l10n::t("启动").to_string(),
            TaskAction::Close => crate::l10n::t("关闭").to_string(),
        }
    }

    pub fn group_label(&self) -> String {
        match &self.group {
            Some(g) if !g.trim().is_empty() => {
                let k = g.trim();
                if k.eq_ignore_ascii_case("全部") || k.eq_ignore_ascii_case("all") {
                    crate::l10n::t("全部")
                } else {
                    k.to_string()
                }
            }
            _ => crate::l10n::t("当前列表").to_string(),
        }
    }
}

/// 解析单行任务文本（供调试自检做格式往返验证）
pub fn parse_one(line: &str) -> Option<TaskDef> {
    let (kind, action, group) = parse_line(line.trim())?;
    Some(TaskDef { kind, action, group })
}

/// 从 tasks.txt 读取所有合法任务及无法识别的行数
pub fn load_defs() -> (Vec<TaskDef>, usize) {
    let path = diag::tasks_file();
    let Ok(text) = std::fs::read_to_string(path) else {
        return (Vec::new(), 0);
    };
    let mut defs = Vec::new();
    let mut invalid = 0usize;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        match parse_line(trimmed) {
            Some((kind, action, group)) => defs.push(TaskDef { kind, action, group }),
            None => invalid += 1,
        }
    }
    (defs, invalid)
}

/// 把任务列表写回 tasks.txt（保留说明注释，覆盖写入）
pub fn save_defs(defs: &[TaskDef]) -> Result<(), String> {
    let path = diag::ensure_tasks_file();
    let mut out = String::from(diag::tasks_template());
    for d in defs {
        out.push_str(&d.to_line());
        out.push('\n');
    }
    std::fs::write(&path, out.as_bytes()).map_err(|e| e.to_string())
}

#[derive(Clone, Debug)]
pub struct Task {
    pub kind: TaskKind,
    pub action: TaskAction,
    pub group: Option<String>,
    pub raw: String,
    // 运行期状态
    pub last_day_key: Option<i64>,
    pub last_fired_ms: i64,
    pub last_proc_match: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct TaskFire {
    pub action: TaskAction,
    pub group: Option<String>,
    pub desc: String,
}

pub struct Engine {
    pub tasks: Vec<Task>,
    sig: Option<(u64, u64)>,
    loaded_once: bool,
    pub seen_invalid: Vec<String>,
}

impl Engine {
    pub fn new() -> Self {
        Self { tasks: Vec::new(), sig: None, loaded_once: false, seen_invalid: Vec::new() }
    }

    pub fn file_sig() -> Option<(u64, u64)> {
        let p = diag::tasks_file();
        let meta = std::fs::metadata(p).ok()?;
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs().wrapping_mul(1_000_000_000).wrapping_add(d.subsec_nanos() as u64)).unwrap_or(0);
        Some((mtime, meta.len()))
    }

    /// 文件变化时重载；返回是否重载过
    pub fn load_if_changed(&mut self, force: bool) -> bool {
        let sig = Self::file_sig();
        if !force && self.loaded_once && sig == self.sig {
            return false;
        }
        self.loaded_once = true;
        self.sig = sig;
        self.tasks.clear();
        self.seen_invalid.clear();
        let path = diag::tasks_file();
        let Ok(text) = std::fs::read_to_string(path) else {
            return true;
        };
        let mut invalid = Vec::new();
        for (lineno, line) in text.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            match parse_line(trimmed) {
                Some((kind, action, group)) => {
                    self.tasks.push(Task { kind, action, group, raw: trimmed.to_string(), last_day_key: None, last_fired_ms: 0, last_proc_match: None });
                }
                None => invalid.push(crate::l10n::tf("第 {0} 行无法识别：{1}", &[(lineno + 1).to_string(), trimmed.to_string()])),
            }
        }
        self.seen_invalid = invalid;
        if !self.tasks.is_empty() {
            diag::log(&format!("已载入定时 / 触发任务 {} 条", self.tasks.len()));
        }
        for e in &self.seen_invalid {
            diag::log(&format!("任务格式错误：{}", e));
        }
        true
    }

    pub fn has_when_tasks(&self) -> bool {
        self.tasks.iter().any(|t| matches!(t.kind, TaskKind::When { .. }))
    }

    pub fn has_any(&self) -> bool {
        !self.tasks.is_empty()
    }

    /// 检查到期任务。now 为本地时间，now_ms 为单调毫秒，unix_ms 为当前 Wall-clock 毫秒用于“间隔执行”跨多次运行稳定。
    pub fn poll(&mut self, now: &w32::SYSTEMTIME, now_ms: i64, unix_ms: i64, procs: Option<&[core::ProcInfo]>) -> Vec<TaskFire> {
        let mut out = Vec::new();
        let day_key = (now.wYear as i64) * 100_000_000 + (now.wMonth as i64) * 1_000_000 + (now.wDay as i64) * 10_000 + (now.wHour as i64) * 100 + (now.wMinute as i64);
        for t in self.tasks.iter_mut() {
            match &t.kind {
                TaskKind::Daily { hour, minute } => {
                    if now.wHour == *hour && now.wMinute == *minute
                        && t.last_day_key != Some(day_key) {
                            t.last_day_key = Some(day_key);
                            out.push(TaskFire { action: t.action, group: t.group.clone(), desc: format!("{} {}", crate::l10n::t("定时"), t.raw) });
                        }
                }
                TaskKind::Every { minutes } => {
                    let interval = (*minutes).max(1).saturating_mul(60_000) as i64;
                    if t.last_fired_ms == 0 {
                        t.last_fired_ms = unix_ms;
                    } else if unix_ms - t.last_fired_ms >= interval {
                        t.last_fired_ms = unix_ms;
                        out.push(TaskFire { action: t.action, group: t.group.clone(), desc: format!("{} {}", crate::l10n::t("间隔任务"), t.raw) });
                    }
                }
                TaskKind::When { running, proc_key } => {
                    let Some(list) = procs else { continue };
                    let matched = list.iter().any(|p| proc_matches(&p.exe, proc_key));
                    let prev = t.last_proc_match;
                    t.last_proc_match = Some(matched);
                    let Some(prev) = prev else { continue };
                    // 进程“出现”且任务要求 running，或进程“消失”且任务要求 stopped 时触发
                    if prev != matched && matched == *running {
                        out.push(TaskFire { action: t.action, group: t.group.clone(), desc: format!("{} {}", crate::l10n::t("触发任务"), t.raw) });
                    }
                }
            }
        }
        let _ = now_ms;
        out
    }
}

fn proc_matches(exe: &str, key: &str) -> bool {
    let e = exe.to_lowercase();
    let k = key.to_lowercase();
    let k2 = k.trim_end_matches(".exe");
    e == k || e == format!("{}.exe", k2) || (!k2.is_empty() && e.trim_end_matches(".exe") == k2)
}

fn parse_time(tok: &str) -> Option<(u16, u16)> {
    let mut it = tok.split(':');
    let h: u16 = it.next()?.parse().ok()?;
    let m: u16 = it.next()?.parse().ok()?;
    if it.next().is_some() || h > 23 || m > 59 {
        return None;
    }
    Some((h, m))
}

fn parse_action(tok: &str) -> Option<TaskAction> {
    match tok.to_lowercase().as_str() {
        "open" | "start" | "启动" | "打开" => Some(TaskAction::Open),
        "close" | "stop" | "关闭" | "停止" => Some(TaskAction::Close),
        _ => None,
    }
}

fn parse_line(line: &str) -> Option<(TaskKind, TaskAction, Option<String>)> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    if toks.is_empty() {
        return None;
    }
    let head = toks[0].to_lowercase();
    if let Some((h, m)) = parse_time(&head) {
        let action = parse_action(toks.get(1)?)?;
        let group = if toks.len() > 2 { Some(toks[2..].join(" ")) } else { None };
        return Some((TaskKind::Daily { hour: h, minute: m }, action, group));
    }
    if head == "every" {
        if toks.len() < 3 {
            return None;
        }
        // 支持 every 120 ... 或 every 2h ...
        let period = toks[1].to_lowercase();
        let n: u64 = if let Some(hours) = period.strip_suffix('h') {
            hours.parse::<u64>().ok()?.saturating_mul(60)
        } else {
            period.parse::<u64>().ok()?
        };
        if n == 0 {
            return None;
        }
        let action = parse_action(toks[2])?;
        let group = if toks.len() > 3 { Some(toks[3..].join(" ")) } else { None };
        return Some((TaskKind::Every { minutes: n }, action, group));
    }
    if head == "when" {
        if toks.len() < 4 {
            return None;
        }
        let mode = toks[1].to_lowercase();
        let running = match mode.as_str() {
            "running" | "start" | "run" => true,
            "stopped" | "stop" | "exit" | "exited" => false,
            _ => return None,
        };
        let proc_key = toks[2].to_string();
        let action = parse_action(toks[3])?;
        let group = if toks.len() > 4 { Some(toks[4..].join(" ")) } else { None };
        return Some((TaskKind::When { running, proc_key }, action, group));
    }
    None
}

pub fn current_unix_ms() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn _unused() {
    let _ = config::config_directory();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_task_line_forms() {
        let t = parse_one("08:30 open 工作").expect("daily");
        assert!(matches!(t.kind, TaskKind::Daily { hour: 8, minute: 30 }));
        assert_eq!(t.action, TaskAction::Open);
        assert_eq!(t.group.as_deref(), Some("工作"));

        let t = parse_one("every 2h close").expect("every hours");
        assert!(matches!(t.kind, TaskKind::Every { minutes: 120 }));

        let t = parse_one("every 5 start 游戏组").expect("every minutes");
        assert!(matches!(t.kind, TaskKind::Every { minutes: 5 }));
        assert_eq!(t.action, TaskAction::Open);
        assert_eq!(t.group.as_deref(), Some("游戏组"));

        let t = parse_one("when running game.exe open 游戏").expect("when running");
        assert!(matches!(&t.kind, TaskKind::When { running: true, proc_key } if proc_key == "game.exe"));
        assert_eq!(t.action, TaskAction::Open);

        let t = parse_one("when stopped helper close").expect("when stopped");
        assert!(matches!(&t.kind, TaskKind::When { running: false, proc_key } if proc_key == "helper"));
        assert_eq!(t.action, TaskAction::Close);
    }

    #[test]
    fn rejects_invalid_task_lines() {
        for bad in ["", "25:00 open", "08:60 open", "08:30 dance", "every 0 open", "every 5", "when maybe x open", "when running x"] {
            assert!(parse_one(bad).is_none(), "should reject: {}", bad);
        }
    }

    #[test]
    fn daily_task_fires_once_per_day_even_when_busy_ticks_continue() {
        let mut e = Engine::new();
        e.tasks.push(Task {
            kind: TaskKind::Daily { hour: 8, minute: 30 },
            action: TaskAction::Open,
            group: None,
            raw: "08:30 open".into(),
            last_day_key: None,
            last_fired_ms: 0,
            last_proc_match: None,
        });
        let mut now = w32::SYSTEMTIME::default();
        now.wYear = 2026;
        now.wMonth = 12;
        now.wDay = 29;
        now.wHour = 8;
        now.wMinute = 30;
        let first = e.poll(&now, 0, 0, None);
        assert_eq!(first.len(), 1);
        assert!(e.poll(&now, 5_000, 5_000, None).is_empty());
        assert!(e.poll(&now, 10_000, 10_000, None).is_empty());
        now.wMinute = 31;
        assert!(e.poll(&now, 60_000, 60_000, None).is_empty());
    }

    #[test]
    fn when_task_only_evaluates_with_process_snapshot() {
        let mut e = Engine::new();
        e.tasks.push(Task {
            kind: TaskKind::When { running: true, proc_key: "game.exe".into() },
            action: TaskAction::Open,
            group: Some("游戏".into()),
            raw: "when running game.exe open 游戏".into(),
            last_day_key: None,
            last_fired_ms: 0,
            last_proc_match: None,
        });
        let now = w32::SYSTEMTIME::default();
        let none = vec![core::ProcInfo { pid: 10, ppid: 1, exe: "explorer.exe".into() }];
        let yes = vec![core::ProcInfo { pid: 20, ppid: 1, exe: "game.exe".into() }];
        assert!(e.poll(&now, 0, 0, None).is_empty()); // 无快照时不触发也不改状态
        assert!(e.poll(&now, 0, 0, Some(&none)).is_empty()); // 建立基线
        assert_eq!(e.poll(&now, 0, 0, Some(&yes)).len(), 1); // 出现触发一次
        assert!(e.poll(&now, 0, 0, Some(&yes)).is_empty()); // 持续运行不重复触发
        assert!(e.poll(&now, 0, 0, None).is_empty()); // 无快照保持原状态
        assert_eq!(e.tasks[0].last_proc_match, Some(true));
    }
}
