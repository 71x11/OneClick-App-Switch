// 界面语言：中文 / English。设置里的 Language 为 system（跟随设备显示语言）、zh-CN 或 en-US。
use crate::l10n_data::DICT;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

pub const LANG_SYSTEM: &str = "system";
pub const LANG_ZH: &str = "zh-CN";
pub const LANG_EN: &str = "en-US";

static IS_EN: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

fn dict() -> &'static HashMap<&'static str, &'static str> {
    static D: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    D.get_or_init(|| {
        let mut m = HashMap::with_capacity(DICT.len());
        for (zh, en) in DICT.iter() {
            m.entry(*zh).or_insert(*en);
        }
        m
    })
}

fn system_is_chinese() -> bool {
    let langid = unsafe { GetUserDefaultUILanguage() };
    (langid & 0x03FF) == 0x04
}

pub fn normalize_setting(setting: &str) -> &'static str {
    let s = setting.trim();
    if s.eq_ignore_ascii_case(LANG_ZH) {
        LANG_ZH
    } else if s.eq_ignore_ascii_case(LANG_EN) {
        LANG_EN
    } else {
        LANG_SYSTEM
    }
}

pub fn resolve_language(setting: &str) -> &'static str {
    match normalize_setting(setting) {
        LANG_EN => LANG_EN,
        LANG_ZH => LANG_ZH,
        _ => {
            if system_is_chinese() {
                LANG_ZH
            } else {
                LANG_EN
            }
        }
    }
}

pub fn configure(setting: &str) {
    let resolved = resolve_language(setting);
    IS_EN.store(resolved == LANG_EN, Ordering::Relaxed);
}

pub fn is_english() -> bool {
    IS_EN.load(Ordering::Relaxed)
}

/// 把界面里使用的固定中文文案换成当前语言；非英文模式直接返回中文原文。
pub fn t(zh: &str) -> String {
    if zh.is_empty() || !is_english() {
        return zh.to_string();
    }
    match dict().get(zh) {
        Some(en) => en.to_string(),
        None => zh.to_string(),
    }
}

/// 翻译后把 {0} {1} ... 替换为参数。
pub fn tf(zh: &str, args: &[String]) -> String {
    let mut s = t(zh);
    for (i, a) in args.iter().enumerate() {
        let token = format!("{{{}}}", i);
        if s.contains(&token) {
            s = s.replace(&token, a);
        }
    }
    s
}