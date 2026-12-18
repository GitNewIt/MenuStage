//! 检查更新与自我替换
//!
//! - 查询：读 GitHub 的 `releases/latest`，版本号取 tag（去掉开头的 v），与编译时的版本比较。
//! - 下载：取名为 `MenuStage.exe` 的附件，校验大小和 GitHub 提供的 SHA-256 摘要，不符就放弃。
//! - 替换：运行中的 exe 不能覆盖但可以改名。先把自己改名为 `.old`，再把新文件改成原名，
//!   然后以 `--updated <旧进程号>` 启动新程序；新程序等旧进程退出后删掉 `.old`。任一步失败都按逆序还原。
//!
//! 联网用系统自带的 WinHTTP，自动使用系统代理设置。请求里只带通用的程序名，不带任何用户信息。

use std::fs;
use std::io::{self, Error};
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::core::{PCWSTR, w};

/// 发布附件中程序文件的名称
const ASSET: &str = "MenuStage.exe";
/// 新版程序不会小于这个大小，用来挡住被代理或网关替换成网页的下载结果
const MIN_SIZE: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    /// 发布页地址，用于“更新说明”
    pub page: String,
    pub asset: Option<Asset>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    /// 小写十六进制；旧的发布没有摘要时为 None
    pub sha256: Option<String>,
}

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// `latest` 是否比 `current` 新。按点分的数字逐段比较，非数字段当 0
pub fn newer(current: &str, latest: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> {
        v.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse().unwrap_or(0)).collect()
    };
    let (a, b) = (parts(current), parts(latest));
    let n = a.len().max(b.len());
    let at = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..n).map(|i| at(&b, i).cmp(&at(&a, i))).find(|o| o.is_ne()) == Some(std::cmp::Ordering::Greater)
}

/// 解析 releases/latest 的返回内容
fn parse_release(json: &str) -> io::Result<Release> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| Error::other(t!("更新信息格式不对：{}", e)))?;
    let tag = v["tag_name"].as_str().ok_or(Error::other(t!("更新信息里没有版本号")))?;
    let asset = v["assets"].as_array().into_iter().flatten().find(|a| {
        a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(ASSET))
    });
    Ok(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        asset: asset.and_then(|a| {
            Some(Asset {
                url: a["browser_download_url"].as_str()?.to_string(),
                size: a["size"].as_u64()?,
                sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(str::to_lowercase),
            })
        }),
    })
}

/// 查询最新发布（较慢，应在后台线程调用）
pub fn latest() -> io::Result<Release> {
    let repo = env!("CARGO_PKG_REPOSITORY").trim_end_matches('/');
    let path = repo.strip_prefix("https://github.com/").ok_or(Error::other(t!("仓库地址不是 GitHub")))?;
    let body = get(&format!("https://api.github.com/repos/{path}/releases/latest"))?;
    parse_release(&String::from_utf8_lossy(&body))
}

/// 下载并校验新版程序，返回文件内容（较慢，应在后台线程调用）
pub fn download(asset: &Asset) -> io::Result<Vec<u8>> {
    let bytes = get(&asset.url)?;
    verify(&bytes, asset)?;
    Ok(bytes)
}

fn verify(bytes: &[u8], asset: &Asset) -> io::Result<()> {
    if bytes.len() as u64 != asset.size || asset.size < MIN_SIZE || !bytes.starts_with(b"MZ") {
        return Err(Error::other(t!("下载的文件不完整，请稍后重试")));
    }
    if let Some(want) = &asset.sha256
        && sha256(bytes)? != *want
    {
        return Err(Error::other(t!("下载的文件校验不通过，已放弃更新")));
    }
    Ok(())
}

fn sha256(data: &[u8]) -> io::Result<String> {
    let mut out = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    if status.is_err() {
        return Err(Error::other(t!("计算校验值失败：{}", format!("{status:?}"))));
    }
    Ok(out.iter().map(|b| format!("{b:02x}")).collect())
}

fn old_file(exe: &Path) -> PathBuf {
    exe.with_extension("exe.old")
}

/// 用下载好的内容替换当前程序并启动新程序。成功后调用方应立即退出
pub fn install(bytes: &[u8], readonly: bool) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let new = exe.with_extension("exe.new");
    let old = old_file(&exe);
    fs::write(&new, bytes)?;
    let _ = fs::remove_file(&old);
    if let Err(e) = fs::rename(&exe, &old) {
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    // 从这里起，原程序在 .old。失败时把它改回原名
    let restore = |e: io::Error| {
        let _ = fs::remove_file(&exe);
        let _ = fs::rename(&old, &exe);
        let _ = fs::remove_file(&new);
        e
    };
    fs::rename(&new, &exe).map_err(restore)?;
    let mut cmd = Command::new(&exe);
    cmd.arg("--updated").arg(std::process::id().to_string());
    if readonly {
        cmd.arg("--readonly");
    }
    cmd.spawn().map_err(restore)?;
    Ok(())
}

/// 新程序启动时调用：等旧进程退出，再删掉旧文件。找不到旧进程或文件时什么也不做
pub fn finish(old_pid: Option<u32>) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    if let Some(pid) = old_pid
        && let Ok(h) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }
    {
        unsafe {
            WaitForSingleObject(h, 10_000);
            let _ = CloseHandle(h);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(old_file(&exe));
    }
}

// ==================== WinHTTP ====================

/// 自动关闭的 WinHTTP 句柄
struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(h: *mut core::ffi::c_void) -> io::Result<Self> {
        if h.is_null() { Err(Error::last_os_error()) } else { Ok(Self(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// 以 GET 读取一个 https 地址的全部内容，自动跟随跳转
fn get(url: &str) -> io::Result<Vec<u8>> {
    let rest = url.strip_prefix("https://").ok_or(Error::other(t!("只支持 https 地址")))?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let host = crate::win32::to_wide(host);
    let path = crate::win32::to_wide(&path);
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("MenuStage-Updater"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        // 解析、连接、发送 15 秒，接收 60 秒
        WinHttpSetTimeouts(session.0, 15_000, 15_000, 15_000, 60_000)?;
        let connect = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let headers = crate::win32::to_wide("Accept: application/vnd.github+json\r\n");
        WinHttpSendRequest(request.0, Some(&headers[..headers.len() - 1]), None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut _),
            &mut len,
            std::ptr::null_mut(),
        )?;
        match status {
            200 => {}
            404 => return Err(Error::other(t!("还没有发布任何版本"))),
            403 | 429 => return Err(Error::other(t!("GitHub 暂时限制了查询次数，请稍后再试"))),
            s => return Err(Error::other(t!("服务器返回了错误（{}）", s))),
        }
        let mut body = vec![];
        loop {
            let mut available = 0u32;
            WinHttpQueryDataAvailable(request.0, &mut available)?;
            if available == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + available as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(request.0, body[start..].as_mut_ptr() as *mut _, available, &mut read)?;
            body.truncate(start + read as usize);
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("0.1.0", "0.2.0"));
        assert!(newer("0.1.0", "v0.1.1"));
        assert!(newer("0.9.0", "0.10.0"));
        assert!(newer("1.0", "1.0.1"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.2.0", "v0.1.9"));
    }

    #[test]
    fn parses_release_and_verifies() -> io::Result<()> {
        let json = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/x/y/releases/tag/v0.2.0",
            "assets":[{"name":"other.zip","browser_download_url":"https://a/b","size":1},
            {"name":"MenuStage.exe","browser_download_url":"https://a/MenuStage.exe","size":3,
             "digest":"sha256:BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"}]}"#;
        let r = parse_release(json)?;
        assert_eq!(r.version, "0.2.0");
        let asset = r.asset.unwrap();
        assert_eq!(asset.url, "https://a/MenuStage.exe");
        // "abc" 的 SHA-256
        assert_eq!(sha256(b"abc")?, asset.sha256.clone().unwrap());
        // 太小或不是 exe 的内容一律拒绝
        assert!(verify(b"abc", &asset).is_err());
        let mut big = vec![0u8; MIN_SIZE as usize];
        big[..2].copy_from_slice(b"MZ");
        let ok = Asset { url: String::new(), size: big.len() as u64, sha256: Some(sha256(&big)?) };
        verify(&big, &ok)?;
        assert!(verify(&big, &Asset { sha256: Some("00".into()), ..ok }).is_err());
        assert!(parse_release("{}").is_err());
        Ok(())
    }
}
