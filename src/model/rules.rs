//! 右键拖拽菜单与 GUID 锁
//!
//! - 右键拖拽：按住右键拖动文件、松手后弹出的菜单。系统自带“复制到当前位置”等几项，
//!   第三方扩展登记在 4 处 `ShellEx\DragDropHandlers` 下，禁用方式与右键菜单扩展相同（父项名前加 `-`）。
//! - GUID 锁：把扩展的 GUID 写进系统屏蔽列表，资源管理器在任何地方都不再加载它。
//!   本程序禁用 Win11 新式菜单时也写这个列表，所以那些项同样会出现在这里。
//!
//! 规则与 ContextMenuManager 的 DragDrop 场景、GuidBlockedList 一致。

use super::menu::{self, Icon, Kind, MenuItem, Position};
use super::stage::{Row, Stage};
use super::{guid, reg, text, uwp};
use std::io::{self, Error};

const DRAG: &str = "DragDropHandlers";

/// 右键拖拽扩展的 4 个登记位置及显示名，按列表中的显示顺序排列
pub const DRAG_SOURCES: [(&str, &str); 4] = [
    ("AllFilesystemObjects", "所有对象"),
    ("Folder", "文件夹"),
    ("Directory", "目录"),
    ("Drive", "磁盘分区"),
];

/// 快捷方式“打开”功能对应的扩展：锁定后所有快捷方式都会打不开
const LNK_OPEN_GUID: &str = "00021401-0000-0000-c000-000000000046";

fn shell_ex(source: &str) -> String {
    format!(r"HKEY_CLASSES_ROOT\{source}\ShellEx")
}

/// 某个右键拖拽扩展登记在哪个位置（返回 DRAG_SOURCES 里的显示名）
pub fn drag_source(item: &MenuItem) -> Option<&'static str> {
    let lower = item.path.to_lowercase();
    DRAG_SOURCES
        .iter()
        .find(|(key, _)| lower.starts_with(&shell_ex(key).to_lowercase()))
        .map(|(_, title)| crate::i18n::tr(title))
}

/// 模拟右键拖拽菜单：系统项 → 按登记位置分组的扩展 → 取消
pub fn load_drag() -> Stage {
    let system = |text: &str| Row::Line { text: text.into(), submenu: false, icon: None, item: None };
    let mut items = vec![];
    let mut rows = vec![system(t!("复制到当前位置")), system(t!("移动到当前位置")), system(t!("在当前位置创建快捷方式"))];
    for (key, title) in DRAG_SOURCES {
        let title = crate::i18n::tr(title);
        let group = menu::load_handlers(&shell_ex(key), DRAG);
        // 空分组也显示标题，让用户知道这个位置查过了
        rows.push(Row::Header(if group.is_empty() { t!("{}（无）", title) } else { title.into() }));
        for it in group {
            rows.push(Row::Line { text: it.name.clone(), submenu: false, icon: None, item: Some(it.id.clone()) });
            items.push(it);
        }
    }
    rows.push(Row::Separator);
    rows.push(system(t!("取消")));
    Stage { items, rows, ..Default::default() }
}

/// 按 GUID 添加一个右键拖拽扩展，返回新项的标识
pub fn add_drag(value: &str, source: &str) -> io::Result<String> {
    let id = guid::parse(value).ok_or(Error::other(t!("GUID 格式不对，应形如 {xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}")))?;
    let (key, _) = DRAG_SOURCES
        .iter()
        // 表单里传来的是当前语言的显示名
        .find(|(k, t)| k.eq_ignore_ascii_case(source) || crate::i18n::tr(t) == source)
        .ok_or(Error::other(t!("请选择登记位置")))?;
    let base = shell_ex(key);
    if menu::load_handlers(&base, DRAG).iter().any(|it| it.guid() == Some(id.as_str())) {
        return Err(Error::other(t!("该位置已经有这个扩展了")));
    }
    let braced = guid::braced(&id);
    reg::insert(&format!(r"{base}\{DRAG}\{braced}"), |k| k.set_value("", &braced))?;
    // 与 load_handlers 生成的标识保持一致：ShellEx 路径 + 小写项名
    Ok(format!(r"{base}\{}", braced.to_lowercase()))
}

/// GUID 锁列表。两处登记合并显示，同一 GUID 只列一次
pub fn load_blocked() -> Stage {
    let packaged = uwp::menus();
    let mut items: Vec<MenuItem> = vec![];
    for path in menu::BLOCKED {
        let Ok(key) = reg::open(path) else { continue };
        for (value, _) in key.enum_values().flatten() {
            if value.is_empty() || items.iter().any(|it| it.id.eq_ignore_ascii_case(&value)) {
                continue;
            }
            items.push(blocked_entry(&value, &packaged));
        }
    }
    let rows = items
        .iter()
        .map(|it| Row::Line { text: it.name.clone(), submenu: false, icon: None, item: Some(it.id.clone()) })
        .collect();
    Stage { items, rows, ..Default::default() }
}

fn blocked_entry(value: &str, packaged: &[uwp::PackagedMenu]) -> MenuItem {
    let parsed = guid::parse(value);
    // 新式菜单的名称和图标由程序包清单提供，字典里多半没有
    let package = parsed.as_ref().and_then(|g| packaged.iter().find(|m| m.guid.eq_ignore_ascii_case(g)));
    let (kind, name, file, icon) = match (&parsed, package) {
        (Some(g), Some(m)) => (
            Kind::Packaged { guid: g.clone() },
            m.name.clone(),
            m.file.clone(),
            m.logo.clone().or(m.file.clone()).map(Icon::File),
        ),
        (Some(g), None) => {
            let file = guid::file_path(g);
            let icon = guid::icon(g)
                .map(|v| {
                    let (f, i) = text::parse_icon(&v);
                    Icon::Resource(f, i)
                })
                .or_else(|| file.clone().map(Icon::File));
            (Kind::ShellEx { guid: g.clone() }, guid::name(g).unwrap_or_else(|| t!("未知扩展").into()), file, icon)
        }
        (None, _) => (Kind::Shell, t!("GUID 格式错误").into(), None, None),
    };
    MenuItem {
        // 用原始值作标识，解锁时按它删除，格式不对的值也能清掉
        id: value.into(),
        kind,
        name: text::strip_mnemonic(&name),
        path: blocked_at(value).unwrap_or_default(),
        file,
        command: None,
        icon,
        custom_icon: false,
        enabled: true,
        multi: false,
        position: Position::Default,
        flags: vec![],
    }
}

/// 登记了该值的屏蔽列表位置（第一个）
fn blocked_at(value: &str) -> Option<String> {
    menu::BLOCKED.iter().find(|p| reg::has_value(p, value)).map(|p| p.to_string())
}

/// 两处屏蔽列表中哪些登记了该值，供详情栏显示
pub fn blocked_places(value: &str) -> Vec<&'static str> {
    menu::BLOCKED
        .iter()
        .zip([t!("本机"), t!("当前用户")])
        .filter(|(p, _)| reg::has_value(p, value))
        .map(|(_, t)| t)
        .collect()
}

/// 加入 GUID 锁，返回列表中的标识
pub fn block(value: &str) -> io::Result<String> {
    let id = guid::parse(value).ok_or(Error::other(t!("GUID 格式不对，应形如 {xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}")))?;
    if id == LNK_OPEN_GUID {
        return Err(Error::other(t!("这是快捷方式的“打开”功能，锁定后所有快捷方式都会打不开")));
    }
    if menu::is_blocked(&id) {
        return Err(Error::other(t!("这个 GUID 已经锁定了")));
    }
    let name = guid::braced(&id);
    for path in menu::BLOCKED {
        reg::create(path)?;
        reg::set_string(path, &name, "")?;
    }
    Ok(name)
}

/// 解除 GUID 锁。`value` 为列表中的原始值，大小写和括号可能与本程序写入的不同，逐个按原名删除
pub fn unblock(value: &str) -> io::Result<()> {
    let target = guid::parse(value);
    for path in menu::BLOCKED {
        let Ok(key) = reg::open(path) else { continue };
        let names: Vec<String> = key
            .enum_values()
            .flatten()
            .map(|(n, _)| n)
            .filter(|n| n.eq_ignore_ascii_case(value) || target.is_some() && guid::parse(n) == target)
            .collect();
        for n in names {
            reg::delete_value(path, &n)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_handlers_toggle_like_context_handlers() -> io::Result<()> {
        let root = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\drag{}", std::process::id());
        let base = format!(r"{root}\ShellEx");
        let g = "{11111111-2222-3333-4444-555555555555}";
        reg::insert(&format!(r"{base}\{DRAG}\{g}"), |k| k.set_value("", &g))?;
        let items = menu::load_handlers(&base, DRAG);
        assert_eq!(items.len(), 1);
        assert!(items[0].enabled);
        menu::set_enabled(&items[0], false)?;
        assert!(reg::exists(&format!(r"{base}\-{DRAG}\{g}")));
        let after = menu::load_handlers(&base, DRAG);
        assert_eq!(after[0].id, items[0].id);
        assert!(!after[0].enabled);
        menu::set_enabled(&after[0], true)?;
        assert!(menu::load_handlers(&base, DRAG)[0].enabled);
        menu::delete(&menu::load_handlers(&base, DRAG)[0], false)?;
        assert!(menu::load_handlers(&base, DRAG).is_empty());
        reg::delete_tree(&root)
    }

    #[test]
    fn guid_lock_rejects_bad_input() {
        assert!(block("hello").is_err());
        assert!(block(LNK_OPEN_GUID).is_err());
        assert!(add_drag("hello", "Folder").is_err());
        assert!(add_drag("{11111111-2222-3333-4444-555555555555}", "不存在").is_err());
    }
}
