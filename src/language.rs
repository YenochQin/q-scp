//! One GUI language per process, shared by the window and worker diagnostics.
//! Only a successful preferences load or save changes the active language.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "zh-CN")]
    Chinese,
    #[serde(rename = "en")]
    English,
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

impl Language {
    pub fn activate(self) {
        ENGLISH.store(self == Self::English, Ordering::Relaxed);
    }

    pub fn current() -> Self {
        if ENGLISH.load(Ordering::Relaxed) {
            Self::English
        } else {
            Self::Chinese
        }
    }

    pub fn locale(self) -> cpui::Locale {
        match self {
            Self::Chinese => cpui::Locale::zh_cn(),
            Self::English => cpui::Locale::en(),
        }
    }
}

macro_rules! tr {
    ($zh:literal, $en:literal $(,)?) => {
        match $crate::language::Language::current() {
            $crate::language::Language::Chinese => $zh,
            $crate::language::Language::English => $en,
        }
    };
}

// Keep both format strings checked by rustc, including named captures.
macro_rules! trf {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        match $crate::language::Language::current() {
            $crate::language::Language::Chinese => format!($zh $(, $arg)*),
            $crate::language::Language::English => format!($en $(, $arg)*),
        }
    };
}
