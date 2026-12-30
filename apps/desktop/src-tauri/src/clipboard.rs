use std::borrow::Cow;
use std::path::Path;

use arboard::{Clipboard, ImageData};
use image::RgbaImage;

/// 将原始 RGBA 图像立即写入系统剪贴板（零 PNG 编解码主路径）
pub fn copy_rgba_to_clipboard(width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let mut clipboard = Clipboard::new().map_err(|e| format!("clipboard init error: {e}"))?;
    let img = ImageData {
        width: width as usize,
        height: height as usize,
        bytes: Cow::Borrowed(rgba),
    };
    clipboard
        .set_image(img)
        .map_err(|e| format!("clipboard write error: {e}"))
}

/// 从已落盘 PNG 文件读取并写入系统剪贴板
pub fn copy_png_file_to_clipboard(path: &Path) -> Result<(), String> {
    let decoded: RgbaImage = image::open(path)
        .map_err(|e| format!("failed to decode png {:?}: {e}", path))?
        .to_rgba8();
    copy_rgba_to_clipboard(decoded.width(), decoded.height(), decoded.as_raw())
}
