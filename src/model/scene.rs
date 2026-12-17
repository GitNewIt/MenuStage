//! 菜单场景：右键点的是什么，涉及哪些注册表位置

use crate::model::{reg, text};
use crate::win32::{self, probe::Target};
use std::io;
use std::path::{Path, PathBuf};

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
            Group::Common => {
                &[File, Folder, Background, Desktop, Drive, Computer, RecycleBin, Library]
            }
            Group::FileType => &[LnkFile, UwpLnk, ExeFile, UnknownType],
            Group::Settings => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    File,
    Folder,
    Background,
    Desktop,
    Drive,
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
            Scene::Background => "目录背景",
            Scene::Desktop => "桌面背景",
            Scene::Drive => "磁盘分区",
            Scene::Computer => "此电脑",
            Scene::RecycleBin => "回收站",
            Scene::Library => "库",
            Scene::LnkFile => "快捷方式",
            Scene::UwpLnk => "UWP 应用",
            Scene::ExeFile => "exe 程序",
            Scene::UnknownType => "未知格式",
        }
    }

    /// Segoe Fluent Icons / MDL2 图标字符
    pub fn glyph(self) -> &'static str {
        match self {
            Scene::File => "\u{E8A5}",
            Scene::Folder => "\u{E8B7}",
            Scene::Background => "\u{E838}",
            Scene::Desktop => "\u{E7F4}",
            Scene::Drive => "\u{EDA2}",
            Scene::Computer => "\u{E977}",
            Scene::RecycleBin => "\u{E74D}",
            Scene::Library => "\u{E8F1}",
            Scene::LnkFile => "\u{E71B}",
            Scene::UwpLnk => "\u{E719}",
            Scene::ExeFile => "\u{E756}",
            Scene::UnknownType => "\u{E9CE}",
        }
    }
}

/// “文件”场景以哪个文件为例
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sample {
    /// 某种格式，由程序生成一个空文件来代表
    Extension(&'static str),
    /// 用户自己选择的文件
    Path(String),
}

/// “文件”场景可快速切换的常见格式
pub const COMMON_EXTENSIONS: [&str; 6] = [".txt", ".jpg", ".pdf", ".zip", ".docx", ".msi"];

/// 右键的具体对象
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub scene: Scene,
    /// 仅对“文件”场景有意义
    pub sample: Sample,
}

/// 文件当前关联的类型，如 .txt → txtfilelegacy；用户在“打开方式”里的选择优先
fn file_class(ext: &str) -> Option<String> {
    let choice = format!(
        r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"
    );
    reg::get_string(&choice, "ProgId")
        .or_else(|| reg::get_string(&format!(r"HKEY_CLASSES_ROOT\{ext}"), ""))
        .filter(|c| !c.is_empty())
}

impl Subject {
    /// 一句话说明右键点的是什么
    pub fn hint(&self) -> String {
        match (self.scene, &self.sample) {
            (Scene::File, Sample::Extension(ext)) => format!("右键 {ext} 文件"),
            (Scene::File, Sample::Path(path)) => {
                let name = Path::new(path).file_name().unwrap_or_default().to_string_lossy();
                format!("右键 {name}")
            }
            (Scene::Folder, _) => "右键文件夹".into(),
            (Scene::Background, _) => "右键文件夹空白处".into(),
            (Scene::Desktop, _) => "右键桌面空白处".into(),
            (Scene::Drive, _) => "右键磁盘".into(),
            (Scene::Computer, _) => "右键“此电脑”".into(),
            (Scene::RecycleBin, _) => "右键“回收站”".into(),
            (Scene::Library, _) => "右键库".into(),
            (Scene::LnkFile, _) => "右键快捷方式".into(),
            (Scene::UwpLnk, _) => "右键应用商店程序".into(),
            (Scene::ExeFile, _) => "右键 exe 程序".into(),
            (Scene::UnknownType, _) => "右键没有关联程序的文件".into(),
        }
    }

    /// 文件类场景对应的扩展名（小写，带点）
    fn extension(&self) -> Option<String> {
        match (self.scene, &self.sample) {
            (Scene::File, Sample::Extension(ext)) => Some(ext.to_string()),
            (Scene::File, Sample::Path(path)) => Path::new(path)
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy().to_lowercase())),
            (Scene::LnkFile, _) => Some(".lnk".into()),
            (Scene::ExeFile, _) => Some(".exe".into()),
            _ => None,
        }
    }

    /// 参与合并的注册表位置，按系统的优先级排列；其下的 `shell` 与 `ShellEx` 就是菜单项
    pub fn sources(&self) -> Vec<String> {
        let mut classes: Vec<String> = match self.scene {
            Scene::File | Scene::LnkFile | Scene::ExeFile | Scene::UnknownType => {
                let mut list = Vec::new();
                if let Some(ext) = self.extension() {
                    list.extend(file_class(&ext));
                    list.push(format!(r"SystemFileAssociations\{ext}"));
                    // 感知类型：jpg、png 等同属 image，共用一组菜单
                    let perceived = reg::get_string(&format!(r"HKEY_CLASSES_ROOT\{ext}"), "PerceivedType");
                    list.extend(perceived.map(|p| format!(r"SystemFileAssociations\{p}")));
                }
                if list.len() < 2 || self.scene == Scene::UnknownType {
                    list.push("Unknown".into());
                }
                list.extend(["*".to_string(), "AllFilesystemObjects".into()]);
                list
            }
            Scene::Folder => ["Directory", "Folder", "AllFilesystemObjects"].map(String::from).into(),
            Scene::Background => vec![r"Directory\Background".into()],
            Scene::Desktop => vec!["DesktopBackground".into(), r"Directory\Background".into()],
            Scene::Drive => vec!["Drive".into(), "Folder".into()],
            Scene::Computer => {
                vec![r"CLSID\{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into(), "Folder".into()]
            }
            Scene::RecycleBin => {
                vec![r"CLSID\{645FF040-5081-101B-9F08-00AA002F954E}".into(), "Folder".into()]
            }
            Scene::Library => {
                ["LibraryFolder", r"LibraryFolder\Background", "UserLibraryFolder", "Folder"]
                    .map(String::from)
                    .into()
            }
            Scene::UwpLnk => vec!["Launcher.ImmersiveApplication".into()],
        };
        let mut seen = Vec::new();
        classes.retain(|c| {
            let fresh = !seen.contains(&c.to_lowercase());
            seen.push(c.to_lowercase());
            fresh
        });
        classes.into_iter().map(|c| format!(r"HKEY_CLASSES_ROOT\{c}")).collect()
    }

    /// 新式菜单清单中与此对象相关的场景名；星号表示文件，不含文件夹
    pub fn packaged_types(&self) -> Vec<String> {
        let list: &[&str] = match self.scene {
            Scene::File | Scene::LnkFile | Scene::ExeFile | Scene::UnknownType => {
                let mut list = vec!["*".to_string(), "AllFilesystemObjects".into()];
                list.extend(self.extension());
                return list;
            }
            Scene::Folder => &["Directory", "Folder", "AllFilesystemObjects"],
            Scene::Background => &[r"Directory\Background"],
            Scene::Desktop => &["DesktopBackground", r"Directory\Background"],
            Scene::Drive => &["Drive"],
            Scene::Library => &["LibraryFolder"],
            _ => &[],
        };
        list.iter().map(|s| s.to_string()).collect()
    }

    /// 用来向系统索取真实菜单的对象；需要示例文件时在临时目录里创建
    pub fn target(&self) -> io::Result<Target> {
        let item = |path: &str| Ok(Target::Item(path.to_string()));
        match (self.scene, &self.sample) {
            (Scene::File, Sample::Extension(ext)) => sample_file(ext).map(Target::Item),
            (Scene::File, Sample::Path(path)) => {
                if Path::new(path).is_file() {
                    item(path)
                } else {
                    Err(io::Error::new(io::ErrorKind::NotFound, "所选文件已不存在"))
                }
            }
            (Scene::Folder, _) => sample_folder().map(Target::Item),
            (Scene::Background, _) => sample_folder().map(Target::Background),
            (Scene::Desktop, _) => {
                let path = reg::get_string(
                    r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
                    "Desktop",
                )
                .unwrap_or_else(|| win32::expand_env(r"%USERPROFILE%\Desktop"));
                Ok(Target::Desktop(path))
            }
            (Scene::Drive, _) => item(&win32::expand_env(r"%SystemDrive%\")),
            (Scene::Computer, _) => item("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
            (Scene::RecycleBin, _) => item("::{645FF040-5081-101B-9F08-00AA002F954E}"),
            (Scene::Library, _) => {
                let folder = win32::expand_env(r"%APPDATA%\Microsoft\Windows\Libraries");
                let name = std::fs::read_dir(folder)?
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .find(|n| n.to_lowercase().ends_with(".library-ms"))
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "这台电脑没有启用库"))?;
                // 必须从“库”这个虚拟文件夹进入，直接用磁盘路径会被当成普通文件
                item(&format!(r"::{{031E4825-7B94-4DC3-B131-E946B44C8DD5}}\{name}"))
            }
            (Scene::LnkFile, _) => {
                let menu = win32::expand_env(r"%ProgramData%\Microsoft\Windows\Start Menu\Programs");
                find_shortcut(Path::new(&menu), 4)
                    .map(|p| Target::Item(p.display().to_string()))
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "没有找到可作示例的快捷方式"))
            }
            // “设置”应用每台电脑都有
            (Scene::UwpLnk, _) => item(
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
            ),
            (Scene::ExeFile, _) => item(&text::full_path("notepad.exe").unwrap_or_default()),
            (Scene::UnknownType, _) => sample_file(".menustage-unknown").map(Target::Item),
        }
    }
}

fn sample_dir() -> PathBuf {
    std::env::temp_dir().join("MenuStage")
}

/// 指定格式的空白示例文件
fn sample_file(ext: &str) -> io::Result<String> {
    std::fs::create_dir_all(sample_dir())?;
    let path = sample_dir().join(format!("示例{ext}"));
    if !path.exists() {
        std::fs::write(&path, [])?;
    }
    Ok(path.display().to_string())
}

fn sample_folder() -> io::Result<String> {
    let path = sample_dir().join("示例文件夹");
    std::fs::create_dir_all(&path)?;
    Ok(path.display().to_string())
}

fn find_shortcut(dir: &Path, depth: usize) -> Option<PathBuf> {
    let entries: Vec<PathBuf> =
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
    let is_lnk = |p: &&PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
    if let Some(found) = entries.iter().find(is_lnk) {
        return Some(found.clone());
    }
    if depth == 0 {
        return None;
    }
    entries.iter().filter(|p| p.is_dir()).find_map(|p| find_shortcut(p, depth - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_sources_follow_system_priority() {
        let subject = Subject { scene: Scene::File, sample: Sample::Extension(".txt") };
        let sources = subject.sources();
        let at = |s: &str| sources.iter().position(|p| p.ends_with(s)).unwrap();
        assert!(at(r"SystemFileAssociations\.txt") < at(r"\*"));
        assert!(at(r"\*") < at("AllFilesystemObjects"));
        // 具体类型（如 txtfile）优先级最高
        assert_ne!(at(r"SystemFileAssociations\.txt"), 0);
    }

    #[test]
    fn every_scene_has_sources() {
        for group in Group::ALL {
            for &scene in group.scenes() {
                let subject = Subject { scene, sample: Sample::Extension(".txt") };
                assert!(!subject.sources().is_empty());
            }
        }
    }
}
