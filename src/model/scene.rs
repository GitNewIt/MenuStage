//! 菜单场景：右键点的是什么，对应哪些注册表位置

use crate::model::reg;

/// 顶部大类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Common,
    FileType,
    Settings,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Common, Group::FileType, Group::Settings];

    pub fn title(self) -> &'static str {
        match self {
            Group::Common => "常用场景",
            Group::FileType => "文件类型",
            Group::Settings => "程序设置",
        }
    }

    pub fn scenes(self) -> &'static [Scene] {
        use Scene::*;
        match self {
            Group::Common => &[
                File, Folder, Directory, Background, Desktop, Drive, AllObjects, Computer,
                RecycleBin, Library,
            ],
            Group::FileType => &[LnkFile, UwpLnk, ExeFile, UnknownType],
            Group::Settings => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    File,
    Folder,
    Directory,
    Background,
    Desktop,
    Drive,
    AllObjects,
    Computer,
    RecycleBin,
    Library,
    LnkFile,
    UwpLnk,
    ExeFile,
    UnknownType,
}

impl Scene {
    pub fn title(self) -> &'static str {
        match self {
            Scene::File => "文件",
            Scene::Folder => "文件夹",
            Scene::Directory => "目录",
            Scene::Background => "目录背景",
            Scene::Desktop => "桌面背景",
            Scene::Drive => "磁盘分区",
            Scene::AllObjects => "所有对象",
            Scene::Computer => "此电脑",
            Scene::RecycleBin => "回收站",
            Scene::Library => "库",
            Scene::LnkFile => "快捷方式",
            Scene::UwpLnk => "UWP 应用",
            Scene::ExeFile => "exe 程序",
            Scene::UnknownType => "未知格式",
        }
    }

    /// 一句话说明右键点哪里会出现这些菜单
    pub fn hint(self) -> &'static str {
        match self {
            Scene::File => "右键任意类型的文件",
            Scene::Folder => "右键任意文件夹，包括磁盘和库等虚拟文件夹",
            Scene::Directory => "右键磁盘上的普通文件夹",
            Scene::Background => "在文件夹空白处或桌面空白处右键",
            Scene::Desktop => "在桌面空白处右键",
            Scene::Drive => "右键磁盘驱动器",
            Scene::AllObjects => "右键文件或文件夹",
            Scene::Computer => "右键“此电脑”图标",
            Scene::RecycleBin => "右键“回收站”图标",
            Scene::Library => "右键库，或在库的空白处右键",
            Scene::LnkFile => "右键 .lnk 快捷方式",
            Scene::UwpLnk => "右键应用商店程序的快捷方式",
            Scene::ExeFile => "右键 .exe 程序",
            Scene::UnknownType => "右键没有关联打开方式的文件",
        }
    }

    /// Segoe Fluent Icons / MDL2 图标字符
    pub fn glyph(self) -> &'static str {
        match self {
            Scene::File => "\u{E8A5}",
            Scene::Folder => "\u{E8B7}",
            Scene::Directory => "\u{E838}",
            Scene::Background => "\u{E7C3}",
            Scene::Desktop => "\u{E7F4}",
            Scene::Drive => "\u{EDA2}",
            Scene::AllObjects => "\u{E71D}",
            Scene::Computer => "\u{E977}",
            Scene::RecycleBin => "\u{E74D}",
            Scene::Library => "\u{E8F1}",
            Scene::LnkFile => "\u{E71B}",
            Scene::UwpLnk => "\u{E719}",
            Scene::ExeFile => "\u{E756}",
            Scene::UnknownType => "\u{E9CE}",
        }
    }

    /// 该场景对应的注册表位置，其下的 `shell` 与 `ShellEx` 就是菜单项
    pub fn paths(self) -> Vec<String> {
        let root = |p: &str| format!(r"HKEY_CLASSES_ROOT\{p}");
        // 扩展名当前关联的文件类型，如 .lnk → lnkfile
        let open_mode = |ext: &str| reg::get_string(&root(ext), "").filter(|v| !v.is_empty());
        match self {
            Scene::File => vec![root("*")],
            Scene::Folder => vec![root("Folder")],
            Scene::Directory => vec![root("Directory")],
            Scene::Background => vec![root(r"Directory\Background")],
            Scene::Desktop => vec![root("DesktopBackground")],
            Scene::Drive => vec![root("Drive")],
            Scene::AllObjects => vec![root("AllFilesystemObjects")],
            Scene::Computer => vec![root(r"CLSID\{20D04FE0-3AEA-1069-A2D8-08002B30309D}")],
            Scene::RecycleBin => vec![root(r"CLSID\{645FF040-5081-101B-9F08-00AA002F954E}")],
            Scene::Library => vec![
                root("LibraryFolder"),
                root(r"LibraryFolder\Background"),
                root("UserLibraryFolder"),
            ],
            Scene::LnkFile => vec![root(&open_mode(".lnk").unwrap_or("lnkfile".into()))],
            Scene::UwpLnk => vec![root("Launcher.ImmersiveApplication")],
            Scene::ExeFile => vec![
                root(r"SystemFileAssociations\.exe"),
                root(&open_mode(".exe").unwrap_or("exefile".into())),
            ],
            Scene::UnknownType => vec![root("Unknown")],
        }
    }

    /// 新式菜单清单中的场景名；星号表示文件，不含文件夹
    pub fn packaged_type(self) -> Option<&'static str> {
        Some(match self {
            Scene::File => "*",
            Scene::Folder => "Folder",
            Scene::Directory => "Directory",
            Scene::Background => r"Directory\Background",
            Scene::Desktop => "DesktopBackground",
            Scene::Drive => "Drive",
            Scene::AllObjects => "AllFilesystemObjects",
            Scene::Library => "LibraryFolder",
            Scene::ExeFile => ".exe",
            Scene::LnkFile => ".lnk",
            _ => return None,
        })
    }
}
