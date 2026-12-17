//! SendTo 和 Win+X 的文件、显示名和快捷方式。所有 COM 对象都在调用线程释放。
use super::{expand_env, to_wide};
use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, MoveFileW, SetFileAttributesW},
        System::{
            Com::{StructuredStorage::PROPVARIANT, *},
            Variant::VT_UI4,
            WindowsProgramming::*,
        },
        UI::Shell::{
            HashData, IShellLinkW, PropertiesSystem::IPropertyStore, SHFILEINFOW, SHGFI_DISPLAYNAME,
            SHGetFileInfoW, ShellLink, StrCmpLogicalW,
        },
    },
    core::{GUID, Interface, PCWSTR, w},
};

pub fn root(winx: bool) -> PathBuf {
    PathBuf::from(expand_env(if winx {
        r"%LOCALAPPDATA%\Microsoft\Windows\WinX"
    } else {
        r"%APPDATA%\Microsoft\Windows\SendTo"
    }))
}
/// 目录内的文件，按文件名倒序，即 Win+X 的显示顺序。“发送到”需另按显示名排序
pub fn files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut v = fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect::<io::Result<Vec<_>>>()?;
    v.sort_by_cached_key(|p| std::cmp::Reverse(p.to_string_lossy().to_lowercase()));
    Ok(v)
}
pub fn groups() -> io::Result<Vec<PathBuf>> {
    Ok(files(&root(true))?
        .into_iter()
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_lowercase()
                    .strip_prefix("group")
                    .is_some_and(|n| n.parse::<u32>().is_ok())
        })
        .collect())
}
pub fn hidden(p: &Path) -> io::Result<bool> {
    Ok(p.symlink_metadata()?.file_attributes() & 2 != 0)
}
pub fn hide(p: &Path, on: bool) -> io::Result<()> {
    let attr = p.symlink_metadata()?.file_attributes();
    let attr = if on { attr | 2 } else { attr & !2 };
    unsafe {
        SetFileAttributesW(PCWSTR(to_wide(&p.to_string_lossy()).as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(attr))?
    };
    Ok(())
}
fn profile(p: &Path) -> (Vec<u16>, Vec<u16>) {
    (
        to_wide(&p.with_file_name("desktop.ini").to_string_lossy()),
        to_wide(&p.file_name().unwrap().to_string_lossy()),
    )
}
pub fn label(p: &Path) -> String {
    let (ini, key) = profile(p);
    let mut buf = [0; 4096];
    let n = unsafe {
        GetPrivateProfileStringW(
            w!("LocalizedFileNames"),
            PCWSTR(key.as_ptr()),
            PCWSTR::null(),
            Some(&mut buf),
            PCWSTR(ini.as_ptr()),
        )
    };
    String::from_utf16_lossy(&buf[..n as usize])
}
/// 系统显示的文件名。`.mydocs` 等类型的扩展名始终隐藏，不能自行拼接或截断
pub fn display_name(p: &Path) -> Option<String> {
    let _com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok().then_some(Apartment) };
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(to_wide(&p.to_string_lossy()).as_ptr()),
            Default::default(),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        )
    };
    let name = super::from_wide(&info.szDisplayName);
    (ok != 0 && !name.is_empty()).then_some(name)
}
/// 与资源管理器一致的名称比较：中文按拼音，数字按大小
pub fn compare(a: &str, b: &str) -> std::cmp::Ordering {
    unsafe { StrCmpLogicalW(PCWSTR(to_wide(a).as_ptr()), PCWSTR(to_wide(b).as_ptr())) }.cmp(&0)
}
pub fn rename(p: &Path, name: &str) -> io::Result<()> {
    let (ini, key) = profile(p);
    let file = p.with_file_name("desktop.ini");
    // 新建的 ini 预写 UTF-16 BOM，否则 profile API 用系统代码页写入会损坏中文名。
    if !file.exists() {
        if name.is_empty() {
            return Ok(());
        }
        use std::io::Write;
        fs::File::create_new(&file)?.write_all(&[255, 254])?;
        hide(&file, true)?;
    }
    let value = to_wide(name);
    unsafe {
        WritePrivateProfileStringW(
            w!("LocalizedFileNames"),
            PCWSTR(key.as_ptr()),
            if name.is_empty() { PCWSTR::null() } else { PCWSTR(value.as_ptr()) },
            PCWSTR(ini.as_ptr()),
        )?
    };
    Ok(())
}
fn hash(target: &str, args: &str) -> windows::core::Result<u32> {
    let mut path = target.to_string();
    for (env, id) in [
        ("%ProgramFiles%", "905e63b6-c1bf-494e-b29c-65b732d3d21a"),
        (r"%SystemRoot%\System32", "1ac14e77-02e7-4e5d-b744-2eb1ae5198b7"),
        ("%SystemRoot%", "f38bf404-1d43-42f2-9305-67de0b28fc23"),
    ] {
        let dir = expand_env(env);
        if path.get(..dir.len()).is_some_and(|s| s.eq_ignore_ascii_case(&dir))
            && path.as_bytes().get(dir.len()) == Some(&b'\\')
        {
            path = format!("{{{id}}}{}", &path[dir.len()..]);
            break;
        }
    }
    // 校验输入不含末尾 NUL，固定句中有两个空格。HashData 的输出长度也参与计算。
    let data: Vec<_> = format!("{path}{args}do not prehash links.  this should only be done by the user.")
        .to_lowercase()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut out = vec![0; data.len()];
    unsafe { HashData(&data, &mut out)? }
    Ok(u32::from_le_bytes(out[..4].try_into().unwrap()))
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
fn link() -> windows::core::Result<(Apartment, IShellLinkW)> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let guard = Apartment;
        Ok((guard, CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?))
    }
}
fn save(p: &Path, l: &IShellLinkW) -> windows::core::Result<()> {
    unsafe { l.cast::<IPersistFile>()?.Save(PCWSTR(to_wide(&p.to_string_lossy()).as_ptr()), true) }
}
fn set_icon(l: &IShellLinkW, icon: &str) -> windows::core::Result<()> {
    let (file, i) = crate::model::text::parse_icon(icon);
    unsafe { l.SetIconLocation(PCWSTR(to_wide(&file).as_ptr()), i) }
}
pub fn icon(p: &Path, value: &str) -> io::Result<()> {
    let (_guard, l) = link()?;
    unsafe { l.cast::<IPersistFile>()?.Load(PCWSTR(to_wide(&p.to_string_lossy()).as_ptr()), STGM_READ)? }
    set_icon(&l, value)?;
    save(p, &l)?;
    Ok(())
}
pub fn create(p: &Path, target: &str, args: &str, icon: &str, winx: bool) -> io::Result<()> {
    let (_guard, l) = link()?;
    unsafe {
        l.SetPath(PCWSTR(to_wide(target).as_ptr()))?;
        l.SetArguments(PCWSTR(to_wide(args).as_ptr()))?;
        if !icon.is_empty() {
            set_icon(&l, icon)?
        }
        if winx {
            let store = l.cast::<IPropertyStore>()?;
            let key = PROPERTYKEY { fmtid: GUID::from_u128(0xfb8d2d7b_90d1_4e34_bf60_6eac09922bbf), pid: 2 };
            let mut val = PROPVARIANT::default();
            // VT_UI4 对应 ulVal，无堆内存需要释放。
            let inner = &mut *val.Anonymous.Anonymous;
            inner.vt = VT_UI4;
            inner.Anonymous.ulVal = hash(target, args)?;
            store.SetValue(&key, &val)?;
            store.Commit()?;
        }
    }
    let tmp = p.with_extension(format!("{}.tmp.lnk", std::process::id()));
    fs::File::create_new(&tmp)?;
    let result = save(&tmp, &l).map_err(io::Error::from).and_then(|_| move_file(&tmp, p));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
// MoveFileW 在目标已存在时失败，避免覆盖同组其他快捷方式。
fn move_file(a: &Path, b: &Path) -> io::Result<()> {
    unsafe {
        MoveFileW(
            PCWSTR(to_wide(&a.to_string_lossy()).as_ptr()),
            PCWSTR(to_wide(&b.to_string_lossy()).as_ptr()),
        )?
    };
    Ok(())
}
pub fn swap(a: &Path, b: &Path) -> io::Result<PathBuf> {
    fn parts(p: &Path) -> io::Result<(&str, &str)> {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.split_once(" - "))
            .ok_or(io::Error::other("快捷方式缺少排序编号"))
    }
    let (x, m) = parts(a)?;
    let (y, n) = parts(b)?;
    if x == y {
        return Err(io::Error::other("排序编号重复"));
    }
    let dest = a.with_file_name(format!("{y} - {m}"));
    let other = b.with_file_name(format!("{x} - {n}"));
    let (one, two) = (label(a), label(b));
    let tmp = a.with_extension("menustage-tmp");
    move_file(a, &tmp)?;
    if let Err(e) = move_file(b, &other) {
        let _ = move_file(&tmp, a);
        return Err(e);
    }
    if let Err(e) = move_file(&tmp, &dest) {
        let _ = move_file(&other, b);
        let _ = move_file(&tmp, a);
        return Err(e);
    }
    if let Err(e) = rename(a, "")
        .and_then(|_| rename(b, ""))
        .and_then(|_| rename(&dest, &one))
        .and_then(|_| rename(&other, &two))
    {
        let _ = move_file(&dest, &tmp);
        let _ = move_file(&other, b);
        let _ = move_file(&tmp, a);
        let _ = rename(a, &one);
        let _ = rename(b, &two);
        return Err(e);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_sort_like_explorer() {
        let mut names = ["项目10", "项目2", "项目1"];
        names.sort_by(|a, b| compare(a, b));
        assert_eq!(names, ["项目1", "项目2", "项目10"]);
    }
    #[test]
    fn shortcut_round_trip() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("MenuStageLinks-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let a = dir.join("01 - a.lnk");
        let b = dir.join("02 - b.lnk");
        let target = expand_env(r"%SystemRoot%\System32\notepad.exe");
        create(&a, &target, "test", "", true)?;
        create(&b, &target, "", "", false)?;
        rename(&a, "中文显示名")?;
        rename(&b, "另一个")?;
        hide(&a, true)?;
        let dest = swap(&a, &b)?;
        assert!(hidden(&dest)?);
        assert_eq!(label(&dest), "中文显示名");
        assert_eq!(label(&dir.join("01 - b.lnk")), "另一个");
        icon(&dest, &format!("{target},0"))?;
        // 从磁盘重新加载，确保图标修改没有清除 Win+X 校验属性。
        unsafe {
            let (_guard, l) = link()?;
            l.cast::<IPersistFile>()?.Load(PCWSTR(to_wide(&dest.to_string_lossy()).as_ptr()), STGM_READ)?;
            let key = PROPERTYKEY { fmtid: GUID::from_u128(0xfb8d2d7b_90d1_4e34_bf60_6eac09922bbf), pid: 2 };
            let v = l.cast::<IPropertyStore>()?.GetValue(&key)?;
            assert_eq!(v.Anonymous.Anonymous.vt, VT_UI4);
            assert_eq!(v.Anonymous.Anonymous.Anonymous.ulVal, hash(&target, "test")?);
        }
        fs::remove_dir_all(dir)
    }
}
