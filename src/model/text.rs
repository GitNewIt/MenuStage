//! 菜单文本与命令行解析

use crate::model::reg;
use crate::win32;
use std::path::Path;

/// 解析 `@shell32.dll,-8770` 或 `@{包名?ms-resource://…}` 形式的资源字符串；
/// 普通文本原样返回，解析失败返回 None
pub fn resolve(text: &str) -> Option<String> {
    let text = text.trim();
    let out = if text.starts_with('@') {
        win32::load_indirect_string(text)?
    } else {
        text.to_string()
    };
    (!out.trim().is_empty()).then_some(out)
}

/// 去掉菜单加速键标记：`打开方式(&H)` → `打开方式(H)`，`A && B` → `A & B`
pub fn strip_mnemonic(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
        } else if chars.peek() == Some(&'&') {
            chars.next();
            out.push('&');
        }
    }
    out
}

/// 去掉加速键标记，连同结尾的 `(&A)` 一起去掉：`打开方式(&H)` → `打开方式`
pub fn plain_label(text: &str) -> String {
    let label = text
        .rsplit_once("(&")
        .filter(|(_, suffix)| suffix.ends_with(')') && suffix.chars().count() == 2)
        .map_or(text, |(base, _)| base.trim_end());
    strip_mnemonic(label)
}

/// 把命令里的文件名补全为实际存在的完整路径
///
/// 查找顺序与原版一致：绝对路径 → System32 → Windows 目录 → 注册表 App Paths，
/// 每一步都会再尝试补上 `.exe` 后缀。
pub fn full_path(name: &str) -> Option<String> {
    let name = name.trim().trim_matches('"').trim();
    if name.is_empty() {
        return None;
    }
    let has_dir = name.contains('\\') || name.contains(':') || name.contains('/');
    for candidate in [name.to_string(), format!("{name}.exe")] {
        if has_dir {
            let path = win32::expand_env(&candidate);
            if Path::new(&path).is_absolute() && Path::new(&path).is_file() {
                return Some(path);
            }
            continue;
        }
        for dir in [r"%SystemRoot%\System32\", r"%SystemRoot%\"] {
            let path = win32::expand_env(&format!("{dir}{candidate}"));
            if Path::new(&path).is_file() {
                return Some(path);
            }
        }
        let app = format!(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{candidate}"
        );
        if let Some(path) = reg::get_string(&app, "") {
            let path = path.trim_matches('"').to_string();
            if Path::new(&path).is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// 从命令行里找出真正负责该菜单的文件
///
/// 命令形式五花八门（`"a.exe" "%1"`、`rundll32.exe b.dll,Func`、`cmd /c c.bat`），所以：
/// 1. 用引号等非法文件名字符切段，**从后往前**找，这样 `rundll32 b.dll` 会得到 b.dll；
/// 2. 段内先试整段，再逐个空格往后推进，同时尝试空格前后两半，兼容未加引号且带空格的路径；
/// 3. 每个候选再按 `,` 和 `-` 拆开，处理 `b.dll,Func` 与 `x.dll,-101`。
pub fn extract_file(command: &str) -> Option<String> {
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    if let Some(path) = full_path(command) {
        return Some(path);
    }
    let segments = command
        .split(['/', '*', '?', '"', '<', '>', '|'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("%1") && !s.eq_ignore_ascii_case("%v"));
    for segment in segments.rev() {
        let mut rest = segment;
        let mut space: Option<usize> = None;
        loop {
            let after = space.map_or(rest, |i| &rest[i + 1..]);
            let before = space.map(|i| &rest[..i]);
            for part in [Some(after), before].into_iter().flatten() {
                let pieces = std::iter::once(part)
                    .chain(part.split(','))
                    .chain(part.split('-'));
                for piece in pieces {
                    if let Some(path) = full_path(piece) {
                        return Some(path);
                    }
                }
            }
            rest = after;
            space = rest.find(' ');
            if space.is_none() {
                break;
            }
        }
    }
    None
}

/// 拆分图标位置 `imageres.dll,-109` 为路径与序号；没有序号时为 0
pub fn parse_icon(location: &str) -> (String, i32) {
    let location = location.trim().trim_start_matches('@');
    if let Some((path, index)) = location.rsplit_once(',') {
        if let Ok(index) = index.trim().parse() {
            return (path.trim().trim_matches('"').to_string(), index);
        }
    }
    (location.trim_matches('"').to_string(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ends(path: Option<String>, name: &str) -> bool {
        path.is_some_and(|p| p.to_lowercase().ends_with(name))
    }

    #[test]
    fn mnemonic() {
        assert_eq!(strip_mnemonic("打开方式(&H)..."), "打开方式(H)...");
        assert_eq!(strip_mnemonic("A && B"), "A & B");
    }

    #[test]
    fn extracts_target_from_common_commands() {
        assert!(ends(extract_file(r#""C:\Windows\System32\notepad.exe" "%1""#), r"\notepad.exe"));
        assert!(ends(extract_file(r"notepad.exe %1"), r"\notepad.exe"));
        // rundll32 只是外壳，应该定位到真正的 dll
        assert!(ends(extract_file(r"rundll32.exe shell32.dll,Control_RunDLL"), r"\shell32.dll"));
        assert!(ends(extract_file(r"%SystemRoot%\explorer.exe /e,%1"), r"\explorer.exe"));
        assert_eq!(extract_file(r#""C:\不存在\a.exe" "%1""#), None);
        assert_eq!(extract_file(""), None);
    }

    #[test]
    fn icon_location() {
        assert_eq!(parse_icon("imageres.dll, -109"), ("imageres.dll".into(), -109));
        assert_eq!(parse_icon(r#""C:\a b\x.exe",2"#), (r"C:\a b\x.exe".into(), 2));
        assert_eq!(parse_icon(r"C:\a.ico"), (r"C:\a.ico".into(), 0));
    }
}
