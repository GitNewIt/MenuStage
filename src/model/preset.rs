//! 常用菜单：现成的菜单清单，打开开关就写入注册表
//!
//! 清单整理自 ContextMenuManager 的增强菜单字典，去掉了强制关机、切换虚拟化、清理图标缓存、
//! 改防火墙、注册 DLL 等有风险的项。需要管理员权限或隐藏黑窗口的命令写成
//! `"MenuStage.exe" --menu …`，由 `win32::action` 执行，不使用常被安全软件拦截的 mshta 和脚本。

use super::{backup, reg, scene::Subject, text};
use crate::win32;
use std::io;
use std::path::Path;
use winreg::RegKey;

#[derive(Debug, PartialEq)]
pub struct Preset {
    /// 注册表项名。以它是否存在判断开关状态，因此同一位置下不能重复
    key: &'static str,
    /// 显示名称，可以是 `@文件,-编号` 形式的系统资源，这样会跟随系统语言
    name: &'static str,
    icon: &'static str,
    pub hint: &'static str,
    /// 依赖的文件，有任意一个存在即可；空表示没有依赖
    needs: &'static [&'static str],
    strings: &'static [(&'static str, &'static str)],
    dwords: &'static [(&'static str, u32)],
    body: Body,
}

#[derive(Debug, PartialEq)]
enum Body {
    /// 由附加值里指定的系统组件处理，没有命令
    Component,
    /// 命令行，`{app}` 代表本程序，环境变量在写入时展开
    Command(&'static str),
    /// 命令交给某个系统组件执行
    Delegate(&'static str),
    Sub(&'static [Preset]),
    /// 扩展菜单的 GUID
    Handler(&'static str),
}
use Body::*;

const NEW: Preset = Preset {
    key: "",
    name: "",
    icon: "",
    hint: "",
    needs: &[],
    strings: &[],
    dwords: &[],
    body: Component,
};
/// 只在选中单个文件时显示：这些命令一次只能处理一个
const SINGLE: (&str, &str) = ("MultiSelectModel", "Single");
const SHIELD: (&str, &str) = ("HasLUAShield", "");
const BOTTOM: (&str, &str) = ("Position", "bottom");

const COMPUTER: &str = r"CLSID\{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

/// 注册表位置、分组名、该位置可用的菜单
const GROUPS: &[(&str, &str, &[Preset])] = &[
    (
        "*",
        "文件",
        &[
            Preset {
                key: "CopyContent",
                name: "复制内容到剪贴板",
                icon: "DxpTaskSync.dll,-52",
                hint: "不打开文件，直接复制文本文件的内容",
                strings: &[SINGLE],
                body: Command(r#""{app}" --menu copy-content "%1""#),
                ..NEW
            },
            Preset {
                key: "GetHash",
                name: "获取哈希值",
                icon: "imageres.dll,-5372",
                hint: "计算 MD5、SHA1、SHA256、SHA384 和 SHA512",
                strings: &[SINGLE],
                body: Command(r#""{app}" --menu hash "%1""#),
                ..NEW
            },
            Preset {
                key: "TakeOwnerShip",
                name: "管理员取得所有权限",
                hint: "解决文件因权限不足而无法修改或删除的问题",
                strings: &[SINGLE, SHIELD, ("NoWorkingDirectory", "")],
                body: Command(r#""{app}" --menu own "%1""#),
                ..NEW
            },
        ],
    ),
    (
        "Directory",
        "文件夹",
        &[Preset {
            key: "TakeOwnerShip",
            name: "管理员取得所有权限",
            hint: "包括文件夹里的全部内容，执行前会再次确认",
            strings: &[SINGLE, SHIELD, ("NoWorkingDirectory", "")],
            body: Command(r#""{app}" --menu own "%1""#),
            ..NEW
        }],
    ),
    (
        "AllFilesystemObjects",
        "文件和文件夹",
        &[
            Preset {
                key: "CopyAsPath",
                name: "复制路径（不带引号）",
                icon: "imageres.dll,-5302",
                strings: &[SINGLE],
                body: Command(r#""{app}" --menu copy-path "%1""#),
                ..NEW
            },
            Preset {
                key: "Windows.CopyAsPath",
                name: "@shell32.dll,-30329",
                icon: "imageres.dll,-5302",
                hint: "系统自带功能，路径带引号，不用按住 Shift 就能显示",
                strings: &[
                    ("CommandStateHandler", "{3B1599F9-E00A-4BBF-AD3E-B3F99FA87779}"),
                    ("CanonicalName", "{707C7BC6-685A-4A4D-A275-3966A5A3EFAA}"),
                    ("CommandStateSync", ""),
                    ("VerbHandler", "{f3d06e7c-1e45-4a26-847e-f9fcdee59be0}"),
                    ("VerbName", "copyaspath"),
                    ("Description", "@shell32.dll,-30336"),
                ],
                dwords: &[("InvokeCommandOnSelection", 1)],
                ..NEW
            },
            Preset {
                key: "CopyTo",
                name: "@shell32.dll,-30304",
                icon: "imageres.dll,-5304",
                body: Handler("c2fbb630-2971-11d1-a18c-00c04fd75d13"),
                ..NEW
            },
            Preset {
                key: "MoveTo",
                name: "@shell32.dll,-30305",
                icon: "imageres.dll,-5303",
                body: Handler("c2fbb631-2971-11d1-a18c-00c04fd75d13"),
                ..NEW
            },
            Preset {
                key: "CreateDesktopShortcut",
                name: "创建桌面快捷方式",
                icon: "imageres.dll,-110",
                strings: &[BOTTOM],
                body: Command(r#""{app}" --menu shortcut "%1""#),
                ..NEW
            },
            Preset {
                key: "HideAttributes",
                name: "隐藏属性",
                icon: "imageres.dll,-5314",
                hint: "把选中的文件或文件夹设为显示、隐藏或系统隐藏",
                strings: &[BOTTOM],
                body: Sub(&[
                    Preset { name: "显示", body: Command(r#""{app}" --menu attr normal "%1""#), ..NEW },
                    Preset { name: "隐藏", body: Command(r#""{app}" --menu attr hidden "%1""#), ..NEW },
                    Preset { name: "系统隐藏", body: Command(r#""{app}" --menu attr system "%1""#), ..NEW },
                ]),
                ..NEW
            },
            Preset {
                key: "Windows.SlideShow",
                name: "@shell32.dll,-31287",
                icon: "imageres.dll,-5347",
                strings: &[
                    ("CommandStateHandler", "{880ac964-2e34-4425-8cf2-86ada2c3a019}"),
                    ("CanonicalName", "{73BCE053-3BBC-4AD7-9FE7-7A7C212C98E6}"),
                    ("CommandStateSync", ""),
                    ("Description", "@shell32.dll,-31288"),
                    ("VerbToInvoke", "slideshow"),
                ],
                dwords: &[("MediaTypeFlags", 5)],
                body: Delegate("{80c68d96-366b-11dc-9eaa-00161718cf63}"),
                ..NEW
            },
            Preset {
                key: "Windows.PermanentDelete",
                name: "@shell32.dll,-37394",
                icon: "shell32.dll,-240",
                hint: "不经过回收站，删除前系统会询问",
                strings: &[
                    BOTTOM,
                    ("CommandStateSync", ""),
                    ("ExplorerCommandHandler", "{E9571AB2-AD92-4ec6-8924-4E5AD33790F5}"),
                ],
                ..NEW
            },
        ],
    ),
    (
        r"Directory\Background",
        "目录背景",
        &[
            Preset {
                key: "MenuStage.OpenInTerminal",
                name: "在终端中打开",
                icon: r"%SystemRoot%\System32\cmd.exe,0",
                hint: "在当前文件夹打开 Windows 终端",
                needs: &[r"%LOCALAPPDATA%\Microsoft\WindowsApps\wt.exe"],
                // 目录末尾加 \.，避免磁盘根目录结尾的反斜杠影响引号
                body: Command(r#""%LOCALAPPDATA%\Microsoft\WindowsApps\wt.exe" -d "%V\.""#),
                ..NEW
            },
            Preset {
                key: "Windows.PowershellAsAdmin",
                name: "@shell32.dll,-37448",
                icon: "imageres.dll,-5373",
                strings: &[
                    ("Description", "@shell32.dll,-37449"),
                    ("CommandStateSync", ""),
                    ("CanonicalName", "{ADB73FFC-1568-4D7D-BCD5-6D11A417AF64}"),
                    ("ExplorerCommandHandler", "{BF0AC53F-D51C-419F-92E3-2298E125F004}"),
                ],
                dwords: &[
                    ("ImpliedSelectionModel", 1),
                    ("ResolveLinksInvokeBehavior", 3),
                    ("ResolveLinksQueryBehavior", 0),
                ],
                ..NEW
            },
            Preset {
                key: "RunasCmd",
                name: "@shell32.dll,-37444",
                icon: "imageres.dll,-5324",
                strings: &[("NoWorkingDirectory", "")],
                body: Command(r#""{app}" --menu cmd-admin "%V\.""#),
                ..NEW
            },
            Preset {
                key: "OpenNewWindow",
                name: "@windows.storage.dll,-8517",
                body: Command(r#"explorer.exe "%V""#),
                ..NEW
            },
            Preset {
                key: "Windows.NewFolder",
                name: "@shell32.dll,-31236",
                icon: "shell32.dll,-319",
                strings: &[
                    ("Position", "top"),
                    ("CommandStateSync", ""),
                    ("CommandStateHandler", "{3756e7f5-e514-4776-a32b-eb24bc1efe7a}"),
                    ("CanonicalName", "{E44616AD-6DF1-4B94-85A4-E465AE8A19DB}"),
                ],
                dwords: &[("ImpliedSelectionModel", 4), ("InvokeCommandOnSelection", 0)],
                ..NEW
            },
            Preset {
                key: "Windows.RecycleBin.Empty",
                name: "@shell32.dll,-10564",
                icon: "imageres.dll,-54",
                strings: &[("CommandStateHandler", "{c9298eef-69dd-4cdd-b153-bdbc38486781}")],
                body: Delegate("{48527bb3-e8de-450b-8910-8c4099cb8624}"),
                ..NEW
            },
            Preset {
                key: "SuperHidden",
                name: "显示或隐藏文件",
                icon: "imageres.dll,-5314",
                hint: "切换是否显示扩展名、隐藏文件和系统隐藏文件",
                strings: &[BOTTOM],
                body: Sub(&[
                    Preset {
                        name: "显示/隐藏 扩展名",
                        strings: &[
                            ("CommandStateSync", ""),
                            ("ExplorerCommandHandler", "{4ac6c205-2853-4bf5-b47c-919a42a48a16}"),
                        ],
                        ..NEW
                    },
                    Preset {
                        name: "显示/隐藏 隐藏文件",
                        strings: &[
                            ("CommandStateSync", ""),
                            ("ExplorerCommandHandler", "{f7300245-1f4b-41ba-8948-6fd392064494}"),
                        ],
                        ..NEW
                    },
                    Preset {
                        name: "显示/隐藏 系统隐藏文件",
                        body: Command(r#""{app}" --menu super-hidden"#),
                        ..NEW
                    },
                ]),
                ..NEW
            },
            Preset {
                key: "ExplorerUWP",
                name: "资源管理器 UWP",
                icon: "explorer.exe,0",
                needs: &[r"%SystemRoot%\SystemApps\Microsoft.Windows.FileExplorer_cw5n1h2txyewy"],
                body: Command(
                    r"explorer.exe shell:AppsFolder\c5e2524a-ea46-4f67-841f-6a9465d9d515_cw5n1h2txyewy!App",
                ),
                ..NEW
            },
            Preset {
                key: "Flip3D",
                name: "@shell32.dll,-12715",
                icon: "imageres.dll,0",
                body: Handler("3080f90e-d7ad-11d9-bd98-0000947b0257"),
                ..NEW
            },
        ],
    ),
    (
        "DesktopBackground",
        "桌面背景",
        &[
            Preset {
                key: "RestartExplorer",
                name: "重启资源管理器",
                icon: "shell32.dll,238",
                body: Command(r#""{app}" --menu restart-explorer"#),
                ..NEW
            },
            Preset {
                key: "OpenThisPC",
                name: "@shell32.dll,-9216",
                icon: "imageres.dll,-109",
                body: Command("explorer.exe /e,::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"),
                ..NEW
            },
            Preset {
                key: "OpenControlPanel",
                name: "@shell32.dll,-4161",
                icon: "imageres.dll,-27",
                body: Command("control.exe"),
                ..NEW
            },
            Preset {
                key: "SnipToClipboard",
                name: "截屏到剪贴板",
                icon: "imageres.dll,-5371",
                hint: "与 Win+Shift+S 相同，截完可以直接粘贴",
                body: Command("explorer.exe ms-screenclip:"),
                ..NEW
            },
            Preset {
                key: "SnippingTool",
                name: "截图工具",
                icon: "imageres.dll,-5371",
                needs: &[
                    r"%LOCALAPPDATA%\Microsoft\WindowsApps\SnippingTool.exe",
                    r"%SystemRoot%\System32\SnippingTool.exe",
                ],
                body: Command("SnippingTool.exe"),
                ..NEW
            },
            Preset {
                key: "ScreenKeyboard",
                name: "屏幕键盘",
                icon: "osk.exe,0",
                body: Command("osk.exe"),
                ..NEW
            },
            Preset {
                key: "AppColorMode",
                name: "颜色模式",
                icon: "themecpl.dll,-1",
                hint: "切换应用的浅色和深色",
                strings: &[BOTTOM],
                body: Sub(&[
                    Preset {
                        name: "浅色应用",
                        icon: "imageres.dll,-5411",
                        body: Command(r#""{app}" --menu color light"#),
                        ..NEW
                    },
                    Preset {
                        name: "深色应用",
                        icon: "imageres.dll,-5412",
                        body: Command(r#""{app}" --menu color dark"#),
                        ..NEW
                    },
                ]),
                ..NEW
            },
            Preset {
                key: "PowerPlan",
                name: "电源计划",
                icon: "powercpl.dll,0",
                hint: "部分电脑只有“平衡”一种",
                strings: &[BOTTOM],
                body: Sub(&[
                    Preset { name: "节能", body: Command(r#""{app}" --menu power saver"#), ..NEW },
                    Preset { name: "平衡", body: Command(r#""{app}" --menu power balanced"#), ..NEW },
                    Preset { name: "高性能", body: Command(r#""{app}" --menu power high"#), ..NEW },
                ]),
                ..NEW
            },
            Preset {
                key: "SlideToShutDown",
                name: "滑动关机",
                icon: "shell32.dll,-28",
                hint: "从屏幕顶部滑下确认后才会关机",
                needs: &[r"%SystemRoot%\System32\SlideToShutDown.exe"],
                body: Command("SlideToShutDown.exe"),
                ..NEW
            },
            Preset {
                key: "WallPaperLocation",
                name: "壁纸位置",
                icon: "imageres.dll,-5346",
                hint: "在文件夹中找到当前的桌面壁纸",
                strings: &[BOTTOM],
                body: Command(r#""{app}" --menu wallpaper"#),
                ..NEW
            },
            Preset {
                key: "DesktopIcon",
                name: "桌面图标设置",
                icon: "desk.cpl,0",
                body: Command("control.exe desk.cpl,,0"),
                ..NEW
            },
            Preset {
                key: "ScreenSaver",
                name: "屏幕保护设置",
                icon: "desk.cpl,0",
                body: Command("control.exe desk.cpl,,1"),
                ..NEW
            },
            Preset {
                key: "OpenMoreRegedit",
                name: "多开注册表编辑器",
                icon: "regedit.exe,0",
                body: Command("regedit.exe -m"),
                ..NEW
            },
            Preset {
                key: "WebSearch",
                name: "网页搜索",
                icon: "Windows.Storage.Search.dll,0",
                body: Sub(&[
                    Preset { name: "Bing", body: Command(r#"explorer.exe "https://www.bing.com""#), ..NEW },
                    Preset { name: "Baidu", body: Command(r#"explorer.exe "https://www.baidu.com""#), ..NEW },
                    Preset { name: "Google", body: Command(r#"explorer.exe "https://www.google.com""#), ..NEW },
                    Preset { name: "Yandex", body: Command(r#"explorer.exe "https://yandex.com""#), ..NEW },
                ]),
                ..NEW
            },
        ],
    ),
    (
        "Drive",
        "磁盘分区",
        &[
            Preset {
                key: "Windows.CleanUp",
                name: "@shell32.dll,-22026",
                icon: "cleanmgr.exe,-104",
                strings: &[
                    ("CommandStateSync", ""),
                    ("ExplorerCommandHandler", "{9cca66bb-9c78-4e59-a76f-a5e9990b8aa0}"),
                ],
                dwords: &[("ImpliedSelectionModel", 1)],
                ..NEW
            },
            Preset {
                key: "OptimizeDrives",
                name: "@dfrgui.exe,-106",
                icon: "dfrgui.exe,0",
                body: Command("dfrgui.exe"),
                ..NEW
            },
            Preset {
                key: "ShowDriveLetters",
                name: "显示/隐藏 盘符",
                strings: &[BOTTOM],
                body: Command(r#""{app}" --menu drive-letters"#),
                ..NEW
            },
            Preset {
                key: "ShowVolumeStrips",
                name: "显示/隐藏 容量条",
                hint: "“此电脑”里磁盘下方的容量条，需要管理员权限",
                strings: &[BOTTOM, SHIELD],
                body: Command(r#""{app}" --menu volume-bars"#),
                ..NEW
            },
        ],
    ),
    (
        COMPUTER,
        "此电脑",
        &[
            Preset {
                key: "SystemInfo",
                name: "系统信息",
                icon: "msinfo32.exe,0",
                body: Command("msinfo32.exe"),
                ..NEW
            },
            Preset {
                key: "UserAccountControlSettings",
                name: "用户账户控制设置",
                body: Command("UserAccountControlSettings.exe"),
                ..NEW
            },
            Preset {
                key: "Gpedit",
                name: "组策略编辑器",
                needs: &[r"%SystemRoot%\System32\gpedit.msc"],
                body: Command("mmc.exe gpedit.msc"),
                ..NEW
            },
            Preset {
                key: "EditHosts",
                name: "编辑 Hosts",
                strings: &[SHIELD],
                body: Command(r#""{app}" --menu hosts"#),
                ..NEW
            },
            Preset {
                key: "FlushDNS",
                name: "刷新 DNS 缓存",
                icon: "shell32.dll,238",
                body: Command(r#""{app}" --menu flush-dns"#),
                ..NEW
            },
            Preset {
                key: "BatteryReport",
                name: "电池使用报告",
                icon: "powercpl.dll,0",
                hint: "只有带电池的电脑能生成",
                body: Command(r#""{app}" --menu battery"#),
                ..NEW
            },
        ],
    ),
];

impl Preset {
    /// 显示名：`@dll,-编号` 由系统按自身语言给出，其余按程序界面语言翻译
    pub fn title(&self) -> String {
        let name = if self.name.starts_with('@') {
            text::resolve(self.name).unwrap_or_else(|| self.key.into())
        } else {
            crate::i18n::tr(self.name).into()
        };
        text::plain_label(&name)
    }

    pub fn multi(&self) -> bool {
        matches!(self.body, Sub(_))
    }

    fn available(&self) -> bool {
        // 应用执行别名（如 wt.exe）不是普通文件，exists 会误判，只能查它本身的属性
        let found = |p: &&str| Path::new(&win32::expand_env(p)).symlink_metadata().is_ok();
        let component = match self.body {
            Handler(guid) => reg::exists(&format!(r"HKEY_CLASSES_ROOT\CLSID\{{{guid}}}")),
            _ => true,
        };
        component && (self.needs.is_empty() || self.needs.iter().any(found))
    }

    /// 已登记的注册表项。扩展菜单以 GUID 为准，可能登记了多处
    fn found(&self, base: &str) -> Vec<String> {
        let Handler(guid) = self.body else {
            let path = format!(r"{base}\shell\{}", self.key);
            return if reg::exists(&path) { vec![path] } else { vec![] };
        };
        let folder = format!(r"{base}\ShellEx\ContextMenuHandlers");
        let same = |s: &str| s.trim().trim_matches(['{', '}']).eq_ignore_ascii_case(guid);
        reg::sub_keys(&folder)
            .into_iter()
            .filter(|n| same(n) || reg::get_string(&format!(r"{folder}\{n}"), "").is_some_and(|v| same(&v)))
            .map(|n| format!(r"{folder}\{n}"))
            .collect()
    }

    /// 命令指向的 MenuStage.exe 已不是当前这个，通常是程序换了位置
    fn stale(&self, path: &str, app: &str) -> bool {
        match self.body {
            Command(cmd) if cmd.contains("{app}") => {
                let actual = reg::get_string(&format!(r"{path}\command"), "").unwrap_or_default();
                // 其他软件登记的同名菜单仍然有效，不算失效
                actual.contains(" --menu ") && !actual.eq_ignore_ascii_case(&expand(cmd, app))
            }
            Sub(items) => {
                items.iter().enumerate().any(|(i, p)| p.stale(&format!(r"{path}\shell\{}", child(i)), app))
            }
            _ => false,
        }
    }

    fn write(&self, key: &RegKey, app: &str) -> io::Result<()> {
        // 系统资源名原样写入，由系统按语言显示；其余写入当前界面语言的名称
        let name = if self.name.starts_with('@') { self.name } else { crate::i18n::tr(self.name) };
        key.set_value("MUIVerb", &name)?;
        if !self.icon.is_empty() {
            key.set_value("Icon", &win32::expand_env(self.icon))?;
        }
        for (name, value) in self.strings {
            key.set_value(name, value)?;
        }
        for (name, value) in self.dwords {
            key.set_value(name, value)?;
        }
        match self.body {
            Component | Handler(_) => Ok(()),
            Command(cmd) => key.create_subkey("command")?.0.set_value("", &expand(cmd, app)),
            Delegate(guid) => key.create_subkey("command")?.0.set_value("DelegateExecute", &guid),
            Sub(items) => {
                key.set_value("SubCommands", &"")?;
                let shell = key.create_subkey("shell")?.0;
                for (i, item) in items.iter().enumerate() {
                    item.write(&shell.create_subkey(child(i))?.0, app)?;
                }
                Ok(())
            }
        }
    }
}

/// 子项的注册表项名。系统按名称排序，固定两位数字才能保持清单里的顺序
fn child(i: usize) -> String {
    format!("Item{i:02}")
}

fn expand(cmd: &str, app: &str) -> String {
    win32::expand_env(cmd).replace("{app}", app)
}

fn app_path() -> io::Result<String> {
    Ok(std::env::current_exe()?.display().to_string())
}

/// 列表中的一行
#[derive(Debug, Clone)]
pub struct Entry {
    pub group: &'static str,
    pub base: String,
    pub preset: &'static Preset,
    pub name: String,
    pub on: bool,
    pub stale: bool,
}

/// 适合当前对象的常用菜单
pub fn list(subject: &Subject) -> Vec<Entry> {
    let app = app_path().unwrap_or_default();
    let mut out = vec![];
    for base in subject.sources() {
        let class = base.split_once('\\').unwrap().1;
        let Some((_, group, items)) = GROUPS.iter().find(|(p, ..)| p.eq_ignore_ascii_case(class)) else {
            continue;
        };
        for preset in items.iter() {
            let found = preset.found(&base);
            if found.is_empty() && !preset.available() {
                continue;
            }
            out.push(Entry {
                group,
                preset,
                name: preset.title(),
                on: !found.is_empty(),
                stale: found.iter().any(|p| preset.stale(p, &app)),
                base: base.clone(),
            })
        }
    }
    out
}

/// 打开或关闭。打开时返回新菜单的注册表位置；已存在则先删除，用于修复失效的命令
pub fn set(base: &str, preset: &Preset, on: bool, auto_backup: bool) -> io::Result<Option<String>> {
    for path in preset.found(base) {
        if auto_backup {
            backup::export_auto(&path, &preset.title())?;
        }
        reg::delete_tree(&path)?;
    }
    if !on {
        return Ok(None);
    }
    if let Handler(guid) = preset.body {
        let path = format!(r"{base}\ShellEx\ContextMenuHandlers\{}", preset.key);
        reg::insert(&path, |k| k.set_value("", &format!("{{{guid}}}")))?;
        return Ok(None);
    }
    let app = app_path()?;
    let path = format!(r"{base}\shell\{}", preset.key);
    reg::insert(&path, |k| preset.write(k, &app))?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::scene::{Group, Sample, Scene};

    fn find(class: &str, key: &str) -> &'static Preset {
        GROUPS.iter().find(|g| g.0 == class).unwrap().2.iter().find(|p| p.key == key).unwrap()
    }

    #[test]
    fn keys_are_unique_and_names_resolve() {
        for (class, _, items) in GROUPS {
            let mut seen = std::collections::HashSet::new();
            for p in *items {
                assert!(!p.key.is_empty() && seen.insert(p.key.to_lowercase()), "{class} {}", p.key);
                assert!(!p.title().is_empty() && !p.title().starts_with('@'), "{class} {}", p.key);
            }
        }
    }

    #[test]
    fn offered_only_where_scene_says_so() {
        for group in Group::ALL {
            for &scene in group.scenes() {
                let subject = Subject { scene, sample: Sample::Extension(".txt") };
                assert_eq!(scene.has_presets(), !list(&subject).is_empty(), "{scene:?}");
            }
        }
        assert!(!Scene::UwpLnk.has_presets());
    }

    #[test]
    fn toggles_every_kind() -> io::Result<()> {
        let base = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\preset{}", std::process::id());
        let app = app_path()?;
        // 普通命令：程序路径已展开，%1 原样保留
        let copy = find("AllFilesystemObjects", "CopyAsPath");
        let path = set(&base, copy, true, false)?.unwrap();
        let cmd = reg::get_string(&format!(r"{path}\command"), "").unwrap();
        assert_eq!(cmd, format!(r#""{app}" --menu copy-path "%1""#));
        assert!(!copy.stale(&path, &app) && copy.stale(&path, r"D:\别处\MenuStage.exe"));
        // 重复打开相当于修复，不会报错
        set(&base, copy, true, false)?;
        // 终端命令里的 %V 不能被当成环境变量
        let terminal = find(r"Directory\Background", "MenuStage.OpenInTerminal");
        let path = set(&base, terminal, true, false)?.unwrap();
        assert!(reg::get_string(&format!(r"{path}\command"), "").unwrap().ends_with(r#"wt.exe" -d "%V\.""#));
        // 多级菜单
        let hide = find("AllFilesystemObjects", "HideAttributes");
        let path = set(&base, hide, true, false)?.unwrap();
        assert_eq!(reg::sub_keys(&format!(r"{path}\shell")), ["Item00", "Item01", "Item02"]);
        assert!(hide.stale(&path, r"D:\别处\MenuStage.exe"));
        // 扩展菜单按 GUID 识别，即使是别的软件用其他名称登记的
        let copy_to = find("AllFilesystemObjects", "CopyTo");
        let other = format!(r"{base}\ShellEx\ContextMenuHandlers\别的名称");
        reg::insert(&other, |k| k.set_value("", &"{C2FBB630-2971-11D1-A18C-00C04FD75D13}"))?;
        assert_eq!(copy_to.found(&base), [other]);
        for p in [copy, terminal, hide, copy_to] {
            set(&base, p, false, false)?;
            assert!(p.found(&base).is_empty());
        }
        reg::delete_tree(&base)
    }
}
