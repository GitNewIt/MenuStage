//! 菜单项的加载与修改
//!
//! 系统里的右键菜单有三种来源，禁用方式各不相同：
//! - Shell：`shell\项名` 下的一条命令。写入系统认可的隐藏标记来禁用；
//! - ShellEx：`ShellEx\ContextMenuHandlers\项名` 指向一个 COM 扩展。移动到 `-ContextMenuHandlers` 来禁用；
//! - 新式菜单：程序包清单声明。把 GUID 写进系统屏蔽列表来禁用。
//!
//! 标记与位置和 ContextMenuManager 保持一致，两个程序互相认得对方的禁用状态。

use crate::model::scene::{Scene, Subject};
use crate::model::{backup, guid, reg, text, uwp};
use std::io;

/// 右键菜单扩展的登记位置；右键拖拽扩展登记在 `DragDropHandlers`。禁用时都是在项名前加 `-`
pub(super) const HANDLERS: &str = "ContextMenuHandlers";
/// 快捷方式“打开”功能对应的扩展，禁用后所有快捷方式都会打不开
const LNK_OPEN_GUID: &str = "00021401-0000-0000-c000-000000000046";
/// 一个不存在的系统功能编号：系统查不到该功能，便会隐藏菜单项（Win10 1703 起有效）
const HIDE_VELOCITY_ID: u32 = 0x639bc8;
const POLICY: &str = r"Microsoft\Windows\CurrentVersion\Policies\Explorer";
/// 屏蔽列表（GUID 锁），系统级与用户级两处都写
pub(super) const BLOCKED: [&str; 2] = [
    r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked",
    r"HKEY_CURRENT_USER\SOFTWARE\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Shell,
    ShellEx { guid: String },
    Packaged { guid: String },
    /// 由资源管理器策略控制的系统内置项；任一值为 1 即隐藏
    Policy {
        values: &'static [&'static str],
        /// 它在真实菜单中的文本开头，用于对应
        lines: &'static [&'static str],
    },
}

/// 图标来源
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Icon {
    /// dll/exe 中的第几个图标
    Resource(String, i32),
    /// 直接取文件在资源管理器中的图标（图片文件则取图片本身）
    File(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Default,
    Top,
    Bottom,
}

/// Shell 菜单的附加属性：值存在即生效
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Extended,
    OnlyInExplorer,
    NoWorkingDirectory,
    NeverDefault,
    ShowDisabled,
}

impl Flag {
    pub const ALL: [Flag; 5] = [
        Flag::Extended,
        Flag::OnlyInExplorer,
        Flag::NoWorkingDirectory,
        Flag::NeverDefault,
        Flag::ShowDisabled,
    ];

    fn value_name(self) -> &'static str {
        match self {
            Flag::Extended => "Extended",
            Flag::OnlyInExplorer => "OnlyInBrowserWindow",
            Flag::NoWorkingDirectory => "NoWorkingDirectory",
            Flag::NeverDefault => "NeverDefault",
            Flag::ShowDisabled => "ShowAsDisabledIfHidden",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Flag::Extended => t!("按住 Shift 才显示"),
            Flag::OnlyInExplorer => t!("仅在资源管理器窗口显示"),
            Flag::NoWorkingDirectory => t!("不使用所处目录信息"),
            Flag::NeverDefault => t!("从不作为双击默认命令"),
            Flag::ShowDisabled => t!("禁用时灰显而不隐藏"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MenuItem {
    /// 稳定标识。ShellEx 启用与禁用时路径不同，因此不能直接用 `path`
    pub id: String,
    pub kind: Kind,
    /// 显示名称
    pub name: String,
    /// 注册表位置
    pub path: String,
    /// 负责该菜单的文件
    pub file: Option<String>,
    /// 命令行（仅 Shell 一级菜单）
    pub command: Option<String>,
    pub icon: Option<Icon>,
    /// 是否单独设置过图标（决定能否“清除图标”）
    pub custom_icon: bool,
    pub enabled: bool,
    /// 是否为多级菜单
    pub multi: bool,
    pub position: Position,
    pub flags: Vec<Flag>,
}

impl MenuItem {
    pub fn guid(&self) -> Option<&str> {
        match &self.kind {
            Kind::ShellEx { guid } | Kind::Packaged { guid } => Some(guid),
            _ => None,
        }
    }

    pub fn is_shell(&self) -> bool {
        self.kind == Kind::Shell
    }

    /// 是否为“打开”菜单：误禁用会导致文件或文件夹打不开
    pub fn is_open(&self) -> bool {
        match &self.kind {
            Kind::Shell => reg::key_name(&self.path).eq_ignore_ascii_case("open"),
            Kind::ShellEx { guid } => guid == LNK_OPEN_GUID,
            _ => false,
        }
    }

    /// 新式菜单的 COM 类由整个程序共用，删除会破坏程序；策略项没有可删的东西
    pub fn can_delete(&self) -> bool {
        matches!(self.kind, Kind::Shell | Kind::ShellEx { .. })
    }

    /// 修改后是否要重启资源管理器才生效
    pub fn needs_explorer_restart(&self) -> bool {
        matches!(self.kind, Kind::Packaged { .. } | Kind::Policy { .. })
    }

    pub fn kind_title(&self) -> &'static str {
        match self.kind {
            Kind::Shell if self.multi => t!("命令菜单（多级）"),
            Kind::Shell => t!("命令菜单"),
            Kind::ShellEx { .. } => t!("程序扩展菜单"),
            Kind::Packaged { .. } => t!("Win11 新式菜单"),
            Kind::Policy { .. } => t!("系统内置菜单"),
        }
    }
}

// ==================== 加载 ====================

/// 加载与某个对象有关的全部菜单项，按系统的优先级排列（较慢，应在后台线程调用）
pub fn load(subject: &Subject) -> Vec<MenuItem> {
    let mut items = Vec::new();
    for path in subject.sources() {
        items.extend(load_shell(&format!(r"{path}\shell")));
        items.extend(load_handlers(&format!(r"{path}\ShellEx"), HANDLERS));
    }
    load_packaged(&subject.packaged_types(), &mut items);
    items.extend(load_policy(subject.scene));
    items
}

fn load_shell(shell: &str) -> Vec<MenuItem> {
    reg::sub_keys(shell)
        .iter()
        .map(|name| read_shell(&format!(r"{shell}\{name}")))
        .collect()
}

/// 读取一个 Shell 菜单项
pub(super) fn read_shell(path: &str) -> MenuItem {
    let multi = reg::has_value(path, "SubCommands")
        || reg::get_string(path, "ExtendedSubCommandsKey").is_some_and(|v| !v.is_empty());
    let command_path = format!(r"{path}\command");
    let command = (!multi).then(|| reg::get_string(&command_path, "")).flatten();

    // 有些系统菜单没有命令行，而是交给某个 COM 类处理
    let handler = [
        (command_path.as_str(), "DelegateExecute"),
        (&format!(r"{path}\DropTarget"), "CLSID"),
        (path, "ExplorerCommandHandler"),
    ]
    .iter()
    .find_map(|(key, value)| guid::parse(&reg::get_string(key, value)?));
    let file = handler
        .and_then(|g| guid::file_path(&g))
        .or_else(|| text::extract_file(command.as_deref()?));

    let icon_value = reg::get_string(path, "Icon");
    let icon = match icon_value.as_deref().map(str::trim) {
        Some(v) if !v.is_empty() => {
            let (file, index) = text::parse_icon(v);
            Some(Icon::Resource(file, index))
        }
        // 盾牌图标只在没有设置 Icon 时才生效
        None if reg::has_value(path, "HasLUAShield") => {
            Some(Icon::Resource("imageres.dll".into(), -78))
        }
        _ => file.clone().map(Icon::File),
    };

    MenuItem {
        id: path.to_string(),
        kind: Kind::Shell,
        name: text::strip_mnemonic(&shell_name(path, multi)),
        path: path.to_string(),
        file,
        command,
        icon,
        custom_icon: icon_value.is_some(),
        enabled: shell_enabled(path),
        multi,
        position: match reg::get_string(path, "Position").map(|p| p.to_lowercase()).as_deref() {
            Some("top") => Position::Top,
            Some("bottom") => Position::Bottom,
            _ => Position::Default,
        },
        flags: Flag::ALL
            .into_iter()
            .filter(|f| reg::has_value(path, f.value_name()))
            .collect(),
    }
}

/// 名称优先级：MUIVerb → 默认值（多级菜单不支持）→ 系统保留项名 → 项名
fn shell_name(path: &str, multi: bool) -> String {
    let named = |value| reg::get_string(path, value).and_then(|t| text::resolve(&t));
    if let Some(name) = named("MUIVerb") {
        return name;
    }
    if let Some(name) = (!multi).then(|| named("")).flatten() {
        return name;
    }
    let key = reg::key_name(path);
    // open、edit 等保留项名由系统翻译，文本在 windows.storage.dll 里
    let resource = match key.to_lowercase().as_str() {
        "open" => 8496,
        "edit" => 8516,
        "print" => 8497,
        "find" => 8503,
        "play" => 8498,
        "runas" => 8505,
        "explore" => 8502,
        "preview" => 8499,
        _ => return key.to_string(),
    };
    text::resolve(&format!("@windows.storage.dll,-{resource}")).unwrap_or(key.to_string())
}

/// CommandFlags 含 ECF_ISSEPARATOR（8）时，系统把该项当作分隔线，不会显示成菜单
fn hidden_by_command_flags(path: &str) -> bool {
    reg::get_dword(path, "CommandFlags").is_some_and(|v| v % 16 >= 8)
}

fn shell_enabled(path: &str) -> bool {
    reg::get_dword(path, "HideBasedOnVelocityId") != Some(HIDE_VELOCITY_ID)
        && !reg::has_value(path, "LegacyDisable")
        && !reg::has_value(path, "ProgrammaticAccessOnly")
        && !hidden_by_command_flags(path)
}

/// 读取 `shell_ex` 下某类扩展（`part` 为 ContextMenuHandlers 或 DragDropHandlers），启用的和禁用的都列出
pub(super) fn load_handlers(shell_ex: &str, part: &str) -> Vec<MenuItem> {
    let mut items: Vec<MenuItem> = Vec::new();
    let off = format!("-{part}");
    for (part, enabled) in [(part, true), (off.as_str(), false)] {
        for key in reg::sub_keys(&format!(r"{shell_ex}\{part}")) {
            let path = format!(r"{shell_ex}\{part}\{key}");
            let id = format!(r"{shell_ex}\{}", key.to_lowercase());
            // 同名项同时存在于两处时以启用的为准
            if items.iter().any(|i| i.id == id) {
                continue;
            }
            // GUID 可能写在默认值里，也可能就是项名
            let default = reg::get_string(&path, "");
            let Some(guid) = default
                .as_deref()
                .and_then(guid::parse)
                .or_else(|| guid::parse(&key))
            else {
                continue;
            };
            let fallback = if guid::parse(&key).is_some() {
                default.filter(|d| !d.is_empty()).unwrap_or(key)
            } else {
                key
            };
            items.push(MenuItem {
                id,
                name: text::strip_mnemonic(&guid::name(&guid).unwrap_or(fallback)),
                path,
                file: guid::file_path(&guid),
                icon: guid::icon(&guid).map(|v| {
                    let (file, index) = text::parse_icon(&v);
                    Icon::Resource(file, index)
                }),
                enabled,
                kind: Kind::ShellEx { guid },
                command: None,
                custom_icon: false,
                multi: false,
                position: Position::Default,
                flags: Vec::new(),
            });
        }
    }
    // 启用与禁用分处两个父项，按标识排序后切换开关时条目不会跳位置
    items.sort_by(|a, b| a.id.cmp(&b.id));
    items
}

fn load_packaged(types: &[String], items: &mut Vec<MenuItem>) {
    let mut seen: Vec<String> = Vec::new();
    for menu in uwp::menus() {
        // 同一个类可能声明多个菜单，但开关按 GUID 生效，所以同场景只列一次
        let related = types.iter().any(|t| t.eq_ignore_ascii_case(&menu.item_type));
        if !related || seen.contains(&menu.guid) {
            continue;
        }
        seen.push(menu.guid.clone());
        items.push(MenuItem {
            id: format!("packaged:{}", menu.guid),
            name: menu.name,
            path: uwp::class_path(&menu.package, &menu.guid),
            icon: menu.logo.or(menu.file.clone()).map(Icon::File),
            file: menu.file,
            enabled: !is_blocked(&menu.guid),
            kind: Kind::Packaged { guid: menu.guid },
            command: None,
            custom_icon: false,
            multi: false,
            position: Position::Default,
            flags: Vec::new(),
        });
    }
}

/// 该 GUID 是否在屏蔽列表（GUID 锁）里
pub fn is_blocked(id: &str) -> bool {
    BLOCKED.iter().any(|p| reg::has_value(p, &guid::braced(id)))
}

fn policy_paths() -> [String; 2] {
    [
        format!(r"HKEY_LOCAL_MACHINE\SOFTWARE\{POLICY}"),
        format!(r"HKEY_CURRENT_USER\SOFTWARE\{POLICY}"),
    ]
}

fn load_policy(scene: Scene) -> Option<MenuItem> {
    type Names = &'static [&'static str];
    let (name, values, lines, icon): (&str, Names, Names, i32) = match scene {
        Scene::Background => (
            t!("自定义文件夹(F)..."),
            &["NoCustomizeThisFolder", "NoCustomizeWebView"],
            &["自定义文件夹"],
            -3,
        ),
        Scene::Computer => (
            t!("映射与断开网络驱动器"),
            &["NoNetConnectDisconnect"],
            &["映射网络驱动器", "断开网络驱动器"],
            -33,
        ),
        Scene::RecycleBin => (t!("回收站属性"), &["NoPropertiesRecycleBin"], &["属性"], -55),
        _ => return None,
    };
    let hidden = policy_paths()
        .iter()
        .any(|p| values.iter().any(|v| reg::get_dword(p, v) == Some(1)));
    let [machine, _] = policy_paths();
    Some(MenuItem {
        id: format!("policy:{}", values[0]),
        kind: Kind::Policy { values, lines },
        name: name.into(),
        path: machine,
        file: None,
        command: None,
        icon: Some(Icon::Resource("imageres.dll".into(), icon)),
        custom_icon: false,
        enabled: !hidden,
        multi: false,
        position: Position::Default,
        flags: Vec::new(),
    })
}

// ==================== 修改 ====================

/// 启用或禁用
pub fn set_enabled(item: &MenuItem, enabled: bool) -> io::Result<()> {
    match &item.kind {
        Kind::Shell => set_shell_enabled(&item.path, enabled),
        Kind::ShellEx { .. } => {
            let target = counterpart(&item.path);
            // 列表里看到的状态可能已过时，目标状态已达成就不再移动
            let currently = !reg::key_name(reg::parent(&item.path)).starts_with('-');
            if currently == enabled {
                return Ok(());
            }
            reg::move_tree(&item.path, &target)
        }
        Kind::Packaged { guid } => {
            let name = guid::braced(guid);
            for path in BLOCKED {
                if enabled {
                    reg::delete_value(path, &name)?;
                } else {
                    reg::create(path)?;
                    reg::set_string(path, &name, "")?;
                }
            }
            Ok(())
        }
        Kind::Policy { values, .. } => {
            for path in policy_paths() {
                if !enabled {
                    reg::create(&path)?;
                }
                for value in *values {
                    if enabled {
                        reg::delete_value(&path, value)?;
                    } else {
                        reg::set_dword(&path, value, 1)?;
                    }
                }
            }
            Ok(())
        }
    }
}

fn set_shell_enabled(path: &str, enabled: bool) -> io::Result<()> {
    let clear_legacy = || -> io::Result<()> {
        reg::delete_value(path, "LegacyDisable")?;
        reg::delete_value(path, "ProgrammaticAccessOnly")?;
        if hidden_by_command_flags(path) {
            reg::delete_value(path, "CommandFlags")?;
        }
        Ok(())
    };
    if enabled {
        reg::delete_value(path, "HideBasedOnVelocityId")?;
        return clear_legacy();
    }
    reg::set_dword(path, "HideBasedOnVelocityId", HIDE_VELOCITY_ID)?;
    if reg::has_value(path, Flag::ShowDisabled.value_name()) {
        // “灰显”只认 HideBasedOnVelocityId，其余标记会让它彻底消失
        return clear_legacy();
    }
    // “在新窗口中打开”若写入 LegacyDisable，任务栏图标和 Win+E 会出错
    let open_new_window = r"HKEY_CLASSES_ROOT\Folder\shell\opennewwindow";
    if !path.to_lowercase().starts_with(&open_new_window.to_lowercase()) {
        reg::set_string(path, "LegacyDisable", "")?;
    }
    reg::set_string(path, "ProgrammaticAccessOnly", "")
}

/// ShellEx 项在另一种状态下的路径：父项名前有 `-` 的去掉，没有的加上
fn counterpart(path: &str) -> String {
    let parent = reg::key_name(reg::parent(path));
    let other = match parent.strip_prefix('-') {
        Some(on) => on.to_string(),
        None => format!("-{parent}"),
    };
    format!(r"{}\{other}\{}", reg::parent(reg::parent(path)), reg::key_name(path))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub fn set_name(item: &MenuItem, name: &str) -> io::Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid(t!("菜单名称不能为空")));
    }
    // 系统会直接隐藏名称达到 80 个字符的菜单项
    if text::resolve(name).unwrap_or_default().encode_utf16().count() >= 80 {
        return Err(invalid(t!("菜单名称太长，需要少于 80 个字符")));
    }
    reg::set_string(&item.path, "MUIVerb", name)
}

pub fn set_command(item: &MenuItem, command: &str) -> io::Result<()> {
    if command.trim().is_empty() {
        return Err(invalid(t!("菜单命令不能为空")));
    }
    if !reg::exists(&item.path) {
        return Err(io::Error::new(io::ErrorKind::NotFound, t!("菜单项已不存在")));
    }
    let path = format!(r"{}\command", item.path);
    reg::create(&path)?;
    reg::set_string(&path, "", command.trim())
}

/// 设置图标；传 None 清除
pub fn set_icon(item: &MenuItem, location: Option<&str>) -> io::Result<()> {
    match location {
        Some(location) => reg::set_string(&item.path, "Icon", location),
        None => reg::delete_value(&item.path, "Icon"),
    }
}

pub fn set_position(item: &MenuItem, position: Position) -> io::Result<()> {
    match position {
        Position::Default => reg::delete_value(&item.path, "Position"),
        Position::Top => reg::set_string(&item.path, "Position", "top"),
        Position::Bottom => reg::set_string(&item.path, "Position", "bottom"),
    }
}

pub fn set_flag(item: &MenuItem, flag: Flag, on: bool) -> io::Result<()> {
    if on {
        reg::set_string(&item.path, flag.value_name(), "")?;
    } else {
        reg::delete_value(&item.path, flag.value_name())?;
    }
    // 灰显与隐藏使用不同的标记组合，对已禁用的项要重新写一遍
    if flag == Flag::ShowDisabled && !item.enabled {
        set_shell_enabled(&item.path, false)?;
    }
    Ok(())
}

/// 永久删除；`auto_backup` 时先导出，导出失败则不删除
pub fn delete(item: &MenuItem, auto_backup: bool) -> io::Result<()> {
    if !item.can_delete() {
        return Err(invalid(t!("该菜单不支持删除，可以改为禁用")));
    }
    if auto_backup {
        backup::export_auto(&item.path, &item.name)?;
    }
    reg::delete_tree(&item.path)?;
    if matches!(item.kind, Kind::ShellEx { .. }) {
        // 另一状态下可能还留有同名项，一并清掉，否则删除后又冒出来
        reg::delete_tree(&counterpart(&item.path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个测试使用 HKCU 下独立的临时项，结束时自动清理，绝不触碰真实菜单
    struct Sandbox(String);

    impl Sandbox {
        fn new(name: &str) -> Self {
            let path = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\{name}");
            let _ = reg::delete_tree(&path);
            reg::create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = reg::delete_tree(&self.0);
            // 最后一个测试结束时顺带删掉空的父项；非空时删除会失败，正好忽略
            let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                .delete_subkey(r"Software\MenuStageTest");
        }
    }

    fn shell_item(sandbox: &Sandbox, key: &str) -> MenuItem {
        let path = format!(r"{}\shell\{key}", sandbox.0);
        reg::create(&format!(r"{path}\command")).unwrap();
        reg::set_string(&format!(r"{path}\command"), "", r#"notepad.exe "%1""#).unwrap();
        read_shell(&path)
    }

    #[test]
    fn shell_toggle_round_trip() {
        let s = Sandbox::new("shell_toggle");
        let item = shell_item(&s, "demo");
        assert!(item.enabled);
        assert!(item.file.as_deref().unwrap().to_lowercase().ends_with("notepad.exe"));

        set_enabled(&item, false).unwrap();
        assert!(!read_shell(&item.path).enabled);
        assert!(reg::has_value(&item.path, "LegacyDisable"));

        set_enabled(&item, true).unwrap();
        assert!(read_shell(&item.path).enabled);
        for v in ["HideBasedOnVelocityId", "LegacyDisable", "ProgrammaticAccessOnly"] {
            assert!(!reg::has_value(&item.path, v), "{v} 应当已清除");
        }
    }

    #[test]
    fn show_disabled_only_uses_velocity_id() {
        let s = Sandbox::new("show_disabled");
        let item = shell_item(&s, "demo");
        set_enabled(&item, false).unwrap();
        let item = read_shell(&item.path);
        set_flag(&item, Flag::ShowDisabled, true).unwrap();
        assert!(!reg::has_value(&item.path, "LegacyDisable"));
        assert!(!read_shell(&item.path).enabled);
        set_flag(&item, Flag::ShowDisabled, false).unwrap();
        assert!(reg::has_value(&item.path, "LegacyDisable"));
    }

    #[test]
    fn shell_edits() {
        let s = Sandbox::new("shell_edits");
        let item = shell_item(&s, "demo");
        set_name(&item, "测试菜单(&T)").unwrap();
        set_command(&item, r#"calc.exe "%1""#).unwrap();
        set_icon(&item, Some("imageres.dll,-109")).unwrap();
        set_position(&item, Position::Top).unwrap();
        set_flag(&item, Flag::Extended, true).unwrap();
        let after = read_shell(&item.path);
        assert_eq!(after.name, "测试菜单(T)");
        assert_eq!(after.command.as_deref(), Some(r#"calc.exe "%1""#));
        assert_eq!(after.icon, Some(Icon::Resource("imageres.dll".into(), -109)));
        assert_eq!(after.position, Position::Top);
        assert_eq!(after.flags, vec![Flag::Extended]);
        assert!(set_name(&item, "  ").is_err());
        assert!(set_name(&item, &"长".repeat(80)).is_err());
    }

    #[test]
    fn shell_ex_moves_between_parents_and_keeps_data() {
        let s = Sandbox::new("shell_ex");
        let shell_ex = format!(r"{}\ShellEx", s.0);
        for name in ["A", "B"] {
            let key = format!(r"{shell_ex}\{HANDLERS}\{name}");
            reg::create(&format!(r"{key}\Sub")).unwrap();
            reg::set_string(&key, "", "{11111111-2222-3333-4444-555555555555}").unwrap();
            reg::set_string(&format!(r"{key}\Sub"), "keep", "me").unwrap();
        }
        let before = load_handlers(&shell_ex, HANDLERS);
        set_enabled(&before[0], false).unwrap();
        let after = load_handlers(&shell_ex, HANDLERS);
        // 顺序与标识不变，只有状态变化
        assert_eq!(after.iter().map(|i| &i.id).collect::<Vec<_>>(), before.iter().map(|i| &i.id).collect::<Vec<_>>());
        assert_eq!((after[0].enabled, after[1].enabled), (false, true));
        assert!(!reg::exists(&before[0].path));
        assert_eq!(reg::get_string(&format!(r"{}\Sub", after[0].path), "keep").as_deref(), Some("me"));
        set_enabled(&after[0], true).unwrap();
        assert!(load_handlers(&shell_ex, HANDLERS)[0].enabled);
    }

    #[test]
    fn delete_removes_only_target() {
        let s = Sandbox::new("delete");
        let a = shell_item(&s, "a");
        let b = shell_item(&s, "b");
        delete(&a, false).unwrap();
        assert!(!reg::exists(&a.path));
        assert!(reg::exists(&b.path));
        // 已删除的项不能被后续写操作“复活”
        assert!(set_name(&a, "x").is_err());
        assert!(set_command(&a, "x").is_err());
        assert!(!reg::exists(&a.path));
    }

    #[test]
    fn refuses_to_delete_top_level_keys() {
        assert!(reg::delete_tree("HKEY_CURRENT_USER").is_err());
        assert!(reg::delete_tree(r"HKEY_CURRENT_USER\Software").is_err());
    }
}
