// 配置模型与 apps.xml 读写（与 C# 原版 XmlSerializer 的格式兼容，旧配置可直接读取）
use crate::l10n;
use crate::util::{file_stem, full_path, guid_new};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Default)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub executable_path: String,
    pub arguments: String,
    pub working_directory: String,
    pub shortcut_path: String,
    pub silent_launch: bool,
    pub tray_on_silent: bool,
    pub is_game: bool,
    /// 进程意外退出后自动重新拉起
    pub auto_restart: bool,
}

#[derive(Clone, Debug)]
pub struct AppSettings {
    pub background: bool,
    pub auto_start: bool,
    pub silent_launch: bool,
    pub game_mode: bool,
    pub game_scan_directory: String,
    pub workspace_mode: bool,
    pub active_workspace_id: String,
    pub theme_color: String,
    pub skin: String,
    pub acrylic_transparency: i32,
    pub language: String,
    pub hotkeys_enabled: bool,
    pub reduce_motion: bool,
    pub high_contrast: bool,
    /// 性能模式：开启后使用 GPU 硬件加速渲染界面；关闭后用 CPU 软件渲染（WARP）
    pub performance_mode: bool,
    pub close_behavior_chosen: bool,
    /// 托盘气泡通知
    pub tray_balloons: bool,
    /// 强力后台内存回收：后台每 60 秒回收一次内存（默认关闭：每次进入后台只回收一次）
    pub trim_periodic: bool,
    /// 调试模式：在设置中显示调试面板入口，用于一键模拟各种条件与自检
    pub debug_mode: bool,
    /// 确认强制关闭：关闭应用等待 2.5 秒仍未退出且仍有可见窗口时先弹窗确认；关闭后直接强制结束
    pub confirm_force_close: bool,
    /// 上次关闭时主窗口的逻辑尺寸（DIP，0 表示使用默认 880×680）
    pub window_width: i32,
    pub window_height: i32,
}

pub const DEFAULT_THEME_COLOR: &str = "#2563EB";
pub const SKIN_DEFAULT: &str = "Default";
pub const SKIN_ACRYLIC: &str = "Acrylic";
pub const DEFAULT_ACRYLIC_TRANSPARENCY: i32 = 35;

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            background: false,
            auto_start: false,
            silent_launch: false,
            game_mode: false,
            game_scan_directory: String::new(),
            workspace_mode: false,
            active_workspace_id: String::new(),
            theme_color: DEFAULT_THEME_COLOR.to_string(),
            skin: SKIN_DEFAULT.to_string(),
            acrylic_transparency: DEFAULT_ACRYLIC_TRANSPARENCY,
            language: l10n::LANG_SYSTEM.to_string(),
            hotkeys_enabled: true,
            reduce_motion: false,
            high_contrast: false,
            performance_mode: false,
            close_behavior_chosen: false,
            tray_balloons: true,
            trim_periodic: false,
            debug_mode: false,
            confirm_force_close: true,
            window_width: 0,
            window_height: 0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceConfig {
    pub id: String,
    pub name: String,
    pub apps: Vec<AppEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct AppConfig {
    pub apps: Vec<AppEntry>,
    pub games: Vec<AppEntry>,
    pub workspaces: Vec<WorkspaceConfig>,
    pub settings: AppSettings,
}

// ---------- 路径 ----------

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for ent in fs::read_dir(src)? {
        let ent = ent?;
        let from = ent.path();
        let to = dst.join(ent.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 配置目录统一使用新软件名；首次启动时自动把旧 `OneClickApps` 目录迁移过来
pub fn config_directory() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| match std::env::var("USERPROFILE") {
        Ok(p) => format!("{}\\AppData\\Roaming", p.trim_end_matches('\\')),
        Err(_) => std::env::temp_dir().to_string_lossy().to_string(),
    });
    let new_dir = PathBuf::from(&base).join("OneClick App Switch");
    let old_dir = PathBuf::from(&base).join("OneClickApps");
    if !new_dir.exists() && old_dir.exists() {
        // 优先直接改名（同一卷内最快且不会留下两份）；失败时逐文件复制到新目录，并保留旧目录作为备份
        if fs::rename(&old_dir, &new_dir).is_err()
            && fs::create_dir_all(&new_dir).is_ok() {
                let _ = copy_dir_recursive(&old_dir, &new_dir);
            }
    }
    new_dir
}

pub fn config_file() -> PathBuf {
    config_directory().join("apps.xml")
}

// ---------- 简易 XML DOM ----------

#[derive(Debug, Default)]
struct Node {
    name: String,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }
    fn text_of(&self, name: &str) -> String {
        self.child(name).map(|c| c.text.clone()).unwrap_or_default()
    }
    fn bool_of(&self, name: &str) -> bool {
        let t = self.text_of(name);
        let t = t.trim();
        t.eq_ignore_ascii_case("true") || t == "1"
    }
    fn int_of(&self, name: &str) -> Option<i32> {
        let t = self.text_of(name);
        t.trim().parse::<i32>().ok()
    }
}

fn parse_xml(input: &str) -> Result<Node, String> {
    let mut reader = Reader::from_str(input);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<Node> = vec![Node { name: "__root__".into(), text: String::new(), children: vec![] }];
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                stack.push(Node { name, text: String::new(), children: vec![] });
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).to_string();
                let node = Node { name, text: String::new(), children: vec![] };
                if let Some(top) = stack.last_mut() {
                    top.children.push(node);
                }
            }
            Ok(Event::Text(e)) => {
                let txt = e.unescape().map_err(|er| er.to_string())?.to_string();
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&txt);
                }
            }
            Ok(Event::CData(e)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&String::from_utf8_lossy(e.as_ref()));
                }
            }
            Ok(Event::End(_)) => {
                if stack.len() > 1 {
                    let node = stack.pop().unwrap();
                    if let Some(top) = stack.last_mut() {
                        top.children.push(node);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(e.to_string()),
            _ => {}
        }
    }
    // 去掉 BOM 等空白后的根元素
    let root = stack.remove(0);
    root.children.into_iter().next().ok_or_else(|| l10n::t("空文档"))
}

fn parse_entry(n: &Node) -> AppEntry {
    AppEntry {
        id: n.text_of("Id").trim().to_string(),
        name: n.text_of("Name").trim().to_string(),
        executable_path: n.text_of("ExecutablePath").trim().to_string(),
        // 旧版配置会把空元素写成带缩进换行的形式，必须去掉首尾空白，
        // 否则空参数会被当成一个多余的命令行参数传给目标程序。
        arguments: n.text_of("Arguments").trim().to_string(),
        working_directory: n.text_of("WorkingDirectory").trim().to_string(),
        shortcut_path: n.text_of("ShortcutPath").trim().to_string(),
        silent_launch: n.bool_of("SilentLaunch"),
        tray_on_silent: n.bool_of("TrayOnSilent"),
        is_game: n.bool_of("IsGame"),
        auto_restart: n.bool_of("AutoRestart"),
    }
}

fn parse_entry_list(parent: Option<&Node>) -> Vec<AppEntry> {
    let mut out = Vec::new();
    if let Some(p) = parent {
        for c in &p.children {
            out.push(parse_entry(c));
        }
    }
    out
}

fn parse_config(root: &Node) -> AppConfig {
    let mut cfg = AppConfig::default();
    if let Some(apps) = root.child("Apps") {
        cfg.apps = parse_entry_list(Some(apps));
    }
    if let Some(games) = root.child("Games") {
        cfg.games = parse_entry_list(Some(games));
    }
    if let Some(wss) = root.child("Workspaces") {
        for c in &wss.children {
            let mut ws = WorkspaceConfig {
                id: c.text_of("Id").trim().to_string(),
                name: c.text_of("Name").trim().to_string(),
                apps: Vec::new(),
            };
            if let Some(apps) = c.child("Apps") {
                ws.apps = parse_entry_list(Some(apps));
            }
            cfg.workspaces.push(ws);
        }
    }
    if let Some(s) = root.child("Settings") {
        let mut st = AppSettings {
            background: s.bool_of("Background"),
            auto_start: s.bool_of("AutoStart"),
            silent_launch: s.bool_of("SilentLaunch"),
            game_mode: s.bool_of("GameMode"),
            game_scan_directory: s.text_of("GameScanDirectory").trim().to_string(),
            workspace_mode: s.bool_of("WorkspaceMode"),
            active_workspace_id: s.text_of("ActiveWorkspaceId").trim().to_string(),
            ..AppSettings::default()
        };
        let tc = s.text_of("ThemeColor");
        if !tc.trim().is_empty() {
            st.theme_color = tc.trim().to_string();
        }
        let skin = s.text_of("Skin");
        if !skin.trim().is_empty() {
            st.skin = skin.trim().to_string();
        }
        if let Some(t) = s.int_of("AcrylicTransparency") {
            st.acrylic_transparency = t;
        }
        let lang = s.text_of("Language");
        if !lang.trim().is_empty() {
            st.language = lang.trim().to_string();
        }
        // 旧配置没有 HotkeysEnabled 字段时默认开启
        st.hotkeys_enabled = s.child("HotkeysEnabled").map(|_| s.bool_of("HotkeysEnabled")).unwrap_or(true);
        st.reduce_motion = s.bool_of("ReduceMotion");
        st.high_contrast = s.bool_of("HighContrast");
        // 旧配置没有 PerformanceMode 字段时默认关闭（CPU 软件渲染）
        st.performance_mode = s.child("PerformanceMode").map(|_| s.bool_of("PerformanceMode")).unwrap_or(false);
        // 旧配置没有该字段时视为“尚未询问过关闭行为”，首次点击关闭按钮会弹出选择
        st.close_behavior_chosen = s.child("CloseBehaviorChosen").map(|_| s.bool_of("CloseBehaviorChosen")).unwrap_or(false);
        st.tray_balloons = s.child("TrayBalloons").map(|_| s.bool_of("TrayBalloons")).unwrap_or(true);
        st.trim_periodic = s.child("TrimPeriodic").map(|_| s.bool_of("TrimPeriodic")).unwrap_or(false);
        st.debug_mode = s.child("DebugMode").map(|_| s.bool_of("DebugMode")).unwrap_or(false);
        st.confirm_force_close = s.child("ConfirmForceClose").map(|_| s.bool_of("ConfirmForceClose")).unwrap_or(true);
        st.window_width = s.int_of("WindowWidth").unwrap_or(0).clamp(0, 10000);
        st.window_height = s.int_of("WindowHeight").unwrap_or(0).clamp(0, 10000);
        cfg.settings = st;
    }
    cfg
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn write_entry(out: &mut String, indent: &str, e: &AppEntry) {
    out.push_str(&format!("{}<AppEntry>\n", indent));
    let i2 = format!("{}  ", indent);
    out.push_str(&format!("{}<Id>{}</Id>\n", i2, esc(&e.id)));
    out.push_str(&format!("{}<Name>{}</Name>\n", i2, esc(&e.name)));
    out.push_str(&format!("{}<ExecutablePath>{}</ExecutablePath>\n", i2, esc(&e.executable_path)));
    out.push_str(&format!("{}<Arguments>{}</Arguments>\n", i2, esc(&e.arguments)));
    out.push_str(&format!("{}<WorkingDirectory>{}</WorkingDirectory>\n", i2, esc(&e.working_directory)));
    out.push_str(&format!("{}<ShortcutPath>{}</ShortcutPath>\n", i2, esc(&e.shortcut_path)));
    out.push_str(&format!("{}<SilentLaunch>{}</SilentLaunch>\n", i2, if e.silent_launch { "true" } else { "false" }));
    if e.tray_on_silent {
        out.push_str(&format!("{}<TrayOnSilent>true</TrayOnSilent>\n", i2));
    }
    if e.auto_restart {
        out.push_str(&format!("{}<AutoRestart>true</AutoRestart>\n", i2));
    }
    out.push_str(&format!("{}</AppEntry>\n", indent));
}

pub fn serialize_config(cfg: &AppConfig) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    out.push_str("<OneClickApps xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">\n");
    out.push_str("  <Apps>\n");
    for e in &cfg.apps {
        write_entry(&mut out, "    ", e);
    }
    out.push_str("  </Apps>\n");
    out.push_str("  <Games>\n");
    for e in &cfg.games {
        write_entry(&mut out, "    ", e);
    }
    out.push_str("  </Games>\n");
    out.push_str("  <Workspaces>\n");
    for ws in &cfg.workspaces {
        out.push_str("    <WorkspaceConfig>\n");
        out.push_str(&format!("      <Id>{}</Id>\n", esc(&ws.id)));
        out.push_str(&format!("      <Name>{}</Name>\n", esc(&ws.name)));
        out.push_str("      <Apps>\n");
        for e in &ws.apps {
            write_entry(&mut out, "        ", e);
        }
        out.push_str("      </Apps>\n");
        out.push_str("    </WorkspaceConfig>\n");
    }
    out.push_str("  </Workspaces>\n");
    let s = &cfg.settings;
    out.push_str("  <Settings>\n");
    out.push_str(&format!("    <Background>{}</Background>\n", if s.background { "true" } else { "false" }));
    out.push_str(&format!("    <AutoStart>{}</AutoStart>\n", if s.auto_start { "true" } else { "false" }));
    out.push_str(&format!("    <SilentLaunch>{}</SilentLaunch>\n", if s.silent_launch { "true" } else { "false" }));
    out.push_str(&format!("    <GameMode>{}</GameMode>\n", if s.game_mode { "true" } else { "false" }));
    out.push_str(&format!("    <GameScanDirectory>{}</GameScanDirectory>\n", esc(&s.game_scan_directory)));
    out.push_str(&format!("    <WorkspaceMode>{}</WorkspaceMode>\n", if s.workspace_mode { "true" } else { "false" }));
    out.push_str(&format!("    <ActiveWorkspaceId>{}</ActiveWorkspaceId>\n", esc(&s.active_workspace_id)));
    out.push_str(&format!("    <ThemeColor>{}</ThemeColor>\n", esc(&s.theme_color)));
    out.push_str(&format!("    <Skin>{}</Skin>\n", esc(&s.skin)));
    out.push_str(&format!("    <AcrylicTransparency>{}</AcrylicTransparency>\n", s.acrylic_transparency));
    out.push_str(&format!("    <Language>{}</Language>\n", esc(&s.language)));
    out.push_str(&format!("    <HotkeysEnabled>{}</HotkeysEnabled>\n", if s.hotkeys_enabled { "true" } else { "false" }));
    out.push_str(&format!("    <ReduceMotion>{}</ReduceMotion>\n", if s.reduce_motion { "true" } else { "false" }));
    out.push_str(&format!("    <HighContrast>{}</HighContrast>\n", if s.high_contrast { "true" } else { "false" }));
    out.push_str(&format!("    <PerformanceMode>{}</PerformanceMode>\n", if s.performance_mode { "true" } else { "false" }));
    out.push_str(&format!("    <CloseBehaviorChosen>{}</CloseBehaviorChosen>\n", if s.close_behavior_chosen { "true" } else { "false" }));
    out.push_str(&format!("    <TrayBalloons>{}</TrayBalloons>\n", if s.tray_balloons { "true" } else { "false" }));
    out.push_str(&format!("    <TrimPeriodic>{}</TrimPeriodic>\n", if s.trim_periodic { "true" } else { "false" }));
    out.push_str(&format!("    <DebugMode>{}</DebugMode>\n", if s.debug_mode { "true" } else { "false" }));
    out.push_str(&format!("    <ConfirmForceClose>{}</ConfirmForceClose>\n", if s.confirm_force_close { "true" } else { "false" }));
    if s.window_width > 0 && s.window_height > 0 {
        out.push_str(&format!("    <WindowWidth>{}</WindowWidth>\n", s.window_width));
        out.push_str(&format!("    <WindowHeight>{}</WindowHeight>\n", s.window_height));
    }
    out.push_str("  </Settings>\n");
    out.push_str("</OneClickApps>\n");
    out
}

pub fn backups_directory() -> PathBuf {
    config_directory().join("backups")
}

/// 在覆盖配置前把旧文件复制到 backups 目录，只保留最近的 12 份
fn backup_existing_config(file: &std::path::Path) {
    if !file.exists() {
        return;
    }
    let dir = backups_directory();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let stamp = crate::util::now_unix_ms();
    let dst = dir.join(format!("apps_{}.xml", stamp));
    let _ = fs::copy(file, &dst);
    let mut backups: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("xml")).unwrap_or(false) {
                let mt = ent.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                backups.push((mt, p));
            }
        }
    }
    backups.sort_by_key(|(t, _)| *t);
    const KEEP: usize = 12;
    while backups.len() > KEEP {
        let (_, old) = backups.remove(0);
        let _ = fs::remove_file(old);
    }
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let dir = config_directory();
    if let Err(e) = fs::create_dir_all(&dir) {
        return Err(e.to_string());
    }
    let file = config_file();
    let tmp = file.with_extension("xml.tmp");
    let data = serialize_config(cfg);
    // 内容未变化时不写盘，也不产生无意义的备份
    if let Ok(existing) = fs::read_to_string(&file) {
        if existing == data {
            return Ok(());
        }
    }
    backup_existing_config(&file);
    if let Err(e) = fs::write(&tmp, data.as_bytes()) {
        return Err(e.to_string());
    }
    match fs::rename(&tmp, &file) {
        Ok(_) => Ok(()),
        Err(_) => {
            // 跨设备或目标已存在时退回到复制后删除
            match fs::copy(&tmp, &file) {
                Ok(_) => {
                    let _ = fs::remove_file(&tmp);
                    Ok(())
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    Err(e.to_string())
                }
            }
        }
    }
}

/// 单实例转发命令时使用的临时文件
pub fn command_file() -> PathBuf {
    config_directory().join("command.txt")
}

/// 从指定 XML 文件导入配置并规范化（不直接写入目标文件，由调用方保存）
pub fn load_config_from_path(path: &std::path::Path) -> Result<AppConfig, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    let text = if raw.len() >= 2 && ((raw[0] == 0xFF && raw[1] == 0xFE) || (raw[0] == 0xFE && raw[1] == 0xFF)) {
        decode_utf16(&raw)
    } else {
        let s = String::from_utf8_lossy(&raw);
        s.trim_start_matches('\u{feff}').to_string()
    };
    let root = parse_xml(&text)?;
    Ok(normalize_config(parse_config(&root), true))
}

pub fn clone_entry(src: &AppEntry) -> AppEntry {
    let mut c = src.clone();
    if c.id.is_empty() {
        c.id = guid_new();
    }
    c
}

/// 读取并规范化配置：去重、补齐 Id/名称、迁移旧版全局静默与旧版 IsGame 标记、修复分组。
pub fn load_config() -> AppConfig {
    let file = config_file();
    if !file.exists() {
        l10n::configure(l10n::LANG_SYSTEM);
        return normalize_config(AppConfig::default(), false);
    }
    let raw = match fs::read(&file) {
        Ok(b) => b,
        Err(_) => {
            l10n::configure(l10n::LANG_SYSTEM);
            return normalize_config(AppConfig::default(), false);
        }
    };
    // 容忍 UTF-8 BOM 及 UTF-16 BOM
    let text = if raw.len() >= 2 && ((raw[0] == 0xFF && raw[1] == 0xFE) || (raw[0] == 0xFE && raw[1] == 0xFF)) {
        decode_utf16(&raw)
    } else {
        let s = String::from_utf8_lossy(&raw);
        s.trim_start_matches('\u{feff}').to_string()
    };
    match parse_xml(&text) {
        Ok(root) => {
            let cfg = parse_config(&root);
            normalize_config(cfg, true)
        }
        Err(_) => {
            let _ = fs::copy(&file, file.with_extension("xml.bak"));
            l10n::configure(l10n::LANG_SYSTEM);
            normalize_config(AppConfig::default(), false)
        }
    }
}

fn decode_utf16(raw: &[u8]) -> String {
    let le = raw[0] == 0xFF;
    let mut units = Vec::new();
    let mut i = 2;
    while i + 1 < raw.len() {
        let u = if le { u16::from_le_bytes([raw[i], raw[i + 1]]) } else { u16::from_be_bytes([raw[i], raw[i + 1]]) };
        units.push(u);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

pub fn normalize_entry_basic(e: &mut AppEntry) {
    e.executable_path = e.executable_path.trim().to_string();
    if e.executable_path.is_empty() {
        return;
    }
    if e.id.is_empty() {
        e.id = guid_new();
    }
    if e.name.is_empty() {
        e.name = file_stem(&e.executable_path);
    }
    let fp = full_path(&e.executable_path);
    if !fp.is_empty() {
        e.executable_path = fp;
    }
}

pub fn normalize_config(mut cfg: AppConfig, _loaded: bool) -> AppConfig {
    // 语言与外观设置先规范化，后续默认名称（“分组”“默认分组”）才能用对语言
    cfg.settings.language = l10n::normalize_setting(&cfg.settings.language).to_string();
    l10n::configure(&cfg.settings.language);
    let appearance_changed = crate::theme::normalize_settings(&mut cfg.settings);

    let mut need_save = appearance_changed;

    // 普通应用 + 旧版游戏迁移
    let old_apps = std::mem::take(&mut cfg.apps);
    let mut valid: Vec<AppEntry> = Vec::new();
    let mut legacy_games: Vec<AppEntry> = Vec::new();
    let mut migrated_legacy_games = false;
    let mut seen: Vec<String> = Vec::new();
    for mut e in old_apps {
        if e.executable_path.trim().is_empty() {
            continue;
        }
        normalize_entry_basic(&mut e);
        let key = e.executable_path.trim_end_matches('\\').to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        if e.is_game {
            e.is_game = false;
            migrated_legacy_games = true;
            legacy_games.push(e);
        } else {
            valid.push(e);
        }
    }
    cfg.apps = valid;

    let old_games = std::mem::take(&mut cfg.games);
    let mut valid_games: Vec<AppEntry> = Vec::new();
    let mut seen_games: Vec<String> = Vec::new();
    for mut e in old_games {
        if e.executable_path.trim().is_empty() {
            continue;
        }
        normalize_entry_basic(&mut e);
        e.is_game = false;
        let key = e.executable_path.trim_end_matches('\\').to_lowercase();
        if !seen_games.contains(&key) {
            seen_games.push(key);
            valid_games.push(e);
        }
    }
    for e in legacy_games {
        let key = e.executable_path.trim_end_matches('\\').to_lowercase();
        if !seen_games.contains(&key) {
            seen_games.push(key);
            valid_games.push(e);
        }
    }
    cfg.games = valid_games;

    // 分组
    let old_ws = std::mem::take(&mut cfg.workspaces);
    let mut valid_ws: Vec<WorkspaceConfig> = Vec::new();
    let mut seen_ws_ids: Vec<String> = Vec::new();
    let mut ws_changed = false;
    for mut ws in old_ws {
        if ws.id.is_empty() || seen_ws_ids.iter().any(|x| x.eq_ignore_ascii_case(&ws.id)) {
            ws.id = guid_new();
            ws_changed = true;
        }
        seen_ws_ids.push(ws.id.clone());
        let ws_name = ws.name.trim().to_string();
        if ws_name.is_empty() {
            ws.name = l10n::t("分组");
            ws_changed = true;
        } else if ws.name != ws_name {
            ws.name = ws_name;
            ws_changed = true;
        }
        let old_ws_apps = std::mem::take(&mut ws.apps);
        let mut valid_ws_apps = Vec::new();
        let mut seen_ws_apps: Vec<String> = Vec::new();
        for mut e in old_ws_apps {
            if e.executable_path.trim().is_empty() {
                ws_changed = true;
                continue;
            }
            if e.id.is_empty() {
                e.id = guid_new();
                ws_changed = true;
            }
            if e.name.is_empty() {
                e.name = file_stem(&e.executable_path);
                ws_changed = true;
            }
            let fp = full_path(&e.executable_path);
            if !fp.is_empty() {
                e.executable_path = fp;
            }
            if e.is_game {
                e.is_game = false;
                ws_changed = true;
            }
            let key = e.executable_path.trim_end_matches('\\').to_lowercase();
            if seen_ws_apps.contains(&key) {
                ws_changed = true;
                continue;
            }
            seen_ws_apps.push(key);
            valid_ws_apps.push(e);
        }
        ws.apps = valid_ws_apps;
        valid_ws.push(ws);
    }
    cfg.workspaces = valid_ws;

    // 当前分组
    let mut exists = false;
    for ws in &cfg.workspaces {
        if ws.id.eq_ignore_ascii_case(&cfg.settings.active_workspace_id) {
            exists = true;
            cfg.settings.active_workspace_id = ws.id.clone();
            break;
        }
    }
    if !cfg.workspaces.is_empty() && !exists {
        cfg.settings.active_workspace_id = cfg.workspaces[0].id.clone();
        ws_changed = true;
    } else if cfg.workspaces.is_empty() && !cfg.settings.active_workspace_id.is_empty() {
        cfg.settings.active_workspace_id.clear();
        ws_changed = true;
    }
    if cfg.settings.workspace_mode && cfg.workspaces.is_empty() {
        let ws = WorkspaceConfig {
            id: guid_new(),
            name: l10n::t("默认分组"),
            apps: cfg.apps.iter().map(clone_entry).collect(),
        };
        cfg.settings.active_workspace_id = ws.id.clone();
        cfg.workspaces.push(ws);
        ws_changed = true;
    }
    if migrated_legacy_games || ws_changed {
        need_save = true;
    }
    if cfg.settings.silent_launch {
        for e in cfg.apps.iter_mut() {
            e.silent_launch = true;
        }
        cfg.settings.silent_launch = false;
        need_save = true;
    }
    if need_save {
        let _ = save_config(&cfg);
    }
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry() -> AppEntry {
        AppEntry {
            id: "id-1".into(),
            name: "测试应用".into(),
            executable_path: "example\\Demo.exe".into(),
            arguments: "--flag".into(),
            working_directory: "example".into(),
            shortcut_path: String::new(),
            silent_launch: true,
            tray_on_silent: true,
            is_game: false,
            auto_restart: true,
        }
    }

    #[test]
    fn config_roundtrips_through_xml() {
        let mut cfg = AppConfig::default();
        cfg.apps.push(sample_entry());
        cfg.settings.background = true;
        cfg.settings.theme_color = "#3B82F6".into();
        cfg.settings.language = "en".into();
        cfg.settings.performance_mode = true;
        cfg.settings.high_contrast = true;
        let xml = serialize_config(&cfg);
        let root = parse_xml(&xml).expect("valid xml");
        let parsed = parse_config(&root);
        assert_eq!(parsed.apps.len(), 1);
        assert_eq!(parsed.apps[0].name, "测试应用");
        assert_eq!(parsed.apps[0].executable_path, "example\\Demo.exe");
        assert!(parsed.apps[0].silent_launch);
        assert!(parsed.apps[0].tray_on_silent);
        assert!(parsed.apps[0].auto_restart);
        assert!(parsed.settings.background);
        assert_eq!(parsed.settings.theme_color, "#3B82F6");
        assert_eq!(parsed.settings.language, "en");
        assert!(parsed.settings.performance_mode);
        assert!(parsed.settings.high_contrast);
    }

    #[test]
    fn legacy_config_fields_use_safe_defaults() {
        let xml = "<OneClickApps><Settings><Background>true</Background></Settings></OneClickApps>";
        let root = parse_xml(xml).expect("valid xml");
        let cfg = parse_config(&root);
        assert!(cfg.settings.background);
        assert!(cfg.settings.hotkeys_enabled); // 旧配置默认开启热键
        assert!(!cfg.settings.performance_mode); // 旧配置默认关闭性能模式
        assert!(!cfg.settings.close_behavior_chosen);
        assert!(!cfg.settings.reduce_motion);
        assert!(!cfg.settings.high_contrast);
    }
}
