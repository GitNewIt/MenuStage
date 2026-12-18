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
            HashData, IShellLinkDataList, IShellLinkW, PropertiesSystem::IPropertyStore, SHFILEINFOW,
            SHGFI_DISPLAYNAME, SHGetFileInfoW, SLDF_RUNAS_USER, SLGP_RAWPATH, ShellLink, StrCmpLogicalW,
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
/// 只读(1)、隐藏(2)、系统(4)。分组目录须带只读属性，系统才会读取其中的 desktop.ini
const READONLY: u32 = 1;
const HIDDEN_SYSTEM: u32 = 2 | 4;
const NORMAL: u32 = 0x80;

/// 创建一个空分组
pub fn init_group(dir: &Path) -> io::Result<()> {
    fs::create_dir(dir)?;
    let ini = dir.join("desktop.ini");
    fs::write(&ini, [255, 254])?;
    set_attributes(&ini, HIDDEN_SYSTEM)?;
    set_attributes(dir, READONLY)
}
/// 使用第一个空闲编号新建分组
pub fn new_group() -> io::Result<PathBuf> {
    let root = root(true);
    let dir = (1..100)
        .map(|i| root.join(format!("Group{i}")))
        .find(|p| !p.exists())
        .ok_or(io::Error::other(t!("分组数量过多")))?;
    init_group(&dir)?;
    Ok(dir)
}
/// 复制整个目录，保留隐藏等属性
pub fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    let attr = from.symlink_metadata()?.file_attributes() & (READONLY | HIDDEN_SYSTEM);
    set_attributes(to, if attr == 0 { NORMAL } else { attr })
}
/// 删除整个目录，先去掉会妨碍删除的只读属性
pub fn remove_dir(dir: &Path) -> io::Result<()> {
    set_attributes(dir, NORMAL)?;
    fs::remove_dir_all(dir)
}
/// 用系统为新用户准备的同名分组替换当前分组
pub fn reset_group(dir: &Path) -> io::Result<()> {
    let source = expand_env(r"%SystemDrive%\Users\Default\AppData\Local\Microsoft\Windows\WinX");
    let source = Path::new(&source).join(dir.file_name().unwrap());
    if !source.is_dir() {
        return Err(io::Error::other(t!("这是自己新建的分组，系统没有对应的默认内容")));
    }
    replace_group(dir, &source)
}
/// 旧分组先改名留底，复制失败时换回来
fn replace_group(dir: &Path, source: &Path) -> io::Result<()> {
    let old = dir.with_file_name(format!("MenuStageTemp{}", std::process::id()));
    fs::rename(dir, &old)?;
    if let Err(e) = copy_dir(source, dir) {
        let _ = fs::remove_dir_all(dir);
        fs::rename(&old, dir)?;
        return Err(e);
    }
    remove_dir(&old)
}
/// 在分组里排到最前的新文件路径。组内按文件名倒序显示，因此取最大编号加一
pub fn numbered(group: &Path, name: &str) -> io::Result<PathBuf> {
    let max = files(group)?
        .iter()
        .filter_map(|p| p.file_name()?.to_str()?.split_once(" - ")?.0.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    if max >= 99 {
        return Err(io::Error::other(t!("分组的两位排序编号已用完")));
    }
    Ok(group.join(format!("{:02} - {name}", max + 1)))
}
/// 移到另一个分组，显示名随文件一起迁移
pub fn regroup(p: &Path, group: &Path) -> io::Result<PathBuf> {
    let file = p.file_name().unwrap().to_string_lossy();
    let dest = numbered(group, file.split_once(" - ").map_or(&*file, |(_, name)| name))?;
    let name = label(p);
    move_file(p, &dest)?;
    if let Err(e) = rename(&dest, &name).and_then(|_| rename(p, "")) {
        let _ = rename(&dest, "");
        let _ = move_file(&dest, p);
        let _ = rename(p, &name);
        return Err(e);
    }
    Ok(dest)
}
pub fn hidden(p: &Path) -> io::Result<bool> {
    Ok(p.symlink_metadata()?.file_attributes() & 2 != 0)
}
/// 分别设置隐藏和系统属性，其余属性不变
pub fn set_visibility(p: &Path, hidden: bool, system: bool) -> io::Result<()> {
    let attr = p.symlink_metadata()?.file_attributes() & !HIDDEN_SYSTEM;
    let attr = attr | if hidden { 2 } else { 0 } | if system { 4 } else { 0 };
    set_attributes(p, if attr == 0 { NORMAL } else { attr })
}
pub fn hide(p: &Path, on: bool) -> io::Result<()> {
    let attr = p.symlink_metadata()?.file_attributes();
    set_attributes(p, if on { attr | 2 } else { attr & !2 })
}
fn set_attributes(p: &Path, attr: u32) -> io::Result<()> {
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
/// 写校验属性时要求以读写方式载入，只读载入会被拒绝访问
fn load(p: &Path, mode: STGM) -> windows::core::Result<(Apartment, IShellLinkW)> {
    let (guard, l) = link()?;
    unsafe { l.cast::<IPersistFile>()?.Load(PCWSTR(to_wide(&p.to_string_lossy()).as_ptr()), mode)? }
    Ok((guard, l))
}
/// 修改现有快捷方式。系统会拒绝覆盖隐藏文件，所以已禁用的项要临时取消隐藏再保存
fn edit(p: &Path, change: impl FnOnce(&IShellLinkW) -> windows::core::Result<()>) -> io::Result<()> {
    let (_guard, l) = load(p, STGM_READWRITE)?;
    change(&l)?;
    let disabled = hidden(p)?;
    if disabled {
        hide(p, false)?;
    }
    let result = save(p, &l);
    if disabled {
        hide(p, true)?;
    }
    Ok(result?)
}
pub fn icon(p: &Path, value: &str) -> io::Result<()> {
    edit(p, |l| set_icon(l, value))
}
pub struct Info {
    /// 目标程序。指向控制面板等系统对象时为空
    pub target: String,
    pub args: String,
    pub admin: bool,
}
pub fn info(p: &Path) -> io::Result<Info> {
    let (_guard, l) = load(p, STGM_READ)?;
    let mut buf = vec![0u16; 32768];
    unsafe {
        l.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let target = super::from_wide(&buf);
        buf.fill(0);
        l.GetArguments(&mut buf)?;
        let flags = l.cast::<IShellLinkDataList>()?.GetFlags()?;
        Ok(Info { target, args: super::from_wide(&buf), admin: flags & SLDF_RUNAS_USER.0 as u32 != 0 })
    }
}
pub fn command(p: &Path, target: &str, args: &str, winx: bool) -> io::Result<()> {
    edit(p, |l| unsafe {
        l.SetPath(PCWSTR(to_wide(target).as_ptr()))?;
        l.SetArguments(PCWSTR(to_wide(args).as_ptr()))?;
        // 校验值由目标和参数算出，命令变了必须重写，否则 Win+X 不再显示它
        if winx { sign(l, target, args) } else { Ok(()) }
    })
}
pub fn admin(p: &Path, on: bool) -> io::Result<()> {
    edit(p, |l| unsafe {
        let list = l.cast::<IShellLinkDataList>()?;
        let flag = SLDF_RUNAS_USER.0 as u32;
        let flags = list.GetFlags()?;
        list.SetFlags(if on { flags | flag } else { flags & !flag })
    })
}
/// 写入 Win+X 校验值，系统只显示校验值正确的快捷方式
fn sign(l: &IShellLinkW, target: &str, args: &str) -> windows::core::Result<()> {
    unsafe {
        let store = l.cast::<IPropertyStore>()?;
        let key = PROPERTYKEY { fmtid: GUID::from_u128(0xfb8d2d7b_90d1_4e34_bf60_6eac09922bbf), pid: 2 };
        let mut val = PROPVARIANT::default();
        // VT_UI4 对应 ulVal，无堆内存需要释放。
        let inner = &mut *val.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = hash(&expand_env(target), args)?;
        store.SetValue(&key, &val)?;
        store.Commit()
    }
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
            sign(&l, target, args)?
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
            .ok_or(io::Error::other(t!("快捷方式缺少排序编号")))
    }
    let (x, m) = parts(a)?;
    let (y, n) = parts(b)?;
    if x == y {
        return Err(io::Error::other(t!("排序编号重复")));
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
    #[ignore = "只读核对本机 Win+X 自带快捷方式的校验值，依赖用户环境"]
    fn hash_matches_system_links() -> io::Result<()> {
        let mut checked = 0;
        for p in groups()?.iter().flat_map(|g| files(g).unwrap_or_default()) {
            if p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("lnk")) {
                continue;
            }
            let i = info(&p)?;
            let (_guard, l) = load(&p, STGM_READ)?;
            let key = PROPERTYKEY { fmtid: GUID::from_u128(0xfb8d2d7b_90d1_4e34_bf60_6eac09922bbf), pid: 2 };
            unsafe {
                let v = l.cast::<IPropertyStore>()?.GetValue(&key)?;
                let inner = &*v.Anonymous.Anonymous;
                let same = inner.vt == VT_UI4 && inner.Anonymous.ulVal == hash(&expand_env(&i.target), &i.args)?;
                println!("{} 有校验值={} 一致={same} 目标={}", p.file_name().unwrap().display(), inner.vt == VT_UI4, i.target);
                checked += same as usize;
            }
        }
        assert!(checked > 0);
        Ok(())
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
        // dest 处于隐藏状态，同时验证已禁用的项也能修改
        icon(&dest, &format!("{target},0"))?;
        command(&dest, &target, "new args", true)?;
        admin(&dest, true)?;
        assert!(hidden(&dest)?);
        let i = info(&dest)?;
        assert!(i.target.eq_ignore_ascii_case(&target) && i.args == "new args" && i.admin);
        admin(&dest, false)?;
        assert!(!info(&dest)?.admin);
        // 从磁盘重新加载，确保图标修改没有清除 Win+X 校验属性。
        unsafe {
            let (_guard, l) = link()?;
            l.cast::<IPersistFile>()?.Load(PCWSTR(to_wide(&dest.to_string_lossy()).as_ptr()), STGM_READ)?;
            let key = PROPERTYKEY { fmtid: GUID::from_u128(0xfb8d2d7b_90d1_4e34_bf60_6eac09922bbf), pid: 2 };
            let v = l.cast::<IPropertyStore>()?.GetValue(&key)?;
            assert_eq!(v.Anonymous.Anonymous.vt, VT_UI4);
            assert_eq!(v.Anonymous.Anonymous.Anonymous.ulVal, hash(&target, "new args")?);
        }
        // 换分组：编号接在目标组之后，显示名一起迁移，原组不留残余
        let group = dir.join("Group9");
        init_group(&group)?;
        let moved = regroup(&dest, &group)?;
        assert_eq!(moved, group.join("01 - a.lnk"));
        assert_eq!(label(&moved), "中文显示名");
        assert_eq!(label(&dest), "");
        assert!(hidden(&moved)? && !dest.exists());
        // 恢复默认：整组替换，来源缺失时保持原样
        let source = dir.join("source");
        init_group(&source)?;
        fs::write(source.join("1 - x.lnk"), "x")?;
        replace_group(&group, &source)?;
        assert!(group.join("1 - x.lnk").exists() && !moved.exists());
        assert!(replace_group(&group, &dir.join("missing")).is_err());
        assert!(group.join("1 - x.lnk").exists());
        remove_dir(&group)?;
        remove_dir(&source)?;
        fs::remove_dir_all(dir)
    }
}
