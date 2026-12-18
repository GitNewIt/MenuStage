//! 执行“常用菜单”里的命令：`MenuStage.exe --menu <动作> [参数]`
//!
//! 由资源管理器在用户点击菜单时启动，没有主窗口，也不会弹出黑窗口。
//! 需要管理员权限的动作会以同样的参数重新启动自己，由系统弹出 UAC 确认。

use super::{CREATE_NO_WINDOW, expand_env, from_wide, links, security, to_wide};
use crate::model::reg;
use std::io::{self, Error};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, KF_FLAG_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHELLSTATEA,
    SHGetKnownFolderPath, SHGetSetSettings, SSF_SHOWSUPERHIDDEN, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_SETFOREGROUND,
    MB_YESNO, MESSAGEBOX_STYLE, MessageBoxW, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, SendMessageTimeoutW,
    WM_SETTINGCHANGE,
};
use windows::core::{PCWSTR, w};

pub fn run(args: &[String]) {
    if let Err(e) = dispatch(args) {
        message(&e.to_string(), MB_ICONERROR);
    }
}

fn dispatch(args: &[String]) -> io::Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["copy-content", file] => copy_text(&read_text(Path::new(file))?),
        ["copy-path", path] => copy_text(path),
        ["hash", file] => show_hash(file),
        ["own", path] => elevated(&args, || take_ownership(Path::new(path))),
        ["shortcut", path] => desktop_shortcut(Path::new(path)),
        ["attr", kind, path] => set_visibility(Path::new(path), kind),
        ["cmd-admin", dir] => {
            let dir = dir.strip_suffix(r"\.").unwrap_or(dir);
            shell_execute("cmd.exe", &format!("/s /k pushd \"{dir}\""), true)
        }
        ["super-hidden"] => toggle_super_hidden(),
        ["drive-letters"] => toggle_drive_letters(),
        ["volume-bars"] => elevated(&args, toggle_volume_bars),
        ["color", mode] => set_app_color(*mode == "light"),
        ["power", plan] => set_power_plan(plan),
        ["wallpaper"] => show_wallpaper(),
        ["restart-explorer"] => super::restart_explorer(),
        ["hosts"] => shell_execute("notepad.exe", &expand_env(r"%SystemRoot%\System32\drivers\etc\hosts"), true),
        ["flush-dns"] => {
            quiet("ipconfig.exe", &["/flushdns"], t!("刷新 DNS 缓存失败"))?;
            message(t!("已刷新 DNS 缓存。"), MB_ICONINFORMATION);
            Ok(())
        }
        ["battery"] => battery_report(),
        _ => Err(Error::other(t!("不认识的菜单命令，请在 MenuStage 里重新打开该菜单的开关"))),
    }
}

// ==================== 辅助 ====================

fn message(text: &str, style: MESSAGEBOX_STYLE) -> bool {
    let text = to_wide(text);
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("MenuStage"), style | MB_SETFOREGROUND) == IDYES }
}

/// 已是管理员则直接执行，否则以管理员身份用同样的参数重新启动自己
fn elevated(args: &[&str], f: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    if security::is_elevated() {
        return f();
    }
    let exe = std::env::current_exe()?.display().to_string();
    let args: Vec<String> = args.iter().map(|a| quote(a)).collect();
    shell_execute(&exe, &format!("--menu {}", args.join(" ")), true)
}

/// 加引号。结尾的反斜杠要加倍，否则会把后面的引号转义掉
fn quote(arg: &str) -> String {
    let slashes = arg.len() - arg.trim_end_matches('\\').len();
    format!("\"{arg}{}\"", "\\".repeat(slashes))
}

/// 通过系统外壳启动程序。用户在 UAC 中选“否”不算错误
fn shell_execute(file: &str, args: &str, admin: bool) -> io::Result<()> {
    const CANCELLED: i32 = 1223;
    let (file, args) = (to_wide(file), to_wide(args));
    let verb = if admin { w!("runas") } else { w!("open") };
    let result = unsafe {
        ShellExecuteW(None, verb, PCWSTR(file.as_ptr()), PCWSTR(args.as_ptr()), None, SW_SHOWNORMAL)
    };
    let error = Error::last_os_error();
    // 按约定返回值大于 32 表示成功
    if result.0 as isize > 32 || error.raw_os_error() == Some(CANCELLED) { Ok(()) } else { Err(error) }
}

/// 不显示黑窗口地运行系统命令
fn quiet(program: &str, args: &[&str], error: &str) -> io::Result<()> {
    let output = Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).output()?;
    if output.status.success() { Ok(()) } else { Err(Error::other(error.to_string())) }
}

/// 让已打开的文件夹窗口按新设置刷新
fn refresh_explorer() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) }
}

// ==================== 剪贴板 ====================

fn copy_text(text: &str) -> io::Result<()> {
    let wide = to_wide(text);
    unsafe {
        // 剪贴板可能正被其他程序占用，稍等再试
        let mut opened = OpenClipboard(None);
        for _ in 0..20 {
            if opened.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            opened = OpenClipboard(None);
        }
        opened.map_err(|_| Error::other(t!("剪贴板正被其他程序占用，请稍后再试")))?;
        let result = (|| -> windows::core::Result<()> {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            std::ptr::copy_nonoverlapping(wide.as_ptr(), GlobalLock(memory) as *mut u16, wide.len());
            let _ = GlobalUnlock(memory);
            const CF_UNICODETEXT: u32 = 13;
            // 成功后内存归系统所有，失败时才需要自己释放
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(e);
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        Ok(result?)
    }
}

fn read_text(file: &Path) -> io::Result<String> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    if file.metadata()?.len() > LIMIT {
        return Err(Error::other(t!("文件超过 32 MB，不适合复制到剪贴板")));
    }
    decode(&std::fs::read(file)?).ok_or_else(|| Error::other(t!("这不是文本文件，无法复制内容")))
}

/// 依次按 BOM、UTF-8、系统编码（中文系统为 GBK）识别文本；含有空字节的视为二进制文件
fn decode(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|b| read([b[0], b[1]])).collect();
        Some(String::from_utf16_lossy(&units))
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => return utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => return utf16(rest, u16::from_be_bytes),
        _ => {}
    }
    if bytes.contains(&0) {
        return None;
    }
    if let Ok(text) = std::str::from_utf8(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)) {
        return Some(text.to_string());
    }
    unsafe {
        let len = MultiByteToWideChar(CP_ACP, Default::default(), bytes, None);
        let mut wide = vec![0; len as usize];
        MultiByteToWideChar(CP_ACP, Default::default(), bytes, Some(&mut wide));
        Some(String::from_utf16_lossy(&wide))
    }
}

// ==================== 文件 ====================

/// 在 PowerShell 窗口里显示哈希值。路径经环境变量传入，文件名含引号等字符时也不会被当成代码
fn show_hash(file: &str) -> io::Result<()> {
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    const SCRIPT: &str = "$Host.UI.RawUI.WindowTitle='哈希值'; $env:MENUSTAGE_FILE; \
        'MD5','SHA1','SHA256','SHA384','SHA512' | ForEach-Object { \
        Get-FileHash -LiteralPath $env:MENUSTAGE_FILE -Algorithm $_ } | Format-List Algorithm,Hash";
    Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", SCRIPT])
        .env("MENUSTAGE_FILE", file)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?;
    Ok(())
}

/// 磁盘根目录和系统目录不允许取得所有权，改乱权限会导致系统无法正常工作
fn is_protected(path: &Path) -> bool {
    let system = PathBuf::from(expand_env("%SystemRoot%").to_lowercase());
    let path = PathBuf::from(path.to_string_lossy().to_lowercase());
    path.parent().is_none() || path.starts_with(&system)
}

fn take_ownership(path: &Path) -> io::Result<()> {
    let folder = path.is_dir();
    if is_protected(path) {
        return Err(Error::other(t!("这是磁盘根目录或系统目录，改动权限可能让系统无法正常工作，已取消。")));
    }
    let question = t!("要取得下面这个文件夹及其全部内容的所有权吗？\n\n{}\n\n管理员会获得完全控制，原来的所有者会被替换，且无法自动还原。", path.display());
    if folder && !message(&question, MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) {
        return Ok(());
    }
    let target = path.to_string_lossy();
    let mut own = vec!["/f", &*target, "/a"];
    // 用 SID 表示管理员组，避免不同语言的系统组名不同
    let mut grant = vec![&*target, "/grant", "*S-1-5-32-544:F", "/c", "/q"];
    if folder {
        // 不跟随链接，避免改到文件夹以外的内容
        own.extend(["/r", "/skipsl", "/d", "y"]);
        grant.extend(["/t", "/l"]);
    }
    let error = t!("部分内容没有处理成功，可能正被其他程序使用或受安全软件保护。");
    quiet("takeown.exe", &own, error)?;
    quiet("icacls.exe", &grant, error)?;
    message(t!("已取得所有权，管理员现在可以完全控制。"), MB_ICONINFORMATION);
    Ok(())
}

fn desktop_shortcut(path: &Path) -> io::Result<()> {
    let desktop = unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)?;
        let text = raw.to_string();
        CoTaskMemFree(Some(raw.0 as *const _));
        PathBuf::from(text.map_err(Error::other)?)
    };
    let name = if path.is_dir() { path.file_name() } else { path.file_stem() }
        .ok_or(Error::other(t!("无法为它创建快捷方式")))?
        .to_string_lossy()
        .into_owned();
    let link = (1..1000)
        .map(|i| desktop.join(if i == 1 { format!("{name}.lnk") } else { format!("{name} ({i}).lnk") }))
        .find(|p| !p.exists())
        .ok_or(Error::other(t!("桌面上的同名快捷方式太多了")))?;
    links::create(&link, &path.to_string_lossy(), "", "", false)
}

fn set_visibility(path: &Path, kind: &str) -> io::Result<()> {
    match kind {
        "normal" => links::set_visibility(path, false, false),
        "hidden" => links::set_visibility(path, true, false),
        "system" => links::set_visibility(path, true, true),
        _ => Err(Error::other(t!("不认识的隐藏方式"))),
    }
}

// ==================== 系统设置 ====================

/// “显示系统隐藏文件”在 SHELLSTATE 位域中的位置
const SUPER_HIDDEN: i32 = 1 << 15;

fn toggle_super_hidden() -> io::Result<()> {
    let mut state = SHELLSTATEA::default();
    unsafe {
        SHGetSetSettings(Some(&mut state), SSF_SHOWSUPERHIDDEN, false);
        state._bitfield1 ^= SUPER_HIDDEN;
        // 通过系统接口设置，已打开的文件夹窗口会立即刷新
        SHGetSetSettings(Some(&mut state), SSF_SHOWSUPERHIDDEN, true);
    }
    Ok(())
}

fn toggle_drive_letters() -> io::Result<()> {
    const KEY: &str = r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Explorer";
    const NAME: &str = "ShowDriveLettersFirst";
    const HIDE: u32 = 2;
    let next = if reg::get_dword(KEY, NAME) == Some(HIDE) { 0 } else { HIDE };
    reg::set_dword(KEY, NAME, next)?;
    refresh_explorer();
    Ok(())
}

fn toggle_volume_bars() -> io::Result<()> {
    const KEY: &str = r"HKEY_LOCAL_MACHINE\SOFTWARE\Classes\Drive";
    const BARS: &str = "prop:*System.PercentFull;System.Computer.DecoratedFreeSpace;System.Volume.FileSystem";
    const TEXT: &str = "prop:System.FreeSpace;System.Capacity";
    let shown = reg::get_string(KEY, "TileInfo").as_deref() == Some(BARS);
    reg::set_string(KEY, "TileInfo", if shown { TEXT } else { BARS })?;
    refresh_explorer();
    Ok(())
}

fn set_app_color(light: bool) -> io::Result<()> {
    const KEY: &str = r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    reg::set_dword(KEY, "AppsUseLightTheme", light as u32)?;
    unsafe {
        // 通知所有程序颜色已变化。有程序卡死时最多等一秒
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(w!("ImmersiveColorSet").as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1000,
            None,
        );
    }
    Ok(())
}

fn set_power_plan(plan: &str) -> io::Result<()> {
    let id = match plan {
        "saver" => "a1841308-3541-4fab-bc81-f71556f20b4a",
        "high" => "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
        _ => "381b4222-f694-41f0-9685-ff5bb260df2e",
    };
    quiet("powercfg.exe", &["/setactive", id], t!("这台电脑没有这个电源计划。"))
}

fn show_wallpaper() -> io::Result<()> {
    let file = reg::get_string(r"HKEY_CURRENT_USER\Control Panel\Desktop", "WallPaper")
        .filter(|f| Path::new(f).is_file())
        .ok_or(Error::other(t!("没有找到壁纸文件，当前可能使用纯色背景或 Windows 聚焦。")))?;
    // /select 与路径之间不能有空格，标准的参数转义会破坏这个格式
    Command::new("explorer.exe").raw_arg(format!("/select,\"{file}\"")).spawn()?;
    Ok(())
}

fn battery_report() -> io::Result<()> {
    let file = std::env::temp_dir().join("MenuStage-BatteryReport.html");
    let path = file.to_string_lossy();
    quiet("powercfg.exe", &["/batteryreport", "/output", &path], t!("无法生成报告，这台电脑可能没有电池。"))?;
    shell_execute(&path, "", false)
}

// ==================== 拖入文件 ====================

/// 最近一次拖入的文件，由界面定时取走
static DROPPED: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

pub fn take_dropped() -> Option<String> {
    DROPPED.lock().take()
}

/// 让窗口接受从资源管理器拖入的文件
///
/// 本程序以管理员身份运行，而资源管理器是普通权限，系统会拦截新式的 OLE 拖放。
/// 因此注销界面库登记的拖放，改用旧式的 WM_DROPFILES，并放行这条路径用到的三个消息。
pub fn accept_drops(window: isize) {
    use windows::Win32::System::Ole::RevokeDragDrop;
    use windows::Win32::UI::Shell::{DragAcceptFiles, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, MSGFLT_ALLOW, WM_COPYDATA, WM_DROPFILES,
    };
    // 系统内部用来跨进程传递拖放数据的消息，没有公开名称
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    if window == 0 {
        return;
    }
    let hwnd = HWND(window as *mut _);
    unsafe {
        let _ = RevokeDragDrop(hwnd);
        for message in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
            let _ = ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None);
        }
        let _ = SetWindowSubclass(hwnd, Some(on_message), 1, 0);
        DragAcceptFiles(hwnd, true);
    }
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Shell::{DefSubclassProc, DragFinish, DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, WM_DROPFILES};
    if message != WM_DROPFILES {
        return unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    }
    let drop = HDROP(wparam.0 as *mut _);
    let mut buf = vec![0u16; 32768];
    unsafe {
        // 一次拖入多个时只看第一个
        if DragQueryFileW(drop, 0, Some(&mut buf)) > 0 {
            *DROPPED.lock() = Some(from_wide(&buf));
            let _ = SetForegroundWindow(hwnd);
        }
        DragFinish(drop);
    }
    Default::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_text_encodings() {
        assert_eq!(decode("中文 abc".as_bytes()).unwrap(), "中文 abc");
        assert_eq!(decode(b"\xEF\xBB\xBFabc").unwrap(), "abc");
        assert_eq!(decode(b"\xFF\xFEa\0b\0").unwrap(), "ab");
        assert_eq!(decode(b"\xFE\xFF\0a\0b").unwrap(), "ab");
        assert_eq!(decode(b"MZ\x00\x01"), None);
        assert_eq!(decode(b"").unwrap(), "");
    }

    #[test]
    fn quotes_trailing_backslashes() {
        assert_eq!(quote(r"C:\a b"), r#""C:\a b""#);
        assert_eq!(quote(r"C:\"), r#""C:\\""#);
    }

    #[test]
    fn system_folders_are_protected() {
        assert!(is_protected(Path::new(r"C:\")));
        assert!(is_protected(Path::new(&expand_env(r"%SystemRoot%\System32"))));
        assert!(is_protected(Path::new(&expand_env("%SystemRoot%").to_uppercase())));
        assert!(!is_protected(Path::new(r"C:\WindowsBackup\a")));
    }

    /// 只读取不修改：确认位域位置正确，否则切换时会误改其他设置
    #[test]
    fn super_hidden_bit_matches_registry() {
        let mut state = SHELLSTATEA::default();
        unsafe { SHGetSetSettings(Some(&mut state), SSF_SHOWSUPERHIDDEN, false) };
        let key = r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
        let expected = reg::get_dword(key, "ShowSuperHidden").unwrap_or(0) != 0;
        assert_eq!(state._bitfield1 & SUPER_HIDDEN != 0, expected);
    }
}
