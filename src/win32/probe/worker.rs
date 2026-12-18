//! 将菜单查询隔离在当前用户的普通权限进程中。主程序继续负责写入和确认。
//! 跨权限启动不依赖标准句柄继承，使用一次性本地管道传输请求及逐行结果。
use super::{Request, STEP_TIMEOUT, TIMEOUT, to_wide};
use std::path::Path;
use std::{
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, HANDLE},
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS,
            SECURITY_SQOS_PRESENT,
        },
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateGuid, CoCreateInstance,
                CoInitializeEx, CoUninitialize, IServiceProvider,
            },
            Pipes::*,
            Threading::*,
            Variant::VARIANT,
        },
        UI::Shell::{
            IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser,
            SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        },
    },
    core::{BSTR, Interface, PCWSTR, PWSTR},
};

fn handle(h: &impl AsRawHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// 从桌面视图取得正在运行的 Explorer 的 Shell 对象。直接创建 Shell.Application
/// 可能继承主程序的管理员权限，无法保证和用户在桌面右键时处于同一个环境。
fn launch(exe: &Path, id: &str) -> windows::core::Result<()> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _com = Apartment;
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let empty = VARIANT::default();
        let mut hwnd = 0;
        let desktop =
            windows.FindWindowSW(&VARIANT::from(0i32), &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser =
            desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        // 桌面视图的背景对象只接受 IDispatch 请求，再查询文件夹自动化接口。
        let background: windows::Win32::System::Com::IDispatch =
            browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = background.cast()?;
        let shell: IShellDispatch2 = folder.Application()?.cast()?;
        let args = format!("--probe-pipe {id}");
        shell.ShellExecute(
            &BSTR::from(exe.to_string_lossy().as_ref()),
            &VARIANT::from(args.as_str()),
            &empty,
            &VARIANT::from("open"),
            &VARIANT::from(0i32),
        )
    }
}

/// ShellExecute 不返回进程句柄。发送菜单请求前按管道服务端 PID 核对程序路径。
/// 仅查询路径，不对管道另一端的进程申请终止权限。
fn verify_server(file: &File, exe: &Path) -> io::Result<()> {
    unsafe {
        let mut pid = 0;
        GetNamedPipeServerProcessId(handle(file), &mut pid)?;
        let process =
            OwnedHandle::from_raw_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?.0);
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(
            handle(&process),
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        if !path.eq_ignore_ascii_case(&exe.to_string_lossy()) {
            return Err(io::Error::other(t!("菜单读取进程路径不匹配")));
        }
    }
    Ok(())
}

fn pipe_name(id: &str) -> String {
    format!(r"\\.\pipe\MenuStage-{id}")
}

pub(super) fn start(request: &Request, deadline: Instant) -> io::Result<File> {
    let id = format!("{:032x}", unsafe { CoCreateGuid()? }.to_u128());
    let exe = std::env::current_exe()?;
    let end = deadline.min(Instant::now() + STEP_TIMEOUT);
    // 使用单独的 STA 线程，避免后台任务线程已有 COM 模式不一致或 Explorer 无响应。
    let (tx, rx) = std::sync::mpsc::channel();
    let app = exe.clone();
    let key = id.clone();
    std::thread::spawn(move || {
        let _ = tx.send(launch(&app, &key));
    });
    let name = pipe_name(&id);
    let mut file = loop {
        // 管道由低权限子进程创建。禁止服务端模拟主进程身份，并核对创建者的 PID。
        match OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags((SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS).0)
            .open(&name)
        {
            Ok(f) => break f,
            Err(e) if e.kind() == io::ErrorKind::NotFound && Instant::now() < end => {
                if let Ok(Err(err)) = rx.try_recv() {
                    return Err(io::Error::other(t!("无法通过资源管理器启动菜单读取进程：{}", err)));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::other(t!("等待资源管理器启动普通权限菜单读取进程超时")));
            }
            Err(e) => return Err(e),
        }
    };
    verify_server(&file, &exe)?;
    writeln!(file, "{}", serde_json::to_string(request)?)?;
    Ok(file)
}

pub(super) fn serve(id: &str) -> io::Result<()> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || crate::win32::security::elevation()? {
        return Err(io::Error::other(t!("无效的菜单读取环境")));
    }
    // 主程序意外退出时避免留下等待连接或卡在第三方扩展中的进程。
    std::thread::spawn(|| {
        std::thread::sleep(TIMEOUT + Duration::from_secs(2));
        std::process::exit(1)
    });
    let name = to_wide(&pipe_name(id));
    let mut file = unsafe {
        let h = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            None,
        );
        if h.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        let file = File::from_raw_handle(h.0);
        if let Err(e) = ConnectNamedPipe(h, None)
            && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return Err(e.into());
        }
        file
    };
    let mut request = String::new();
    BufReader::new(&file).read_line(&mut request)?;
    super::run_to(&request, &mut file);
    // 命名管道服务端退出前等待客户端读完最后一批消息。
    unsafe { FlushFileBuffers(handle(&file))? };
    Ok(())
}
