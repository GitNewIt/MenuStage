//! 程序设置，保存在 `%APPDATA%\MenuStage\config.json`

use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    /// 跟随系统
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 明暗模式
    pub theme: ThemeMode,
    /// 删除菜单前自动备份
    pub auto_backup: bool,
    /// 禁用或修改“打开”菜单前先提醒，并禁止删除
    pub protect_open: bool,
    /// 列表中不显示已禁用的菜单
    pub hide_disabled: bool,
    /// 启动时检查新版本（每天最多一次）
    pub auto_update: bool,
    /// 上次自动检查的日期，如 2026-12-18
    pub update_checked: String,
    /// 用户选择忽略的版本，自动检查时不再提示
    pub skip_version: String,
    /// 界面语言代码，如 en-US；空为跟随系统
    pub language: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            auto_backup: true,
            protect_open: true,
            hide_disabled: false,
            auto_update: true,
            update_checked: String::new(),
            skip_version: String::new(),
            language: String::new(),
        }
    }
}

pub fn dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("MenuStage")
}

impl Config {
    /// 读取设置；文件不存在或损坏时使用默认值
    pub fn load() -> Self {
        std::fs::read_to_string(dir().join("config.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> io::Result<()> {
        std::fs::create_dir_all(dir())?;
        std::fs::write(dir().join("config.json"), serde_json::to_string_pretty(self)?)
    }
}
