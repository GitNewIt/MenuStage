//! 管理员权限与注册表所有权

use super::to_wide;
use crate::model::reg;
use std::io;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LUID, LocalFree, WIN32_ERROR};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_REGISTRY_KEY, SetEntriesInAclW,
    SetNamedSecurityInfoW, TRUSTEE_IS_GROUP, TRUSTEE_IS_SID, TRUSTEE_W,
};
use windows::Win32::Security::{
    ACL, AdjustTokenPrivileges, CreateWellKnownSid, DACL_SECURITY_INFORMATION, GetTokenInformation,
    LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    PSID, SE_PRIVILEGE_ENABLED, SECURITY_MAX_SID_SIZE, SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
    WinBuiltinAdministratorsSid,
};
use windows::Win32::System::Registry::KEY_ALL_ACCESS;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR, w};

/// 当前进程是否以管理员身份运行
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut info = TOKEN_ELEVATION::default();
        let mut size = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut info as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && info.TokenIsElevated != 0
    }
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.0 as i32))
    }
}

/// 启用“取得所有权”特权。管理员令牌里有这个特权，但默认是关闭的
fn enable_take_ownership() -> io::Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )?;
        let mut luid = LUID::default();
        let result = LookupPrivilegeValueW(None, w!("SeTakeOwnershipPrivilege"), &mut luid)
            .and_then(|_| {
                let privileges = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None)
            });
        let _ = CloseHandle(token);
        Ok(result?)
    }
}

/// 接管注册表项及其子项：所有者改为管理员组，并追加管理员组完全控制，保留原有权限规则
pub fn take_registry_ownership(path: &str) -> io::Result<()> {
    if !is_elevated() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "需要管理员权限",
        ));
    }
    enable_take_ownership()?;
    take_recursive(path)
}

fn take_recursive(path: &str) -> io::Result<()> {
    take_one(path)?;
    for name in reg::sub_keys(path) {
        take_recursive(&format!(r"{path}\{name}"))?;
    }
    Ok(())
}

fn take_one(path: &str) -> io::Result<()> {
    // 安全 API 使用的根键名没有 HKEY_ 前缀，且 HKEY_LOCAL_MACHINE 写作 MACHINE
    let object = path
        .replacen("HKEY_LOCAL_MACHINE", "MACHINE", 1)
        .replacen("HKEY_CLASSES_ROOT", "CLASSES_ROOT", 1)
        .replacen("HKEY_CURRENT_USER", "CURRENT_USER", 1);
    let name = to_wide(&object);
    let name = PCWSTR(name.as_ptr());
    unsafe {
        let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut sid_len = sid.len() as u32;
        let admins = PSID(sid.as_mut_ptr() as *mut _);
        CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(admins), &mut sid_len)?;

        // 1. 先成为所有者，所有者才一定有权修改权限列表
        check(SetNamedSecurityInfoW(
            name,
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION,
            Some(admins),
            None,
            None,
            None,
        ))?;

        // 2. 读出现有权限列表，追加一条管理员组完全控制
        let mut old: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        check(GetNamedSecurityInfoW(
            name,
            SE_REGISTRY_KEY,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old),
            None,
            &mut descriptor,
        ))?;
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: KEY_ALL_ACCESS.0,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_GROUP,
                // TRUSTEE_IS_SID 时该字段按约定存放 SID 指针
                ptstrName: PWSTR(admins.0 as *mut u16),
                ..Default::default()
            },
        };
        let mut new: *mut ACL = std::ptr::null_mut();
        let result = check(SetEntriesInAclW(Some(&[access]), Some(old), &mut new)).and_then(|_| {
            check(SetNamedSecurityInfoW(
                name,
                SE_REGISTRY_KEY,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(new),
                None,
            ))
        });
        let _ = LocalFree(Some(HLOCAL(new as *mut _)));
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}
