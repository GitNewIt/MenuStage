//! 注册表读写封装
//!
//! 路径统一写成 `HKEY_CLASSES_ROOT\*\shell\xxx` 这种完整形式，便于展示、导出与跳转。
//! 读操作从不修改权限；写操作被拒绝访问时，才接管目标项的所有权并重试一次。

use crate::win32::security;
use std::io::{self, ErrorKind};
use winreg::enums::*;
use winreg::{HKEY, RegKey, RegValue};

/// 把完整路径拆成根键与子路径
fn split(path: &str) -> io::Result<(HKEY, &str)> {
    let (root, sub) = path.split_once('\\').unwrap_or((path, ""));
    let hkey = match root {
        "HKEY_CLASSES_ROOT" => HKEY_CLASSES_ROOT,
        "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        _ => {
            return Err(io::Error::new(ErrorKind::InvalidInput, t!("不支持的注册表根键：{}", root)));
        }
    };
    Ok((hkey, sub))
}

/// 父项路径
pub fn parent(path: &str) -> &str {
    path.rsplit_once('\\').map_or(path, |(p, _)| p)
}

/// 最后一级项名
pub fn key_name(path: &str) -> &str {
    path.rsplit_once('\\').map_or(path, |(_, n)| n)
}

pub fn open(path: &str) -> io::Result<RegKey> {
    let (root, sub) = split(path)?;
    RegKey::predef(root).open_subkey_with_flags(sub, KEY_READ)
}

pub fn exists(path: &str) -> bool {
    open(path).is_ok()
}

/// 列出子项名（按系统枚举顺序，即字母序）；项不存在时返回空列表
pub fn sub_keys(path: &str) -> Vec<String> {
    open(path).map(|k| k.enum_keys().flatten().collect()).unwrap_or_default()
}

/// 值是否存在（数据为空字符串也算存在）
pub fn has_value(path: &str, name: &str) -> bool {
    open(path).is_ok_and(|k| k.get_raw_value(name).is_ok())
}

/// 读取字符串值；REG_EXPAND_SZ 会展开环境变量
pub fn get_string(path: &str, name: &str) -> Option<String> {
    let key = open(path).ok()?;
    let text: String = key.get_value(name).ok()?;
    let expand = key.get_raw_value(name).ok()?.vtype == REG_EXPAND_SZ;
    Some(if expand { crate::win32::expand_env(&text) } else { text })
}

pub fn get_dword(path: &str, name: &str) -> Option<u32> {
    open(path).ok()?.get_value(name).ok()
}

/// 执行写操作；若被拒绝访问，接管 `path` 的所有权后重试一次。
///
/// `path` 可能尚不存在（例如要新建的子项），此时向上找到最近的已存在父项再接管。
fn with_access<T>(path: &str, op: impl Fn() -> io::Result<T>) -> io::Result<T> {
    match op() {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            let mut target = path;
            while !exists(target) && parent(target) != target {
                target = parent(target);
            }
            security::take_registry_ownership(target)?;
            op()
        }
        other => other,
    }
}

fn open_write(path: &str) -> io::Result<RegKey> {
    let (root, sub) = split(path)?;
    RegKey::predef(root).open_subkey_with_flags(sub, KEY_QUERY_VALUE | KEY_SET_VALUE)
}

/// 写字符串值。只写已存在的项，避免菜单已被其他程序删除时又造出一个空项。
/// 原值是 REG_EXPAND_SZ 时保持该类型，防止其中的 `%SystemRoot%` 等变量失效。
pub fn set_string(path: &str, name: &str, data: &str) -> io::Result<()> {
    with_access(path, || {
        let key = open_write(path)?;
        let expand = key.get_raw_value(name).is_ok_and(|v| v.vtype == REG_EXPAND_SZ);
        if expand {
            let bytes = data.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
            let value = RegValue { bytes: bytes.into(), vtype: REG_EXPAND_SZ };
            key.set_raw_value(name, &value)
        } else {
            key.set_value(name, &data)
        }
    })
}

/// 按原样写入任意类型的值（详细编辑里有二进制、可扩展字符串等）
pub fn set_raw(path: &str, name: &str, value: &RegValue) -> io::Result<()> {
    with_access(path, || open_write(path)?.set_raw_value(name, value))
}

pub fn set_dword(path: &str, name: &str, data: u32) -> io::Result<()> {
    with_access(path, || open_write(path)?.set_value(name, &data))
}

/// 删除值；值或项本来就不存在时视为成功
pub fn delete_value(path: &str, name: &str) -> io::Result<()> {
    if !has_value(path, name) {
        return Ok(());
    }
    with_access(path, || open_write(path)?.delete_value(name))
}

/// 确保项存在
pub fn create(path: &str) -> io::Result<()> {
    with_access(path, || {
        let (root, sub) = split(path)?;
        RegKey::predef(root).create_subkey(sub).map(|_| ())
    })
}

/// 删除整棵子树；不存在时视为成功
pub fn delete_tree(path: &str) -> io::Result<()> {
    let (root, sub) = split(path)?;
    // 防御：绝不允许把根键或一级项整个删掉
    if !sub.contains('\\') {
        return Err(io::Error::new(ErrorKind::InvalidInput, t!("拒绝删除顶层注册表项")));
    }
    // HKEY_CLASSES_ROOT 是 HKCU 与 HKLM 的合并视图：同名项可能两边都有，
    // 删掉用户那份后系统那份会重新露出来，所以最多删两次。
    for _ in 0..2 {
        if !exists(path) {
            return Ok(());
        }
        with_access(path, || RegKey::predef(root).delete_subkey_all(sub))?;
    }
    Ok(())
}

/// 移动整棵子树：先完整复制，成功后才删除来源，中途失败不会丢数据
pub fn move_tree(src: &str, dst: &str) -> io::Result<()> {
    if !exists(src) {
        return Err(io::Error::new(ErrorKind::NotFound, t!("菜单项已不存在")));
    }
    create(dst)?;
    with_access(dst, || {
        let (root, sub) = split(dst)?;
        let target = RegKey::predef(root).open_subkey_with_flags(sub, KEY_ALL_ACCESS)?;
        open(src)?.copy_tree("", &target)
    })?;
    delete_tree(src)
}

/// 只初始化新项，避免并发添加时覆盖现有命令。失败时只清理本次创建的项。
pub fn insert(path: &str, init: impl FnOnce(&RegKey) -> io::Result<()>) -> io::Result<()> {
    let (root, sub) = split(path)?;
    let root = RegKey::predef(root);
    let (key, state) = root.create_subkey(sub)?;
    if state != REG_CREATED_NEW_KEY {
        return Err(io::Error::other(t!("已有同名项目，请刷新列表")));
    }
    let result = init(&key);
    if result.is_err() {
        drop(key);
        let _ = root.delete_subkey_all(sub);
    }
    result
}
pub fn rename(path: &str, name: &str) -> io::Result<()> {
    let (root, sub) = split(parent(path))?;
    RegKey::predef(root)
        .open_subkey_with_flags(sub, KEY_WRITE | KEY_READ)?
        .rename_subkey(key_name(path), name)
}
