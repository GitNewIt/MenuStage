//! 备份与还原
//!
//! 按日期存放。注册表菜单导出为标准 .reg 文件，双击也能还原；发送到和 Win+X 是文件，
//! 各自存入一个文件夹，并用 `backup.json` 记录原位置和显示名。

use crate::model::config;
use crate::win32::links;
use serde::{Deserialize, Serialize};
use std::fs;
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

/// 生成“日期\名称 时间”形式的路径，`list` 依此还原名称和时间
fn new_path(root: &Path, name: &str) -> io::Result<PathBuf> {
    let now = chrono::Local::now();
    let folder = root.join(now.format("%Y-%m-%d").to_string());
    fs::create_dir_all(&folder)?;
    Ok(folder.join(format!("{} {}", safe_name(name), now.format("%H%M%S%3f"))))
}

/// 导出到备份目录，返回生成的文件
pub fn export_auto(path: &str, name: &str) -> io::Result<PathBuf> {
    let mut file = new_path(&dir(), name)?.into_os_string();
    file.push(".reg");
    let file = PathBuf::from(file);
    export(path, &file)?;
    Ok(file)
}

const INFO: &str = "backup.json";

#[derive(Serialize, Deserialize)]
struct Info {
    name: String,
    /// desktop.ini 中的显示名，可能是 `@dll,-编号`
    label: String,
    origin: PathBuf,
}

/// 备份“发送到”或 Win+X 的一个文件，或 Win+X 的整个分组
pub fn save_file(origin: &Path, name: &str) -> io::Result<()> {
    save_file_in(&dir(), origin, name)
}

fn save_file_in(root: &Path, origin: &Path, name: &str) -> io::Result<()> {
    let folder = new_path(root, name)?;
    fs::create_dir(&folder)?;
    let info = Info { name: name.into(), label: links::label(origin), origin: origin.into() };
    let data = folder.join(origin.file_name().unwrap());
    let result =
        copy(origin, &data).and_then(|_| fs::write(folder.join(INFO), serde_json::to_string_pretty(&info)?));
    if result.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
    result
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() { links::copy_dir(from, to) } else { fs::copy(from, to).map(|_| ()) }
}

/// 备份列表中的一条
#[derive(Debug, Clone)]
pub struct Record {
    pub file: PathBuf,
    pub name: String,
    /// 例如 `12-17 18:20`
    pub time: String,
    pub kind: &'static str,
    /// 原来的注册表位置或文件路径
    pub origin: String,
}

/// 全部备份，最新的在前。无法识别的文件不列出，仍可在备份文件夹里查看
pub fn list() -> Vec<Record> {
    list_in(&dir())
}

fn list_in(root: &Path) -> Vec<Record> {
    let mut found: Vec<(String, Record)> = vec![];
    for day in fs::read_dir(root).into_iter().flatten().flatten() {
        let date = day.file_name().to_string_lossy().into_owned();
        for entry in fs::read_dir(day.path()).into_iter().flatten().flatten() {
            if let Some((clock, record)) = read_record(&date, entry.path()) {
                found.push((format!("{date} {clock}"), record));
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, r)| r).collect()
}

fn read_record(date: &str, file: PathBuf) -> Option<(String, Record)> {
    let full = file.file_name()?.to_str()?;
    let folder = file.is_dir();
    let (name, clock) = if folder { full } else { full.strip_suffix(".reg")? }.rsplit_once(' ')?;
    if clock.len() != 9 || !clock.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (name, kind, origin) = if folder {
        let info: Info = serde_json::from_str(&fs::read_to_string(file.join(INFO)).ok()?).ok()?;
        let origin = info.origin.to_string_lossy().into_owned();
        let kind = if origin.to_lowercase().contains(r"\winx\") { "Win+X" } else { "发送到" };
        (info.name, kind, origin)
    } else {
        let key = first_key(&file)?;
        let lower = key.to_lowercase();
        let kind = if lower.contains(r"\shellex\") || lower.contains(r"\-shellex\") {
            "扩展菜单"
        } else if lower.ends_with("shellnew") {
            "新建"
        } else if lower.starts_with(r"hkey_classes_root\applications\") {
            "打开方式"
        } else {
            "命令菜单"
        };
        (name.to_string(), kind, key)
    };
    let time = format!("{} {}:{}", date.get(5..)?, &clock[..2], &clock[2..4]);
    let clock = clock.to_string();
    Some((clock, Record { file, name, time, kind, origin }))
}

/// .reg 文件里的第一个注册表项，即导出时的那一项。只读开头，避免载入很大的备份
fn first_key(file: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = vec![];
    fs::File::open(file).ok()?.take(8192).read_to_end(&mut bytes).ok()?;
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let text = String::from_utf16_lossy(&units);
    text.lines().find_map(|l| Some(l.trim().strip_prefix('[')?.strip_suffix(']')?.to_string()))
}

pub fn restore(record: &Record) -> io::Result<()> {
    if !record.file.is_dir() {
        let output = Command::new("reg.exe")
            .arg("import")
            .arg(&record.file)
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        return if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(t!("还原失败，系统拒绝写入或备份文件已损坏")))
        };
    }
    let info: Info = serde_json::from_str(&fs::read_to_string(record.file.join(INFO))?)?;
    let origin = &info.origin;
    if origin.exists() {
        return Err(io::Error::other(t!("原来的位置已有同名菜单，请先删除或移走它")));
    }
    let data = record.file.join(origin.file_name().ok_or(io::Error::other(t!("备份信息已损坏")))?);
    let parent = origin.parent().ok_or(io::Error::other(t!("备份信息已损坏")))?;
    // Win+X 的分组可能也已删除，先重建，否则系统读不到显示名
    if !parent.exists() {
        links::init_group(parent)?;
    }
    copy(&data, origin)?;
    if origin.is_file() { links::rename(origin, &info.label) } else { Ok(()) }
}

/// 删除一条备份。只允许删除备份目录里的内容
pub fn remove(record: &Record) -> io::Result<()> {
    if !record.file.starts_with(dir()) {
        return Err(io::Error::other(t!("不是备份目录中的文件")));
    }
    if record.file.is_dir() { links::remove_dir(&record.file) } else { fs::remove_file(&record.file) }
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
        Err(io::Error::other(t!("备份导出失败，已停止操作")))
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
    fn files_round_trip() {
        let root = std::env::temp_dir().join(format!("MenuStageBackup-{}", std::process::id()));
        let group = root.join("WinX").join("Group1");
        let store = root.join("store");
        fs::create_dir_all(root.join("WinX")).unwrap();
        links::init_group(&group).unwrap();
        let file = group.join("01 - a.lnk");
        fs::write(&file, "内容").unwrap();
        links::rename(&file, "显示名").unwrap();
        links::hide(&file, true).unwrap();
        save_file_in(&store, &file, "画图").unwrap();
        save_file_in(&store, &group, "Group1").unwrap();
        let all = list_in(&store);
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|r| r.kind == "Win+X"));
        let one = all.iter().find(|r| r.name == "画图").unwrap();
        assert!(restore(one).is_err(), "原文件还在时不能覆盖");
        // 连同分组一起删掉后，仍能单独还原其中一项
        links::remove_dir(&group).unwrap();
        restore(one).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "内容");
        assert_eq!(links::label(&file), "显示名");
        assert!(links::hidden(&file).unwrap());
        links::remove_dir(&group).unwrap();
        restore(all.iter().find(|r| r.name == "Group1").unwrap()).unwrap();
        assert_eq!(links::label(&file), "显示名");
        assert!(remove(one).is_err(), "不能删除备份目录以外的内容");
        links::remove_dir(&root).unwrap();
    }

    #[test]
    fn registry_round_trip() {
        let key = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\restore{}", std::process::id());
        reg::create(&key).unwrap();
        reg::set_string(&key, "hello", "世界").unwrap();
        let root = std::env::temp_dir().join(format!("MenuStageReg-{}", std::process::id()));
        let mut file = new_path(&root, "压缩 工具").unwrap().into_os_string();
        file.push(".reg");
        export(&key, Path::new(&file)).unwrap();
        reg::delete_tree(&key).unwrap();
        let all = list_in(&root);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].name.as_str(), all[0].origin.as_str()), ("压缩 工具", key.as_str()));
        restore(&all[0]).unwrap();
        assert_eq!(reg::get_string(&key, "hello").as_deref(), Some("世界"));
        reg::delete_tree(&key).unwrap();
        fs::remove_dir_all(&root).unwrap();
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
