//! Win11 新式菜单：读取已安装程序包的清单，找出它们声明的资源管理器右键菜单
//!
//! 只读取注册表与清单文件，不做任何修改。

use crate::model::{guid, reg, text};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};

const PACKAGED_COM: &str = r"HKEY_CLASSES_ROOT\PackagedCom\Package";
const MACHINE_PACKAGES: &str = r"HKEY_CLASSES_ROOT\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\PackageRepository\Packages";
const USER_PACKAGES: &str = r"HKEY_CURRENT_USER\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

/// 清单里声明的一个菜单
#[derive(Debug, Clone)]
pub struct PackagedMenu {
    /// 包全名（带版本号）
    pub package: String,
    /// 处理该菜单的 COM 类
    pub guid: String,
    /// 出现场景，如 `*`、`Directory\Background`
    pub item_type: String,
    /// 显示名称（程序名）
    pub name: String,
    /// COM 类所在文件
    pub file: Option<String>,
    /// 程序包图标（png）
    pub logo: Option<String>,
}

static CACHE: Mutex<Option<Vec<PackagedMenu>>> = Mutex::new(None);

/// 全部已注册的新式菜单。扫描清单较慢，结果会缓存到下次刷新
pub fn menus() -> Vec<PackagedMenu> {
    let mut cache = CACHE.lock();
    cache.get_or_insert_with(scan).clone()
}

pub fn clear_cache() {
    *CACHE.lock() = None;
}

/// 程序包可能的安装目录。稀疏包的清单在 WindowsApps，dll 却在外部安装目录，因此两处都要找
fn directories(package: &str) -> Vec<PathBuf> {
    [
        reg::get_string(&format!(r"{USER_PACKAGES}\{package}"), "PackageRootFolder"),
        reg::get_string(&format!(r"{MACHINE_PACKAGES}\{package}"), "Path"),
    ]
    .into_iter()
    .flatten()
    .filter(|p| !p.is_empty())
    .map(PathBuf::from)
    .collect()
}

fn resolve_file(package: &str, relative: &str) -> Option<String> {
    let relative = crate::win32::expand_env(&relative.replace('/', "\\"));
    // Path::join 遇到绝对路径会直接采用它，因此不必单独判断
    directories(package)
        .iter()
        .map(|dir| dir.join(&relative))
        .find(|p| p.is_file())
        .map(|p| p.display().to_string())
}

fn scan() -> Vec<PackagedMenu> {
    let mut found = Vec::new();
    for package in reg::sub_keys(PACKAGED_COM) {
        for dir in directories(&package) {
            // 单个包正在卸载、清单损坏或不可读时跳过它，不影响其他包
            let Ok(bytes) = std::fs::read(dir.join("AppxManifest.xml")) else {
                continue;
            };
            let source = String::from_utf8_lossy(&bytes);
            read_manifest(&package, &dir, source.trim_start_matches('\u{feff}'), &mut found);
            break;
        }
    }
    found
}

/// 清单中的一条声明：(场景, GUID)。不同版本的命名空间前缀不同，只按本地名匹配
fn declared_verbs(doc: &roxmltree::Document) -> Vec<(String, String)> {
    doc.descendants()
        .filter(|n| n.attribute("Category") == Some("windows.fileExplorerContextMenus"))
        .flat_map(|ext| ext.descendants())
        .filter(|n| n.tag_name().name() == "ItemType")
        .flat_map(|item| {
            let scene = item.attribute("Type").unwrap_or_default().to_string();
            item.children()
                .filter(|n| n.tag_name().name() == "Verb")
                .filter_map(move |v| Some((scene.clone(), guid::parse(v.attribute("Clsid")?)?)))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// 商店 Logo 可能是纯白占位图。按命令的 CLSID 找所属应用，避免多应用包串图标。
fn app_logo(doc: &roxmltree::Document, id: &str) -> Option<String> {
    let verb = doc.descendants().find(|n| {
        n.tag_name().name() == "Verb" && n.attribute("Clsid").and_then(guid::parse).as_deref() == Some(id)
    })?;
    let app = verb.ancestors().find(|n| n.tag_name().name() == "Application")?;
    let visual = app.children().find(|n| n.tag_name().name() == "VisualElements")?;
    visual.attribute("Square44x44Logo").map(str::to_owned)
}

fn read_manifest(package: &str, dir: &Path, source: &str, out: &mut Vec<PackagedMenu>) {
    let Ok(doc) = roxmltree::Document::parse(source) else {
        return;
    };
    let logo = doc
        .descendants()
        .find(|n| n.tag_name().name() == "Logo")
        .and_then(|n| find_logo(dir, n.text()?.trim()));
    for (item_type, id) in declared_verbs(&doc) {
        let class = format!(r"{PACKAGED_COM}\{package}\Class\{}", guid::braced(&id));
        // 清单还在但类已注销，属于残留，不显示
        if !reg::exists(&class) {
            continue;
        }
        let server_id = reg::get_dword(&class, "ServerId").unwrap_or_default();
        let server = format!(r"{PACKAGED_COM}\{package}\Server\{server_id}");
        let name = ["ApplicationDisplayName", "DisplayName"]
            .iter()
            .filter_map(|v| reg::get_string(&server, v))
            .filter_map(|v| text::resolve(&v))
            .find(|v| !v.to_lowercase().starts_with("ms-resource:"))
            .unwrap_or_else(|| package.split('_').next().unwrap_or(package).to_string());
        out.push(PackagedMenu {
            file: reg::get_string(&class, "DllPath").and_then(|p| resolve_file(package, &p)),
            package: package.to_string(),
            item_type,
            name,
            logo: app_logo(&doc, &id).and_then(|s| find_logo(dir, &s)).or_else(|| logo.clone()),
            guid: id,
        });
    }
}

/// 清单写的是 `Assets\Logo.png`，磁盘上往往只有 `Logo.scale-200.png` 这类变体，取最大的一张
fn find_logo(dir: &Path, relative: &str) -> Option<String> {
    let path = dir.join(relative);
    if path.is_file() {
        return Some(path.display().to_string());
    }
    let stem = format!("{}.", path.file_stem()?.to_string_lossy().to_lowercase());
    std::fs::read_dir(path.parent()?)
        .ok()?
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&stem) && name.ends_with(".png") && !name.contains("contrast-")
        })
        .max_by_key(|e| e.metadata().map(|m| m.len()).unwrap_or_default())
        .map(|e| e.path().display().to_string())
}

/// 由包名前缀找到带版本号的包全名
pub fn package_full_name(prefix: &str) -> Option<String> {
    let prefix = prefix.to_lowercase();
    reg::sub_keys(PACKAGED_COM).into_iter().find(|name| {
        let name = name.to_lowercase();
        name == prefix || name.starts_with(&format!("{prefix}_"))
    })
}

/// 包内 COM 类的注册位置
pub fn class_path(package: &str, id: &str) -> String {
    format!(r"{PACKAGED_COM}\{package}\Class\{}", guid::braced(id))
}

/// 包内 COM 类对应的文件
pub fn class_file(prefix: &str, id: &str) -> Option<String> {
    let package = package_full_name(prefix)?;
    let dll = reg::get_string(&class_path(&package, id), "DllPath")?;
    resolve_file(&package, &dll)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_icon_from_matching_application() {
        let xml = r#"<Package><Logo>StoreLogo.png</Logo>
        <Application><VisualElements Square44x44Logo="Other.png"/></Application>
        <Application><VisualElements Square44x44Logo="Menu.png"/><Extensions>
        <Verb Clsid="{9F156763-7844-4DC4-B2B1-901F640F5155}"/></Extensions></Application></Package>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        assert_eq!(app_logo(&doc, "9f156763-7844-4dc4-b2b1-901f640f5155").as_deref(), Some("Menu.png"));
    }
    #[test]
    fn reads_verbs_regardless_of_namespace() {
        let xml = r#"<Package xmlns="a" xmlns:d4="b" xmlns:d5="c"><Extensions>
            <d4:Extension Category="windows.fileExplorerContextMenus"><d4:FileExplorerContextMenus>
              <d5:ItemType Type="Directory"><d5:Verb Id="x" Clsid="9F156763-7844-4DC4-B2B1-901F640F5155"/></d5:ItemType>
              <d4:ItemType Type="*"><d4:Verb Id="y" Clsid="bad"/></d4:ItemType>
            </d4:FileExplorerContextMenus></d4:Extension>
            <d4:Extension Category="other"><d4:ItemType Type="*"><d4:Verb Clsid="9F156763-7844-4DC4-B2B1-901F640F5155"/></d4:ItemType></d4:Extension>
          </Extensions></Package>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        assert_eq!(
            declared_verbs(&doc),
            vec![("Directory".to_string(), "9f156763-7844-4dc4-b2b1-901f640f5155".to_string())]
        );
    }
}
