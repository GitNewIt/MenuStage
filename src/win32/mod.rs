//! Windows 系统调用封装

pub mod icon;
pub mod probe;
pub mod security;
pub mod update;

use std::ffi::c_void;
use std::io;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    ILCreateFromPathW, ILFree, PickIconDlg, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW,
    SHLoadIndirectString, SHOpenFolderAndSelectItems, ShellExecuteExW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{PCWSTR, w};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 主窗口标题，也用于单实例查找已打开的窗口
pub const WINDOW_TITLE: &str = "MenuStage 右键菜单管理器";

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 展开 `%SystemRoot%` 形式的环境变量；未知变量原样保留
pub fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 1..];
        let value = tail
            .find('%')
            .and_then(|end| Some((end, std::env::var(&tail[..end]).ok()?)));
        match value {
            Some((end, value)) => {
                out.push_str(&value);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('%');
                rest = tail;
            }
        }
    }
    out + rest
}

/// 解析 `@文件,-资源号` 形式的本地化字符串
pub fn load_indirect_string(source: &str) -> Option<String> {
    let wide = to_wide(source);
    let mut buf = [0u16; 1024];
    unsafe { SHLoadIndirectString(PCWSTR(wide.as_ptr()), &mut buf, None).ok()? };
    Some(from_wide(&buf))
}

/// 读取文件版本信息中的“文件说明”
pub fn file_description(path: &str) -> Option<String> {
    let wide = to_wide(path);
    let name = PCWSTR(wide.as_ptr());
    unsafe {
        let size = GetFileVersionInfoSizeW(name, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(name, None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let query = |key: &str| -> Option<(*const u16, usize)> {
            let key = to_wide(key);
            let mut ptr: *mut c_void = std::ptr::null_mut();
            let mut len = 0u32;
            let ok = VerQueryValueW(
                data.as_ptr() as *const c_void,
                PCWSTR(key.as_ptr()),
                &mut ptr,
                &mut len,
            );
            (ok.as_bool() && !ptr.is_null() && len > 0).then_some((ptr as *const u16, len as usize))
        };
        // 说明文本按“语言 + 代码页”分组存放，先取出实际使用的那一组
        let (lang, bytes) = query(r"\VarFileInfo\Translation")?;
        if bytes < 4 {
            return None;
        }
        let key = format!(r"\StringFileInfo\{:04x}{:04x}\FileDescription", *lang, *lang.add(1));
        let (text, len) = query(&key)?;
        let text = from_wide(std::slice::from_raw_parts(text, len)).trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

pub fn is_lbutton_down() -> bool {
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 }
}

pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

// ==================== 进程 ====================

/// 以管理员身份重新启动自己；用户在 UAC 中点“否”时返回 false
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe = to_wide(&exe.display().to_string());
    let result = unsafe {
        ShellExecuteW(None, w!("runas"), PCWSTR(exe.as_ptr()), None, None, SW_SHOWNORMAL)
    };
    // 按约定返回值大于 32 表示成功
    result.0 as isize > 32
}

/// 首个实例返回 true；已有实例时把它的窗口切到前台并返回 false
pub fn acquire_single_instance() -> bool {
    unsafe {
        // 互斥量句柄故意不关闭：它要活到进程结束，由系统回收
        let created = CreateMutexW(None, false, w!("Local\\MenuStage-SingleInstance"));
        if created.is_err() || GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let title = to_wide(WINDOW_TITLE);
        if let Ok(hwnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        false
    }
}

/// 重启当前登录会话的资源管理器，不影响其他已登录用户
pub fn restart_explorer() -> io::Result<()> {
    let mut session = 0;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session)? };
    // 结束失败（例如资源管理器本来就没在运行）也要继续启动，否则用户会没有桌面
    let _ = Command::new("taskkill.exe")
        .args(["/f", "/fi", &format!("SESSION eq {session}"), "/im", "explorer.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    Command::new(expand_env(r"%SystemRoot%\explorer.exe")).spawn()?;
    Ok(())
}

// ==================== 跳转 ====================

/// 在 STA 线程中执行需要 COM 的 Shell 操作，不阻塞界面
fn on_shell_thread(f: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        f();
        CoUninitialize();
    });
}

/// 打开所在文件夹并选中文件
pub fn open_location(path: &str) {
    let wide = to_wide(path);
    on_shell_thread(move || unsafe {
        let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
        if !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
        }
    });
}

/// 打开文件夹
pub fn open_folder(path: &std::path::Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    Command::new("explorer.exe").arg(path).spawn()?;
    Ok(())
}

/// 打开文件属性窗口
pub fn show_properties(path: &str) {
    let wide = to_wide(path);
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST,
            lpVerb: w!("properties"),
            lpFile: PCWSTR(wide.as_ptr()),
            nShow: SW_SHOW.0,
            ..Default::default()
        };
        let _ = ShellExecuteExW(&mut info);
    }
}

/// 打开注册表编辑器并定位到指定项
///
/// 注册表编辑器启动时会回到上次关闭的位置，先改写这个记录即可实现定位；`-m` 允许多开。
pub fn open_regedit(path: &str) -> io::Result<()> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Applets\Regedit")?
        .0;
    key.set_value("LastKey", &path)?;
    let file = to_wide(&expand_env(r"%SystemRoot%\regedit.exe"));
    unsafe {
        ShellExecuteW(None, None, PCWSTR(file.as_ptr()), w!("-m"), None, SW_SHOWNORMAL);
    }
    Ok(())
}

/// 系统自带的选择图标对话框，返回 `路径,序号`；取消返回 None。会阻塞当前线程
pub fn pick_icon(initial: &str, owner: isize) -> Option<String> {
    let mut buf = [0u16; 1024];
    for (dst, src) in buf.iter_mut().take(1023).zip(initial.encode_utf16()) {
        *dst = src;
    }
    let mut index = 0;
    let owner = (owner != 0).then_some(HWND(owner as *mut c_void));
    let picked = unsafe { PickIconDlg(owner, &mut buf, Some(&mut index)) };
    (picked != 0).then(|| format!("{},{index}", from_wide(&buf)))
}

/// 窗口的原生句柄；取不到时返回 0
pub fn window_handle(window: &gpui::Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

// ==================== 外观 ====================

pub fn system_is_light() -> bool {
    crate::model::reg::get_dword(
        r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    ) != Some(0)
}

/// 系统主题色，格式 0xRRGGBB
pub fn system_accent() -> u32 {
    crate::model::reg::get_dword(r"HKEY_CURRENT_USER\Software\Microsoft\Windows\DWM", "AccentColor")
        // 注册表里按 ABGR 存放，需要交换红蓝
        .map(|v| ((v & 0xFF) << 16) | (v & 0xFF00) | ((v >> 16) & 0xFF))
        .unwrap_or(0x0078D4)
}

/// Win11 使用新版图标字体，Win10 只有旧版；两者字符编码相同
pub fn icon_font() -> &'static str {
    static FONT: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        if std::path::Path::new(&expand_env(r"%SystemRoot%\Fonts\SegoeIcons.ttf")).is_file() {
            "Segoe Fluent Icons"
        } else {
            "Segoe MDL2 Assets"
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_known_variables_only() {
        let root = std::env::var("SystemRoot").unwrap();
        assert_eq!(expand_env(r"%SystemRoot%\x"), format!(r"{root}\x"));
        assert_eq!(expand_env(r#"a.exe "%1" %NoSuchVar_%"#), r#"a.exe "%1" %NoSuchVar_%"#);
    }

    #[test]
    fn reads_file_description() {
        let file = expand_env(r"%SystemRoot%\System32\notepad.exe");
        assert!(file_description(&file).is_some());
    }
}
pub mod action;
pub mod links;

/// 读 ini 文件中的一个值；不存在时返回 None
pub fn ini_get(file: &str, section: &str, key: &str) -> Option<String> {
    use windows::Win32::System::WindowsProgramming::GetPrivateProfileStringW;
    // 用一个不会出现的默认值区分“值为空”和“值不存在”
    const MISSING: &str = "\u{1}MenuStageMissing";
    let (file, section, key, default) = (to_wide(file), to_wide(section), to_wide(key), to_wide(MISSING));
    let mut buf = vec![0u16; 4096];
    let n = unsafe {
        GetPrivateProfileStringW(
            PCWSTR(section.as_ptr()),
            PCWSTR(key.as_ptr()),
            PCWSTR(default.as_ptr()),
            Some(&mut buf),
            PCWSTR(file.as_ptr()),
        )
    };
    let value = String::from_utf16_lossy(&buf[..n as usize]);
    (value != MISSING).then_some(value)
}

/// 写 ini 文件中的一个值；None 删除该值
pub fn ini_set(file: &str, section: &str, key: &str, value: Option<&str>) -> io::Result<()> {
    use windows::Win32::System::WindowsProgramming::WritePrivateProfileStringW;
    let (path, section, key) = (to_wide(file), to_wide(section), to_wide(key));
    let value = value.map(to_wide);
    unsafe {
        WritePrivateProfileStringW(
            PCWSTR(section.as_ptr()),
            PCWSTR(key.as_ptr()),
            value.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            PCWSTR(path.as_ptr()),
        )?
    };
    Ok(())
}
