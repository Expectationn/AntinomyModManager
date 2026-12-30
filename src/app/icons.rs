//! Game icons, taken from the installed game's own program file.

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use windows::core::HSTRING;
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};

const SIZE: i32 = 64;

thread_local! {
    static KNOWN: RefCell<HashMap<String, Option<Image>>> = RefCell::default();
}

/// The icon inside a game's `.exe`, or `None` if it isn't installed or has none.
pub fn game_icon(exe: &str) -> Option<Image> {
    if exe.is_empty() {
        return None;
    }
    KNOWN.with_borrow_mut(|known| known.entry(exe.to_owned()).or_insert_with(|| extract(exe)).clone())
}

fn extract(exe: &str) -> Option<Image> {
    let mut path = [0u16; 260];
    let wide = HSTRING::from(exe);
    // Longer paths can't be read by this call; the last element stays 0 to end the text
    path[..259].get_mut(..wide.len())?.copy_from_slice(&wide);
    let mut icons = [HICON::default()];
    unsafe {
        PrivateExtractIconsW(&path, 0, SIZE, SIZE, Some(&mut icons), None, 0);
        if icons[0].is_invalid() {
            return None;
        }
        let image = pixels(icons[0]);
        let _ = DestroyIcon(icons[0]);
        image
    }
}

unsafe fn pixels(icon: HICON) -> Option<Image> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info).ok()?;
    let image = bitmap_pixels(info.hbmColor);
    let _ = DeleteObject(info.hbmColor.into());
    let _ = DeleteObject(info.hbmMask.into());
    image
}

unsafe fn bitmap_pixels(bitmap: HBITMAP) -> Option<Image> {
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // top row first
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(SIZE as u32, SIZE as u32);
    let screen = GetDC(None);
    let bytes = buffer.make_mut_bytes();
    let lines = GetDIBits(screen, bitmap, 0, SIZE as u32, Some(bytes.as_mut_ptr().cast()), &mut header, DIB_RGB_COLORS);
    ReleaseDC(None, screen);
    if lines != SIZE {
        return None;
    }
    // Windows stores blue first
    bytes.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    // Icons without transparency leave alpha at 0 everywhere
    if bytes.iter().skip(3).step_by(4).all(|a| *a == 0) {
        bytes.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }
    Some(Image::from_rgba8(buffer))
}
