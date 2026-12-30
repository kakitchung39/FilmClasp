use std::io::Cursor;
use std::time::Instant;

use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{imageops::FilterType, ImageBuffer, ImageEncoder, ImageFormat, Rgba};
use serde::{Deserialize, Serialize};
use snapshelf_protocol::THUMB_MAX_WIDTH;
use xcap::{Monitor, Window};

const MAX_SNAPPABLE_WINDOWS: usize = 24;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowRectDto {
    pub id: u32,
    pub title: String,
    pub app_name: String,
    /// 相对于目标显示器左上角的物理像素坐标
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureSessionMeta {
    pub session_id: String,
    pub monitor_id: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub scale_factor: f32,
    pub windows: Vec<WindowRectDto>,
    pub capture_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorInfoDto {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
}

pub struct PendingCapture {
    pub meta: CaptureSessionMeta,
    /// 目标显示器坐标与尺寸（macOS 为逻辑点 pt，Windows 为物理像素 px）
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub monitor_width: u32,
    pub monitor_height: u32,
    /// 未经 PNG 编码的原始 RGBA 像素缓冲（使用 Option 以便前端拉取时零拷贝 take 移交所有权）
    pub rgba_pixels: Option<Vec<u8>>,
}

pub fn list_monitors_dto() -> Result<Vec<MonitorInfoDto>, String> {
    let monitors = Monitor::all().map_err(|e| format!("monitor enumeration failed: {e}"))?;
    let mut out = Vec::with_capacity(monitors.len());
    for m in monitors {
        out.push(MonitorInfoDto {
            id: m.id().unwrap_or(0),
            name: m
                .friendly_name()
                .ok()
                .filter(|s| !s.is_empty())
                .or_else(|| m.name().ok())
                .unwrap_or_else(|| "Display".into()),
            width: m.width().unwrap_or(0),
            height: m.height().unwrap_or(0),
            scale_factor: m.scale_factor().unwrap_or(1.0),
            is_primary: m.is_primary().unwrap_or(false),
        });
    }
    Ok(out)
}

/// 按键瞬间并行执行：单屏聚焦抓屏 + Z-Order 可见顶级窗口快照
pub fn capture_focused_monitor(cursor_x: i32, cursor_y: i32) -> Result<PendingCapture, String> {
    let started = Instant::now();

    let monitor = Monitor::from_point(cursor_x, cursor_y)
        .or_else(|_| {
            Monitor::all()?
                .into_iter()
                .find(|m| m.is_primary().unwrap_or(false))
                .ok_or_else(|| xcap::XCapError::Error("no monitor available".into()))
        })
        .map_err(|e| format!("failed to locate target monitor: {e}"))?;

    let monitor_id = monitor.id().unwrap_or(0);
    let monitor_x = monitor.x().unwrap_or(0);
    let monitor_y = monitor.y().unwrap_or(0);
    let monitor_width = monitor.width().unwrap_or(0);
    let monitor_height = monitor.height().unwrap_or(0);
    let scale_factor = monitor.scale_factor().unwrap_or(1.0).max(1.0);

    let (img_res, raw_windows) = std::thread::scope(|s| {
        let win_handle = s.spawn(|| Window::all().unwrap_or_default());
        let cap_res = monitor.capture_image();
        let wins = win_handle.join().unwrap_or_default();
        (cap_res, wins)
    });

    let image = img_res.map_err(|e| format!("screen capture failed: {e}"))?;
    let pixel_width = image.width();
    let pixel_height = image.height();

    let windows = filter_and_project_windows(
        raw_windows,
        monitor_x,
        monitor_y,
        monitor_width,
        monitor_height,
        pixel_width,
        pixel_height,
        scale_factor,
    );

    let capture_ms = started.elapsed().as_millis() as u64;
    let session_id = snapshelf_protocol::new_item_id();

    Ok(PendingCapture {
        meta: CaptureSessionMeta {
            session_id,
            monitor_id,
            pixel_width,
            pixel_height,
            scale_factor,
            windows,
            capture_ms,
        },
        monitor_x,
        monitor_y,
        monitor_width,
        monitor_height,
        rgba_pixels: Some(image.into_raw()),
    })
}

#[allow(clippy::too_many_arguments)]
fn filter_and_project_windows(
    all_windows: Vec<Window>,
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    pixel_w: u32,
    pixel_h: u32,
    scale_factor: f32,
) -> Vec<WindowRectDto> {
    let self_pid = std::process::id();

    let coord_scale_x = if mon_w > 0 {
        pixel_w as f32 / mon_w as f32
    } else {
        scale_factor
    };
    let coord_scale_y = if mon_h > 0 {
        pixel_h as f32 / mon_h as f32
    } else {
        scale_factor
    };

    let mut result = Vec::with_capacity(MAX_SNAPPABLE_WINDOWS.min(all_windows.len()));
    for win in all_windows {
        if result.len() >= MAX_SNAPPABLE_WINDOWS {
            break;
        }
        if win.pid().unwrap_or(0) == self_pid {
            continue;
        }
        if win.is_minimized().unwrap_or(false) {
            continue;
        }
        let Ok(wx) = win.x() else { continue };
        let Ok(wy) = win.y() else { continue };
        let Ok(ww) = win.width() else { continue };
        let Ok(wh) = win.height() else { continue };
        if ww < 24 || wh < 24 {
            continue;
        }

        let rel_x = ((wx - mon_x) as f32 * coord_scale_x).round() as i32;
        let rel_y = ((wy - mon_y) as f32 * coord_scale_y).round() as i32;
        let phys_w = (ww as f32 * coord_scale_x).round() as u32;
        let phys_h = (wh as f32 * coord_scale_y).round() as u32;

        if rel_x + (phys_w as i32) <= 0
            || rel_y + (phys_h as i32) <= 0
            || rel_x >= pixel_w as i32
            || rel_y >= pixel_h as i32
        {
            continue;
        }

        result.push(WindowRectDto {
            id: win.id().unwrap_or(0),
            title: win.title().unwrap_or_default(),
            app_name: win.app_name().unwrap_or_default(),
            x: rel_x,
            y: rel_y,
            width: phys_w,
            height: phys_h,
        });
    }
    result
}

/// 零拷贝借用 RGBA 切片生成最大宽 640px 的 WebP 缩略图（避免 4K 整帧 to_vec() 拷贝）
pub fn encode_webp_thumbnail(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let view = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(width, height, rgba)
        .ok_or_else(|| "invalid RGBA buffer size for thumbnail".to_string())?;

    let mut out = Cursor::new(Vec::new());
    if width > THUMB_MAX_WIDTH {
        let new_h = ((height as f64) * (THUMB_MAX_WIDTH as f64) / (width as f64))
            .round()
            .max(1.0) as u32;
        let resized = image::imageops::resize(&view, THUMB_MAX_WIDTH, new_h, FilterType::Triangle);
        resized
            .write_to(&mut out, ImageFormat::WebP)
            .map_err(|e| format!("webp encode failed: {e}"))?;
    } else {
        view.write_to(&mut out, ImageFormat::WebP)
            .map_err(|e| format!("webp encode failed: {e}"))?;
    }
    Ok(out.into_inner())
}

/// 零拷贝借用 RGBA 切片 + Fast/Sub 策略快速编码无损 PNG（编码速度提升 3–5 倍）
pub fn encode_lossless_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if rgba.len() != expected || width == 0 || height == 0 {
        return Err("invalid RGBA buffer size for png".into());
    }

    let mut out = Vec::with_capacity(expected / 4);
    let encoder = PngEncoder::new_with_quality(
        &mut out,
        CompressionType::Fast,
        PngFilterType::Sub,
    );
    encoder
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("png encode failed: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zero_copy_webp_and_fast_png_encode() {
        let w = 800u32;
        let h = 400u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for (idx, chunk) in rgba.chunks_exact_mut(4).enumerate() {
            chunk[0] = (idx % 256) as u8;
            chunk[1] = 120;
            chunk[2] = 200;
            chunk[3] = 255;
        }

        let thumb = encode_webp_thumbnail(w, h, &rgba).unwrap();
        let decoded_thumb = image::load_from_memory(&thumb).unwrap();
        assert_eq!(decoded_thumb.width(), THUMB_MAX_WIDTH);
        assert_eq!(decoded_thumb.height(), 320);

        let png = encode_lossless_png(w, h, &rgba).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let decoded_png = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded_png.width(), w);
        assert_eq!(decoded_png.height(), h);
    }
}
