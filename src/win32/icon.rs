//! 菜单图标的后台提取与缓存
//!
//! 在独立的 STA 线程里提取，界面线程只查缓存，不会因为读取大文件而卡顿。
//! 像素处理部分移植自同作者的 TileStart。

use super::to_wide;
use crate::model::{menu::Icon, text};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use parking_lot::Mutex;
use smallvec::smallvec;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DIBSECTION, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHDefExtractIconW, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

type Key = (Icon, i32);
/// None 表示正在加载或加载失败，界面显示占位图标
type Cache = Arc<Mutex<HashMap<Key, Option<Arc<RenderImage>>>>>;

pub struct IconCache {
    cache: Cache,
    tx: Sender<Key>,
    done: Receiver<()>,
}

impl IconCache {
    pub fn new() -> Self {
        let cache: Cache = Default::default();
        let (tx, rx) = unbounded::<Key>();
        let (done_tx, done) = unbounded();
        let shared = cache.clone();
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
            for key in rx {
                let image = load(&key.0, key.1);
                shared.lock().insert(key, image);
                if done_tx.send(()).is_err() {
                    break;
                }
            }
        });
        Self { cache, tx, done }
    }

    /// 取图标；首次请求时投递到后台，加载好之前返回 None。`size` 为物理像素
    pub fn get(&self, icon: &Icon, size: i32) -> Option<Arc<RenderImage>> {
        let key = (icon.clone(), size);
        let mut cache = self.cache.lock();
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        cache.insert(key.clone(), None);
        let _ = self.tx.send(key);
        None
    }

    /// 是否有新图标加载完成（需要重绘）
    pub fn poll(&self) -> bool {
        self.done.try_iter().count() > 0
    }

    pub fn clear(&self) {
        self.cache.lock().clear();
    }
}

fn load(icon: &Icon, size: i32) -> Option<Arc<RenderImage>> {
    match icon {
        Icon::Resource(file, index) => {
            let path = text::full_path(file)?;
            if is_direct_image_ext(&path) {
                return load_direct_image_icon(&path, size as u32);
            }
            extract_resource(&path, *index, size).or_else(|| shell_icon(&path, size))
        }
        Icon::File(path) if is_direct_image_ext(path) => load_direct_image_icon(path, size as u32),
        Icon::File(path) => shell_icon(path, size),
    }
}

/// 把真实菜单里的小图标转成可绘制的图片
pub fn from_bitmap(bitmap: &super::probe::Bitmap) -> Option<Arc<RenderImage>> {
    let mut pixels: Vec<u8> = (0..bitmap.data.len() / 2)
        .map(|i| u8::from_str_radix(bitmap.data.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect::<Option<_>>()?;
    if pixels.len() != (bitmap.width * bitmap.height * 4) as usize {
        return None;
    }
    // 菜单位图的颜色已经乘过透明度，而 GPUI 需要未乘过的颜色，这里除回去
    for px in pixels.chunks_exact_mut(4) {
        let alpha = px[3] as u32;
        if alpha > 0 && alpha < 255 {
            for c in &mut px[..3] {
                *c = (*c as u32 * 255 / alpha).min(255) as u8;
            }
        }
    }
    let (pixels, w, h) = pad_bgra_transparent(pixels, bitmap.width, bitmap.height, 2);
    let image = RgbaImage::from_raw(w as u32, h as u32, pixels)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(image)])))
}

fn to_image((buf, w, h): (Vec<u8>, i32, i32), size: i32) -> Option<Arc<RenderImage>> {
    // 四周留 2px 透明边：GPUI 的贴图紧密排列，满铺图标的边缘会渗到相邻图标上
    let pad = 2;
    let inner = (size - pad * 2).max(12);
    let (buf, w, h) = resize_bgra_premul(buf, w, h, inner, inner)?;
    let (buf, w, h) = pad_bgra_transparent(buf, w, h, pad);
    let image = RgbaImage::from_raw(w as u32, h as u32, buf)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(image)])))
}

/// 提取 dll/exe 中指定序号的图标；负数为资源编号
fn extract_resource(path: &str, index: i32, size: i32) -> Option<Arc<RenderImage>> {
    let wide = to_wide(path);
    unsafe {
        let mut hicon = HICON::default();
        // 取 2 倍大小再缩小，边缘更平滑
        let want = (size * 2).min(256) as u32;
        SHDefExtractIconW(PCWSTR(wide.as_ptr()), index, 0, Some(&mut hicon), None, want)
            .ok()
            .ok()?;
        if hicon.is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let pixels = GetIconInfo(hicon, &mut info)
            .ok()
            .and_then(|_| hbitmap_to_bgra(info.hbmColor));
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
        let _ = DestroyIcon(hicon);
        to_image(pixels?, size)
    }
}

/// 文件在资源管理器中显示的图标
fn shell_icon(path: &str, size: i32) -> Option<Arc<RenderImage>> {
    let wide = to_wide(path);
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let mut pixels = fetch_bgra(&factory, 128)?;
        // 没有高清图标的程序，系统会给出“大画布 + 细边框 + 中央小图标”，逐级取更小的原图
        for fallback in [64, 48, 32, 16] {
            if fallback >= pixels.1 {
                continue;
            }
            if !is_small_icon_on_canvas(&pixels.0, pixels.1, pixels.2) {
                break;
            }
            pixels = fetch_bgra(&factory, fallback)?;
        }
        to_image(pixels, size)
    }
}
/// 在预乘 Alpha 空间对 32bpp BGRA 位图进行高质量重采样（缩小用 Lanczos3、放大用 CatmullRom），
/// 再反预乘回直通 Alpha，兼顾锐利抗锯齿且不产生半透明暗环。
fn resize_bgra_premul(
    mut buf: Vec<u8>,
    w: i32,
    h: i32,
    dst_w: i32,
    dst_h: i32,
) -> Option<(Vec<u8>, i32, i32)> {
    if w <= 0 || h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return None;
    }
    if w == dst_w && h == dst_h {
        return Some((buf, w, h));
    }
    // 1. 转预乘 Alpha（通道顺序 BGRA 与 RGBA 线性插值完全对称，无需额外交换通道）
    for px in buf.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
        }
    }
    let img = RgbaImage::from_raw(w as u32, h as u32, buf)?;
    let filter = if dst_w < w || dst_h < h {
        image::imageops::FilterType::Lanczos3
    } else {
        image::imageops::FilterType::CatmullRom
    };
    let mut out = image::imageops::resize(&img, dst_w as u32, dst_h as u32, filter).into_raw();
    // 2. 反预乘回直通 Alpha（GPUI D3D11 polychrome_sprite 使用直通 Alpha 混合）
    for px in out.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((px[0] as u32 * 255 + a / 2) / a).min(255) as u8;
            px[1] = ((px[1] as u32 * 255 + a / 2) / a).min(255) as u8;
            px[2] = ((px[2] as u32 * 255 + a / 2) / a).min(255) as u8;
        }
    }
    Some((out, dst_w, dst_h))
}

fn is_direct_image_ext(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "ico"
            )
        })
}

/// 将本地图片/ICO 文件等比居中缩放到 `size × size` 透明正方形并转为 GPUI D3D11 所需的 BGRA
///
/// 四周保留至少 2px 全透明保护边，避免在 GPUI D3D11 零间隔共享纹理图集中产生边缘渗漏。
fn load_direct_image_icon(path: &str, size: u32) -> Option<Arc<RenderImage>> {
    let dyn_img = image::open(path).ok()?;
    let pad = 2u32;
    let inner = size.saturating_sub(pad * 2).max(1);
    let resized = dyn_img
        .resize(inner, inner, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (rw, rh) = resized.dimensions();
    let mut canvas = RgbaImage::from_pixel(size, size, image::Rgba([0, 0, 0, 0]));
    let ox = (size.saturating_sub(rw)) / 2;
    let oy = (size.saturating_sub(rh)) / 2;
    image::imageops::overlay(&mut canvas, &resized, ox as i64, oy as i64);

    let mut bgra = canvas.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    // 外扩贴图边缘 RGB 到四周透明保护边（保持 Alpha=0），避免 D3D11 直通 Alpha 双线性采样产生暗灰边
    bleed_transparent_border_bgra(
        &mut bgra,
        size as usize,
        size as usize,
        ox as usize,
        oy as usize,
        rw as usize,
        rh as usize,
    );
    let buf = RgbaImage::from_raw(size, size, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buf)])))
}

/// 将内容区域 `[ox..ox+cw, oy..oy+ch]` 最外圈不透明像素的 RGB 外扩到画布其余透明保护区（保持 Alpha=0）
fn bleed_transparent_border_bgra(
    buf: &mut [u8],
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    cw: usize,
    ch: usize,
) {
    if cw == 0 || ch == 0 || ox + cw > w || oy + ch > h {
        return;
    }
    let stride = w * 4;
    let x_end = ox + cw - 1;
    let y_end = oy + ch - 1;
    for y in 0..h {
        let in_y = y >= oy && y <= y_end;
        let sy = y.clamp(oy, y_end);
        for x in 0..w {
            if in_y && x >= ox && x <= x_end {
                continue;
            }
            let sx = x.clamp(ox, x_end);
            let s = sy * stride + sx * 4;
            if buf[s + 3] > 0 {
                let d = y * stride + x * 4;
                buf[d] = buf[s];
                buf[d + 1] = buf[s + 1];
                buf[d + 2] = buf[s + 2];
                buf[d + 3] = 0;
            }
        }
    }
}

/// 在 32bpp BGRA 位图四周无损添加 `pad` 像素的全透明隔离带（不重采样原图像素，并外扩边缘 RGB 以避免双线性采样灰边）
fn pad_bgra_transparent(buf: Vec<u8>, w: i32, h: i32, pad: i32) -> (Vec<u8>, i32, i32) {
    if w <= 0 || h <= 0 || pad <= 0 {
        return (buf, w, h);
    }
    let wu = w as usize;
    let hu = h as usize;
    let pu = pad as usize;
    let nw = wu + pu * 2;
    let nh = hu + pu * 2;
    let mut out = vec![0u8; nw * nh * 4];
    let src_stride = wu * 4;
    let dst_stride = nw * 4;
    for y in 0..hu {
        let s = y * src_stride;
        let d = (y + pu) * dst_stride + pu * 4;
        out[d..d + src_stride].copy_from_slice(&buf[s..s + src_stride]);
    }
    bleed_transparent_border_bgra(&mut out, nw, nh, pu, pu, wu, hu);
    (out, nw as i32, nh as i32)
}

/// 通过 IShellItemImageFactory 提取 top-down 32bpp BGRA 像素缓冲
unsafe fn fetch_bgra(factory: &IShellItemImageFactory, size: i32) -> Option<(Vec<u8>, i32, i32)> {
    unsafe {
        let hbmp = factory
            .GetImage(
                SIZE { cx: size, cy: size },
                SIIGBF_RESIZETOFIT | SIIGBF_ICONONLY,
            )
            .ok()?;
        if hbmp.0.is_null() {
            return None;
        }
        let res = hbitmap_to_bgra(hbmp);
        let _ = DeleteObject(hbmp.into());
        res
    }
}

/// 识别系统生成的“细边框 + 中央小图标”画布（移植自 C# IconLoader.IsSmallIconOnCanvas）
fn is_small_icon_on_canvas(buf: &[u8], w: i32, h: i32) -> bool {
    if w < 32 || w != h {
        return false;
    }
    let w = w as usize;
    let stride = w * 4;
    let ring = |d: usize| -> (u8, u8) {
        let mut min_a = 255u8;
        let mut max_a = 0u8;
        let mut check = |x: usize, y: usize| {
            let a = buf[y * stride + x * 4 + 3];
            if a < min_a {
                min_a = a;
            }
            if a > max_a {
                max_a = a;
            }
        };
        let e = w - 1 - d;
        for k in d..=e {
            check(k, d);
            check(k, e);
            check(d, k);
            check(e, k);
        }
        (min_a, max_a)
    };

    let mut frame = false;
    for d in 0..=(w / 32) {
        let (min_a, max_a) = ring(d);
        if min_a > 0 && max_a < 160 {
            frame = true;
            break;
        }
    }
    if !frame {
        return false;
    }
    for d in (w / 24)..=(w / 9) {
        if ring(d).1 > 8 {
            return false;
        }
    }
    true
}

/// 将 HBITMAP 转换为 top-down 32bpp BGRA 字节数组
pub unsafe fn hbitmap_to_bgra(hbmp: HBITMAP) -> Option<(Vec<u8>, i32, i32)> {
    unsafe {
        let mut ds = DIBSECTION::default();
        let ok = GetObjectW(
            hbmp.into(),
            std::mem::size_of::<DIBSECTION>() as i32,
            Some(&mut ds as *mut _ as *mut c_void),
        );
        if ok == 0 {
            return None;
        }
        let width = ds.dsBm.bmWidth;
        let height = ds.dsBm.bmHeight.abs();
        if width <= 0 || height <= 0 {
            return None;
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // 负值表示 top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
        let hdc = CreateCompatibleDC(None);
        let lines = GetDIBits(
            hdc,
            hbmp,
            0,
            height as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(hdc);
        if lines == 0 {
            return None;
        }

        // 若所有像素 alpha 都为 0（极少数老旧非透明图标），补齐 alpha=255
        if buf.chunks_exact(4).all(|px| px[3] == 0) {
            for px in buf.chunks_exact_mut(4) {
                px[3] = 255;
            }
        }

        Some((buf, width, height))
    }
}
