//! 管理员权限与注册表所有权

use super::to_wide;
use crate::model::reg;
use std::io;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LUID, LocalFree, WIN32_ERROR};
use windows::Win32::Security::Authorization::{
    DENY_ACCESS, EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_REGISTRY_KEY, SetEntriesInAclW,
    SetNamedSecurityInfoW, TRUSTEE_IS_GROUP, TRUSTEE_IS_SID, TRUSTEE_W,
};
use windows::Win32::Security::{
    ACCESS_DENIED_ACE, ACL, AdjustTokenPrivileges, CreateWellKnownSid, DACL_SECURITY_INFORMATION, DeleteAce,
    GetAce, GetTokenInformation, IsWellKnownSid, LUID_AND_ATTRIBUTES, NO_INHERITANCE, LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SE_PRIVILEGE_ENABLED, SECURITY_MAX_SID_SIZE, SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation, WinBuiltinAdministratorsSid, WinWorldSid,
};
use windows::Win32::Storage::FileSystem::DELETE;
use windows::Win32::System::Registry::{KEY_ALL_ACCESS, KEY_CREATE_SUB_KEY, KEY_SET_VALUE};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR, w};

/// 当前进程是否以管理员身份运行
pub fn is_elevated() -> bool {
    elevation().unwrap_or(false)
}

/// 菜单读取进程必须分清“未提权”和“无法查询”，避免误用管理员权限加载扩展。
pub(super) fn elevation() -> windows::core::Result<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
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
        ok.map(|_| info.TokenIsElevated != 0)
    }
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code.0 as i32)) }
}

/// 启用“取得所有权”特权。管理员令牌里有这个特权，但默认是关闭的
fn enable_take_ownership() -> io::Result<()> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token)?;
        let mut luid = LUID::default();
        let result = LookupPrivilegeValueW(None, w!("SeTakeOwnershipPrivilege"), &mut luid).and_then(|_| {
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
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
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, t!("需要管理员权限")));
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

/// 安全 API 使用的根键名没有 HKEY_ 前缀，且 HKEY_LOCAL_MACHINE 写作 MACHINE
fn object_name(path: &str) -> Vec<u16> {
    to_wide(
        &path
            .replacen("HKEY_LOCAL_MACHINE", "MACHINE", 1)
            .replacen("HKEY_CLASSES_ROOT", "CLASSES_ROOT", 1)
            .replacen("HKEY_CURRENT_USER", "CURRENT_USER", 1),
    )
}

/// 取出注册表项的权限列表交给 `f`。列表位于系统分配的内存里，`f` 结束后释放
fn with_acl<T>(path: &str, f: impl FnOnce(PCWSTR, *mut ACL) -> io::Result<T>) -> io::Result<T> {
    let name = object_name(path);
    let name = PCWSTR(name.as_ptr());
    let mut acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        check(GetNamedSecurityInfoW(
            name,
            SE_REGISTRY_KEY,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut acl),
            None,
            &mut descriptor,
        ))?;
        let result = f(name, acl);
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

/// “拒绝所有人”规则在列表中的位置，从后往前排，便于逐条删除
unsafe fn lock_rules(acl: *mut ACL) -> Vec<u32> {
    const ACCESS_DENIED: u8 = 1;
    if acl.is_null() {
        return vec![];
    }
    unsafe {
        (0..(*acl).AceCount as u32)
            .rev()
            .filter(|&i| {
                let mut ace = std::ptr::null_mut();
                if GetAce(acl, i, &mut ace).is_err() {
                    return false;
                }
                let ace = ace as *const ACCESS_DENIED_ACE;
                (*ace).Header.AceType == ACCESS_DENIED
                    && IsWellKnownSid(PSID(&raw const (*ace).SidStart as *mut _), WinWorldSid).as_bool()
            })
            .collect()
    }
}

/// 该项是否已锁定，即是否有“拒绝所有人写入”的规则
pub fn is_locked(path: &str) -> bool {
    with_acl(path, |_, acl| Ok(unsafe { !lock_rules(acl).is_empty() })).unwrap_or(false)
}

/// 锁定后任何程序（包括系统和本程序）都不能改写该项的值，直到解锁。读取不受影响
pub fn set_lock(path: &str, on: bool) -> io::Result<()> {
    with_acl(path, |name, acl| unsafe {
        let rules = lock_rules(acl);
        // 已经是想要的状态
        if on != rules.is_empty() {
            return Ok(());
        }
        let store = |acl: *mut ACL| {
            check(SetNamedSecurityInfoW(
                name,
                SE_REGISTRY_KEY,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            ))
        };
        if !on {
            for i in rules {
                DeleteAce(acl, i)?;
            }
            return store(acl);
        }
        let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut sid_len = sid.len() as u32;
        let everyone = PSID(sid.as_mut_ptr() as *mut _);
        CreateWellKnownSid(WinWorldSid, None, Some(everyone), &mut sid_len)?;
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: DELETE.0 | KEY_SET_VALUE.0 | KEY_CREATE_SUB_KEY.0,
            grfAccessMode: DENY_ACCESS,
            grfInheritance: NO_INHERITANCE,
            Trustee: TRUSTEE_W {
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_GROUP,
                ptstrName: PWSTR(everyone.0 as *mut u16),
                ..Default::default()
            },
        };
        let mut new: *mut ACL = std::ptr::null_mut();
        let result = check(SetEntriesInAclW(Some(&[access]), Some(acl), &mut new)).and_then(|_| store(new));
        let _ = LocalFree(Some(HLOCAL(new as *mut _)));
        result
    })
}

fn take_one(path: &str) -> io::Result<()> {
    let name = object_name(path);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_blocks_writes_until_unlocked() {
        let path = format!(r"HKEY_CURRENT_USER\Software\MenuStageTest\lock{}", std::process::id());
        reg::create(&path).unwrap();
        reg::set_string(&path, "a", "1").unwrap();
        assert!(!is_locked(&path));
        set_lock(&path, true).unwrap();
        set_lock(&path, true).unwrap();
        assert!(is_locked(&path));
        // 直接打开写入，绕开 reg 模块“被拒绝时接管所有权”的逻辑
        let sub = path.split_once('\\').unwrap().1;
        let write = || {
            winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                .open_subkey_with_flags(sub, winreg::enums::KEY_SET_VALUE)
        };
        let denied = write().is_err();
        let readable = reg::get_string(&path, "a");
        set_lock(&path, false).unwrap();
        assert!(denied);
        assert_eq!(readable.as_deref(), Some("1"));
        assert!(!is_locked(&path) && write().is_ok());
        reg::delete_tree(&path).unwrap();
    }
}
