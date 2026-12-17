//! 读取系统真实的右键菜单
//!
//! 菜单由资源管理器把多处注册表合并、排序后生成，规则没有公开文档，
//! 因此不去模拟规则，而是创建一个隐藏的文件夹视图，直接向它索取右键菜单。
//!
//! 这会把第三方扩展 DLL 加载进来，其中可能有崩溃或卡死的，所以放在子进程里做：
//! 主程序用 `--probe` 参数启动自己，子进程每得到一部分结果就输出一行 JSON，
//! 这样即使中途崩溃，已经输出的内容仍然可用。

use super::{icon, to_wide};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::mem::ManuallyDrop;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::System::Com::{
    CLSCTX_ALL, CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IDataObject,
};
use windows::Win32::System::Ole::{IObjectWithSite, OleInitialize};
use windows::Win32::System::Registry::{HKEY, HKEY_CLASSES_ROOT, KEY_READ, RegOpenKeyExW};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, BHID_SFObject, BHID_SFUIObject, CMF_CANRENAME, CMF_EXPLORE, CMF_NORMAL,
    DEFCONTEXTMENU, ExplorerBrowser, FOLDERSETTINGS, FVM_DETAILS, FWF_DESKTOP, FWF_NONE, GCS_VERBW,
    IContextMenu, IExplorerBrowser, IExplorerCommand, IShellExtInit, IShellFolder, IShellItem,
    IShellItemArray, IShellView, SHCreateDefaultContextMenu, SHCreateItemFromParsingName,
    SHCreateShellItemArrayFromShellItem, SHGetIDListFromObject, SVGIO_BACKGROUND,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DestroyMenu, DispatchMessageW, GetMenuItemCount,
    GetMenuItemInfoW, HMENU, MENUITEMINFOW, MFT_SEPARATOR, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID,
    MIIM_STRING, MIIM_SUBMENU, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WINDOW_EX_STYLE,
    WS_POPUP,
};
use windows::core::{GUID, Interface, PCWSTR, PSTR, PWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 子进程的总时限。正常在 1~2 秒内完成
const TIMEOUT: Duration = Duration::from_secs(12);
/// 单个步骤的时限，超过即认为卡死
const STEP_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_ID: u32 = 1;

/// 右键点的对象
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// 文件、文件夹或 `::{GUID}` 形式的系统对象
    Item(String),
    /// 文件夹空白处
    Background(String),
    /// 桌面空白处
    Desktop(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bitmap {
    pub width: i32,
    pub height: i32,
    /// BGRA 像素的十六进制文本
    pub data: String,
}

/// 真实菜单中的一行
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Entry {
    pub separator: bool,
    /// 原始文本，含加速键标记
    pub text: String,
    /// 系统内部名称。命令菜单的内部名称就是它的注册表项名
    pub verb: String,
    pub submenu: bool,
    pub icon: Option<Bitmap>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    target: Target,
    /// 是否读取完整菜单；子进程崩溃后重启时只需继续处理扩展
    menu: bool,
    /// 需要单独加载的扩展，用来判断菜单里哪几行是它加的
    handlers: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
enum Message {
    Menu(Vec<Entry>),
    Handler { guid: String, entries: Vec<Entry> },
    Done,
}

#[derive(Debug, Default)]
pub struct RealMenu {
    pub entries: Vec<Entry>,
    /// 每个扩展单独加载时产生的菜单行
    pub handlers: Vec<(String, Vec<Entry>)>,
}

// ==================== 主程序一侧 ====================

/// 读取真实菜单。会阻塞，应在后台线程调用
///
/// 某个扩展使子进程崩溃或卡死时，跳过它并用新的子进程继续处理其余扩展。
pub fn read(target: &Target, handlers: Vec<String>) -> io::Result<RealMenu> {
    let deadline = Instant::now() + TIMEOUT;
    let mut menu = RealMenu::default();
    let mut request = Request { target: target.clone(), menu: true, handlers };
    loop {
        let before = menu.handlers.len();
        let finished = run_child(&request, &mut menu, deadline)?;
        if menu.entries.is_empty() {
            return Err(io::Error::other("没能读取到真实菜单"));
        }
        let done = menu.handlers.len() - before;
        if finished || done >= request.handlers.len() || Instant::now() >= deadline {
            return Ok(menu);
        }
        // 已完成的去掉，再去掉紧随其后的那个：正是它让子进程中断
        request.menu = false;
        request.handlers.drain(..=done);
    }
}

/// 运行一个子进程，返回它是否正常完成全部工作
fn run_child(request: &Request, menu: &mut RealMenu, deadline: Instant) -> io::Result<bool> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--probe")
        .arg(serde_json::to_string(request)?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let stdout = child.stdout.take().expect("已设置管道");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            // 第三方扩展可能往标准输出打印内容，不是 JSON 的行直接忽略
            if let Ok(message) = serde_json::from_str::<Message>(&line) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        }
    });
    let mut finished = false;
    // 超时或通道关闭（子进程退出）都会结束循环，已收到的部分保留在 menu 中
    loop {
        let wait = deadline.saturating_duration_since(Instant::now()).min(STEP_TIMEOUT);
        match rx.recv_timeout(wait) {
            Ok(Message::Menu(entries)) => menu.entries = entries,
            Ok(Message::Handler { guid, entries }) => menu.handlers.push((guid, entries)),
            Ok(Message::Done) => {
                finished = true;
                break;
            }
            Err(_) => break,
        }
    }
    // 有些扩展会让进程无法正常退出，拿到结果后一律结束它
    let _ = child.kill();
    let _ = child.wait();
    Ok(finished)
}
// ==================== 子进程一侧 ====================

/// 子进程入口
pub fn run(request: &str) {
    let Ok(request) = serde_json::from_str::<Request>(request) else {
        return;
    };
    unsafe {
        let _ = OleInitialize(None);
        let Ok(host) = Host::new(&request.target) else {
            return;
        };
        if let (true, Ok(menu)) = (request.menu, host.context_menu()) {
            let mut entries = settle(&menu, |e| emit(&Message::Menu(e.to_vec())));
            if let Ok(desktop) = host.desktop_menu() {
                entries = merge_desktop(entries, settle(&desktop, |_| {}));
                emit(&Message::Menu(entries));
            }
        }
        for guid in request.handlers {
            let entries = host.handler_entries(&guid).unwrap_or_default();
            emit(&Message::Handler { guid, entries });
        }
    }
    emit(&Message::Done);
}

fn emit(message: &Message) {
    if let Ok(line) = serde_json::to_string(message) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

/// 隐藏的文件夹视图。部分菜单只在“确实处于资源管理器窗口中”时才出现，需要它提供环境
struct Host {
    target: Target,
    item: IShellItem,
    view: Option<IShellView>,
    // 视图依赖它存活，不能提前释放
    _browser: Option<IExplorerBrowser>,
}

unsafe fn shell_item(path: &str) -> windows::core::Result<IShellItem> {
    let wide = to_wide(path);
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
}

impl Host {
    unsafe fn new(target: &Target) -> windows::core::Result<Self> {
        unsafe {
            let (Target::Item(path) | Target::Background(path) | Target::Desktop(path)) = target;
            let item = shell_item(path)?;
            let folder = match target {
                // 虚拟对象的上级是桌面，同样可以作为视图打开
                Target::Item(_) => item.GetParent()?,
                _ => item.clone(),
            };
            let browser = Self::browse(&folder, matches!(target, Target::Desktop(_))).ok();
            let view = browser.as_ref().and_then(|b| b.GetCurrentView::<IShellView>().ok());
            Ok(Self { target: target.clone(), item, view, _browser: browser })
        }
    }

    unsafe fn browse(folder: &IShellItem, desktop: bool) -> windows::core::Result<IExplorerBrowser> {
        unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                400,
                300,
                None,
                None,
                None,
                None,
            )?;
            let browser: IExplorerBrowser =
                CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER)?;
            let settings = FOLDERSETTINGS {
                ViewMode: FVM_DETAILS.0 as u32,
                fFlags: if desktop { FWF_DESKTOP.0 } else { FWF_NONE.0 } as u32,
            };
            let rect = RECT { left: 0, top: 0, right: 400, bottom: 300 };
            browser.Initialize(window, &rect, Some(&settings))?;
            let pidl = SHGetIDListFromObject(folder)?;
            let result = browser.BrowseToIDList(pidl, 0);
            CoTaskMemFree(Some(pidl as *const _));
            result?;
            pump(Duration::from_millis(150));
            Ok(browser)
        }
    }

    unsafe fn context_menu(&self) -> windows::core::Result<IContextMenu> {
        unsafe {
            match (&self.target, &self.view) {
                (Target::Item(_), view) => {
                    let menu: IContextMenu = self.item.BindToHandler(None, &BHID_SFUIObject)?;
                    if let (Some(view), Ok(site)) = (view, menu.cast::<IObjectWithSite>()) {
                        let _ = site.SetSite(view);
                    }
                    Ok(menu)
                }
                (_, Some(view)) => {
                    let menu: IContextMenu = view.GetItemObject(SVGIO_BACKGROUND)?;
                    // 不补上这一步，“仅在资源管理器窗口显示”的菜单会缺失
                    if let Ok(site) = menu.cast::<IObjectWithSite>() {
                        let _ = site.SetSite(view);
                    }
                    Ok(menu)
                }
                (_, None) => Err(windows::core::Error::empty()),
            }
        }
    }

    /// 桌面专有的菜单（显示设置、个性化等）。文件夹视图只会按普通文件夹处理，
    /// 所以要指定登记位置，让系统另外生成一份
    unsafe fn desktop_menu(&self) -> windows::core::Result<IContextMenu> {
        unsafe {
            if !matches!(self.target, Target::Desktop(_)) {
                return Err(windows::core::Error::empty());
            }
            let keys = [open_key("DesktopBackground"), open_key(r"Directory\Background")];
            let folder: IShellFolder = self.item.BindToHandler(None, &BHID_SFObject)?;
            let pidl = SHGetIDListFromObject(&self.item)?;
            let mut setup = DEFCONTEXTMENU {
                pidlFolder: pidl,
                psf: ManuallyDrop::new(Some(folder)),
                cKeys: keys.len() as u32,
                aKeys: keys.as_ptr(),
                ..Default::default()
            };
            // 故意不提供窗口环境：桌面不算资源管理器窗口
            let menu = SHCreateDefaultContextMenu(&setup);
            ManuallyDrop::drop(&mut setup.psf);
            CoTaskMemFree(Some(pidl as *const _));
            menu
        }
    }

    /// 单独加载一个扩展，看它会往菜单里加什么
    unsafe fn handler_entries(&self, guid: &str) -> windows::core::Result<Vec<Entry>> {
        unsafe {
            let clsid = GUID::try_from(guid).map_err(|_| windows::core::Error::empty())?;
            // 有的扩展同时支持新旧两种接口，而文字并不相同（复制路径 / 复制文件地址）。
            // 读取到的完整菜单走的是旧接口，所以旧接口优先，没有内容时才用新接口
            if let Ok(entries) = self.classic_entries(&clsid) {
                if entries.iter().any(|e| !e.separator) {
                    return Ok(entries);
                }
            }
            let command: IExplorerCommand = CoCreateInstance(&clsid, None, CLSCTX_ALL)?;
            let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&self.item)?;
            let title = command.GetTitle(&items)?;
            let text = title.to_string().unwrap_or_default();
            CoTaskMemFree(Some(title.0 as *const _));
            Ok(vec![Entry { text, ..Default::default() }])
        }
    }

    /// 通过旧式接口取得扩展添加的菜单
    unsafe fn classic_entries(&self, clsid: &GUID) -> windows::core::Result<Vec<Entry>> {
        unsafe {
            let init: IShellExtInit = CoCreateInstance(clsid, None, CLSCTX_INPROC_SERVER)?;
            if let (Some(view), Ok(site)) = (&self.view, init.cast::<IObjectWithSite>()) {
                let _ = site.SetSite(view);
            }
            match &self.target {
                Target::Item(path) => {
                    let data: IDataObject = self.item.BindToHandler(None, &BHID_DataObject)?;
                    init.Initialize(None, &data, Some(class_key(path)))?;
                }
                // 空白处没有选中对象，只传所在文件夹
                _ => {
                    let pidl: *mut ITEMIDLIST = SHGetIDListFromObject(&self.item)?;
                    let key = open_key(r"Directory\Background");
                    let result = init.Initialize(Some(pidl), None, Some(key));
                    CoTaskMemFree(Some(pidl as *const _));
                    result?;
                }
            }
            Ok(query(&init.cast()?))
        }
    }
}

unsafe fn open_key(path: &str) -> HKEY {
    let wide = to_wide(path);
    let mut key = HKEY::default();
    unsafe {
        let _ = RegOpenKeyExW(HKEY_CLASSES_ROOT, PCWSTR(wide.as_ptr()), None, KEY_READ, &mut key);
    }
    key
}

/// 扩展初始化时要求传入对象所属的类
unsafe fn class_key(path: &str) -> HKEY {
    let file = std::path::Path::new(path);
    let class = if file.is_dir() {
        "Directory".to_string()
    } else {
        file.extension()
            .map(|e| format!(r"HKEY_CLASSES_ROOT\.{}", e.to_string_lossy()))
            .and_then(|k| crate::model::reg::get_string(&k, ""))
            .filter(|c| !c.is_empty())
            .unwrap_or("*".into())
    };
    unsafe { open_key(&class) }
}

/// 处理窗口消息一段时间，让视图完成初始化
fn pump(duration: Duration) {
    let end = Instant::now() + duration;
    let mut msg = MSG::default();
    while Instant::now() < end {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 反复查询直到菜单稳定
///
/// 新式扩展运行在另外的进程里，第一次查询时往往还没准备好，系统会先跳过它们，
/// 稍后再查才会出现。至少等 1 秒，并且连续两次结果一致才算稳定。
unsafe fn settle(menu: &IContextMenu, on_change: impl Fn(&[Entry])) -> Vec<Entry> {
    let start = Instant::now();
    let mut entries = unsafe { query(menu) };
    on_change(&entries);
    while start.elapsed() < Duration::from_millis(3000) {
        pump(Duration::from_millis(300));
        let next = unsafe { query(menu) };
        let same = next.len() == entries.len();
        if !same {
            on_change(&next);
        }
        entries = next;
        if same && start.elapsed() >= Duration::from_millis(1000) {
            break;
        }
    }
    entries
}

/// 合并桌面菜单：前半段（查看、刷新、粘贴）取自文件夹视图，后半段取自桌面专有菜单
fn merge_desktop(view: Vec<Entry>, desktop: Vec<Entry>) -> Vec<Entry> {
    /// 视图自带命令的内部名称。多次查询后系统可能不再返回名称，所以空名称也接受
    const VIEW_VERBS: [&str; 6] = ["", "refresh", "paste", "pastelink", "undo", "redo"];
    let known = |e: &Entry| !e.separator && desktop.iter().any(|d| d.text == e.text);
    let mut merged: Vec<Entry> = view
        .into_iter()
        // 从第一个两边都有的项（如“授予访问权限”“新建”）开始，改由桌面菜单提供
        .take_while(|e| !known(e))
        // 这一段里混有只在文件夹窗口中显示的命令菜单，桌面上并不会出现
        .filter(|e| e.separator || VIEW_VERBS.contains(&e.verb.as_str()))
        .collect();
    merged.push(Entry { separator: true, ..Default::default() });
    merged.extend(desktop);
    merged
}

unsafe fn read_entry(menu: &IContextMenu, popup: HMENU, index: u32) -> Option<Entry> {
    unsafe {
        let mut text = [0u16; 512];
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_STRING | MIIM_ID | MIIM_SUBMENU | MIIM_BITMAP,
            dwTypeData: PWSTR(text.as_mut_ptr()),
            cch: text.len() as u32 - 1,
            ..Default::default()
        };
        GetMenuItemInfoW(popup, index, true, &mut info).ok()?;
        if info.fType.contains(MFT_SEPARATOR) {
            return Some(Entry { separator: true, ..Default::default() });
        }
        let submenu = !info.hSubMenu.is_invalid();
        Some(Entry {
            separator: false,
            text: super::from_wide(&text),
            // 子菜单的编号不可靠，向扩展查询可能导致它崩溃
            verb: if submenu { String::new() } else { verb(menu, info.wID) },
            submenu,
            icon: read_bitmap(info.hbmpItem),
        })
    }
}

unsafe fn verb(menu: &IContextMenu, id: u32) -> String {
    if !(FIRST_ID..0x7FFF).contains(&id) {
        return String::new();
    }
    let mut buf = [0u16; 260];
    unsafe {
        let ok = menu.GetCommandString(
            (id - FIRST_ID) as usize,
            GCS_VERBW,
            None,
            PSTR(buf.as_mut_ptr() as *mut u8),
            buf.len() as u32 - 1,
        );
        if ok.is_ok() { super::from_wide(&buf) } else { String::new() }
    }
}

unsafe fn read_bitmap(bitmap: HBITMAP) -> Option<Bitmap> {
    // 小于 16 的是系统预定义的特殊值，并非真正的位图句柄
    let raw = bitmap.0 as isize;
    if (-1..16).contains(&raw) {
        return None;
    }
    let (pixels, width, height) = unsafe { icon::hbitmap_to_bgra(bitmap)? };
    (width <= 64 && height <= 64).then(|| Bitmap {
        width,
        height,
        data: pixels.iter().map(|b| format!("{b:02x}")).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_takes_view_commands_then_its_own() {
        let line = |text: &str, verb: &str| Entry {
            text: text.into(),
            verb: verb.into(),
            ..Default::default()
        };
        let sep = || Entry { separator: true, ..Default::default() };
        let view = vec![
            line("查看", ""), line("刷新", ""), sep(), line("粘贴", "paste"),
            line("VS Code", "VSCode"), sep(), line("新建", ""), sep(), line("属性", "properties"),
        ];
        let desktop = vec![line("重启", "r"), sep(), line("新建", ""), sep(), line("个性化", "p")];
        let texts: Vec<String> = merge_desktop(view, desktop)
            .into_iter()
            .filter(|e| !e.separator)
            .map(|e| e.text)
            .collect();
        assert_eq!(texts, ["查看", "刷新", "粘贴", "重启", "新建", "个性化"]);
    }
}
unsafe fn query(menu: &IContextMenu) -> Vec<Entry> {
    unsafe {
        let Ok(popup) = CreatePopupMenu() else {
            return Vec::new();
        };
        let flags = CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME;
        let _ = menu.QueryContextMenu(popup, 0, FIRST_ID, 0x7FFF, flags);
        let entries = (0..GetMenuItemCount(Some(popup)))
            .filter_map(|i| read_entry(menu, popup, i as u32))
            .collect();
        let _ = DestroyMenu(popup);
        entries
    }
}
