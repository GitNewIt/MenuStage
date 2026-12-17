//! 导出注册表项。生成标准 .reg 文件，双击即可还原

use crate::model::config;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn dir() -> PathBuf {
    config::dir().join("Backup")
}

/// 去掉文件名不允许的字符，并限制长度
fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c })
        .take(60)
        .collect();
    // Windows 会忽略结尾的点和空格
    let name = name.trim().trim_end_matches('.').to_string();
    if name.is_empty() { "未命名".into() } else { name }
}

/// 导出到备份目录，返回生成的文件
pub fn export_auto(path: &str, name: &str) -> io::Result<PathBuf> {
    let folder = dir().join(chrono::Local::now().format("%Y-%m-%d").to_string());
    std::fs::create_dir_all(&folder)?;
    let time = chrono::Local::now().format("%H%M%S%3f");
    let file = folder.join(format!("{} {time}.reg", safe_name(name)));
    export(path, &file)?;
    Ok(file)
}

fn export(path: &str, file: &Path) -> io::Result<()> {
    let output = Command::new("reg.exe")
        .arg("export")
        .arg(path)
        .arg(file)
        .arg("/y")
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if output.status.success() && file.metadata().is_ok_and(|m| m.len() > 0) {
        Ok(())
    } else {
        Err(io::Error::other("备份导出失败，已停止操作"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::reg;

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_name(r#"a\b:c*?"<>|."#), "a_b_c______");
        assert_eq!(safe_name("  "), "未命名");
    }

    #[test]
    fn exports_a_key() {
        let key = r"HKEY_CURRENT_USER\Software\MenuStageTest\backup";
        reg::create(key).unwrap();
        reg::set_string(key, "hello", "世界").unwrap();
        let file = std::env::temp_dir().join("menustage-backup-test.reg");
        let result = export(key, &file);
        let bytes = std::fs::read(&file).unwrap_or_default();
        let _ = std::fs::remove_file(&file);
        let _ = reg::delete_tree(key);
        let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
            .delete_subkey(r"Software\MenuStageTest");
        result.unwrap();
        let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        assert!(String::from_utf16_lossy(&units).contains("世界"));
    }
}
