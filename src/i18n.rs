//! Simplified Chinese on Chinese Windows, English everywhere else. One language per run.

use std::sync::OnceLock;

pub fn is_zh() -> bool {
    static ZH: OnceLock<bool> = OnceLock::new();
    *ZH.get_or_init(|| {
        if let Ok(v) = std::env::var("ICONHARBOR_LANG") {
            return v.starts_with("zh");
        }
        let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        lang & 0x3ff == 0x04
    })
}

/// Pick the string for the current UI language.
pub fn tr(en: &'static str, zh: &'static str) -> &'static str {
    if is_zh() {
        zh
    } else {
        en
    }
}

/// Like `format!`, choosing the English or Chinese template.
#[macro_export]
macro_rules! trf {
    ($en:literal, $zh:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_zh() { format!($zh $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

/// Quote a setup name the way each language does.
pub fn q(name: &str) -> String {
    if is_zh() {
        format!("「{name}」")
    } else {
        format!("“{name}”")
    }
}
