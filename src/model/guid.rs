//! GUID → 名称 / 文件 / 图标
//!
//! ShellEx 扩展只登记了 GUID，名称和图标要靠内置字典（来自 ContextMenuManager）与 COM 注册信息推断。

use crate::model::{reg, text, uwp};
use crate::win32;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

/// COM 类注册位置，依次查找
const CLSID_PATHS: [&str; 3] = [
    r"HKEY_CLASSES_ROOT\CLSID",
    r"HKEY_CLASSES_ROOT\WOW6432Node\CLSID",
    r"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Classes\CLSID",
];

type Section = HashMap<String, String>;

/// 内置字典，节名为小写且不带括号的 GUID
fn dictionary() -> &'static HashMap<String, Section> {
    static DIC: OnceLock<HashMap<String, Section>> = OnceLock::new();
    DIC.get_or_init(|| parse_ini(include_str!("../../assets/dic/GuidInfosDic.ini")))
}

fn parse_ini(source: &str) -> HashMap<String, Section> {
    let mut sections: HashMap<String, Section> = HashMap::new();
    let mut current = String::new();
    for line in source.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = name.trim().to_lowercase();
        } else if let Some((key, value)) = line.split_once('=') {
            if !value.trim().is_empty() {
                sections
                    .entry(current.clone())
                    .or_default()
                    .insert(key.trim().to_string(), value.trim().to_string());
            }
        }
    }
    sections
}

fn lookup(guid: &str, key: &str) -> Option<&'static str> {
    dictionary().get(guid)?.get(key).map(String::as_str)
}

/// 规范化 GUID：去括号、转小写；格式不对返回 None
pub fn parse(value: &str) -> Option<String> {
    let value = value.trim().trim_start_matches('{').trim_end_matches('}');
    let groups: Vec<&str> = value.split('-').collect();
    let valid = groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, len)| {
            g.len() == len && g.bytes().all(|b| b.is_ascii_hexdigit())
        });
    let guid = value.to_lowercase();
    (valid && guid != "00000000-0000-0000-0000-000000000000").then_some(guid)
}

/// 注册表中使用的带括号形式
pub fn braced(guid: &str) -> String {
    format!("{{{guid}}}")
}

/// COM 类对应的 dll / exe 文件
pub fn file_path(guid: &str) -> Option<String> {
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    if let Some(hit) = CACHE.lock().get_or_insert_default().get(guid) {
        return hit.clone();
    }
    let path = find_file(guid);
    CACHE
        .lock()
        .get_or_insert_default()
        .insert(guid.to_string(), path.clone());
    path
}

fn find_file(guid: &str) -> Option<String> {
    if let Some(package) = lookup(guid, "UwpName") {
        return uwp::class_file(package, guid);
    }
    for root in CLSID_PATHS {
        for server in ["InprocServer32", "LocalServer32"] {
            let key = format!(r"{root}\{}\{server}", braced(guid));
            // .NET 写的扩展，真实文件在 CodeBase 里，默认值只是 mscoree.dll
            if let Some(base) = reg::get_string(&key, "CodeBase") {
                let path = base.replace("file:///", "").replace('/', "\\");
                if Path::new(&path).is_file() {
                    return Some(path);
                }
            }
            if let Some(path) = reg::get_string(&key, "").and_then(|v| text::extract_file(&v)) {
                return Some(path);
            }
        }
    }
    None
}

/// 菜单名称：字典 → COM 注册名 → 文件说明 → 文件名。
/// 字典里的 Text 是中文，非中文界面先用 `<语言>-Text` 和程序自己注册的名称，都没有才退回中文
pub fn name(guid: &str) -> Option<String> {
    let chinese = crate::i18n::chinese();
    let culture = lookup(guid, &format!("{}-Text", crate::i18n::current())).map(str::to_string);
    let from_dic = lookup(guid, "ResText")
        .and_then(|t| text::resolve(&absolute_resource(guid, t)))
        .or(culture)
        .or_else(|| chinese.then(|| lookup(guid, "zh-CN-Text").map(str::to_string)).flatten())
        .or_else(|| chinese.then(|| lookup(guid, "Text").and_then(text::resolve)).flatten());
    if from_dic.is_some() {
        return from_dic;
    }
    registered_name(guid).or_else(|| lookup(guid, "zh-CN-Text").or(lookup(guid, "Text")).and_then(text::resolve))
}

/// COM 注册名 → 文件说明 → 文件名
fn registered_name(guid: &str) -> Option<String> {
    for root in CLSID_PATHS {
        for value in ["LocalizedString", "InfoTip", ""] {
            let key = format!(r"{root}\{}", braced(guid));
            if let Some(t) = reg::get_string(&key, value).and_then(|t| text::resolve(&t)) {
                return Some(t);
            }
        }
    }
    let file = file_path(guid)?;
    win32::file_description(&file).or_else(|| {
        Path::new(&file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    })
}

/// 图标位置，形如 `路径,序号`
pub fn icon(guid: &str) -> Option<String> {
    match lookup(guid, "Icon") {
        Some(icon) => Some(absolute(guid, icon)),
        None => file_path(guid),
    }
}

/// 还原字典中带 `@` 的相对资源路径
fn absolute_resource(guid: &str, value: &str) -> String {
    let Some(rest) = value.strip_prefix('@') else {
        return value.to_string();
    };
    // UWP 资源：用 `*` 代替带版本号的包名
    if let Some(tail) = rest.strip_prefix("{*?ms-resource://") {
        let package = lookup(guid, "UwpName").and_then(uwp::package_full_name);
        return format!("@{{{}?ms-resource://{tail}", package.unwrap_or_default());
    }
    format!("@{}", absolute(guid, rest))
}

/// 还原字典中的相对路径：`*` 为文件自身，`.\` 为所在目录，`..\` 为上级目录
fn absolute(guid: &str, value: &str) -> String {
    let relative = value.starts_with('*') || value.starts_with(r".\") || value.starts_with(r"..\");
    let Some(file) = relative.then(|| file_path(guid)).flatten() else {
        return value.to_string();
    };
    if let Some(rest) = value.strip_prefix('*') {
        return format!("{file}{rest}");
    }
    let mut dir = Path::new(&file).parent();
    let mut rest = value.strip_prefix(r".\").unwrap_or(value);
    while let Some(next) = rest.strip_prefix(r"..\") {
        dir = dir.and_then(Path::parent);
        rest = next;
    }
    match dir {
        Some(dir) => format!(r"{}\{rest}", dir.display().to_string().trim_end_matches('\\')),
        None => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_guid() {
        let g = "00021401-0000-0000-c000-000000000046";
        assert_eq!(parse("{00021401-0000-0000-C000-000000000046}").as_deref(), Some(g));
        assert_eq!(parse("hello"), None);
        assert_eq!(parse("{00000000-0000-0000-0000-000000000000}"), None);
    }

    #[test]
    fn dictionary_is_loaded() {
        assert!(dictionary().len() > 50);
        assert_eq!(
            lookup("20d04fe0-3aea-1069-a2d8-08002b30309d", "Icon"),
            Some("imageres.dll, -109")
        );
    }
}
