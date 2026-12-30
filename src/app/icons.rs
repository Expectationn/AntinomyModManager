//! Game icons, taken from the installed game's executable on Windows or Steam's library cache on Linux.

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
#[cfg(windows)]
use windows::core::HSTRING;
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};

const SIZE: i32 = 64;

thread_local! {
    static KNOWN: RefCell<HashMap<String, Option<Image>>> = RefCell::default();
}

/// The icon for an installed game, or `None` if it isn't installed or has none.
pub fn game_icon(exe: &str) -> Option<Image> {
    if exe.is_empty() {
        return None;
    }
    KNOWN.with_borrow_mut(|known| known.entry(exe.to_owned()).or_insert_with(|| extract(exe)).clone())
}

#[cfg(windows)]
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

#[cfg(windows)]
unsafe fn pixels(icon: HICON) -> Option<Image> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info).ok()?;
    let image = bitmap_pixels(info.hbmColor);
    let _ = DeleteObject(info.hbmColor.into());
    let _ = DeleteObject(info.hbmMask.into());
    image
}

#[cfg(windows)]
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

#[cfg(not(windows))]
fn extract(exe: &str) -> Option<Image> {
    let path = std::path::Path::new(exe);
    let app_id = app_id_for_exe(path)?;
    for root in steam_roots(path) {
        let cache = root.join("appcache").join("librarycache");
        for candidate in [
            cache.join(format!("{app_id}_icon.jpg")),
            cache.join(format!("{app_id}_icon.png")),
            cache.join(app_id).join("icon.jpg"),
        ] {
            if let Some(image) = load_icon(&candidate) {
                return Some(image);
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn app_id_for_exe(exe: &std::path::Path) -> Option<&'static str> {
    let parts: Vec<String> = exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    for g in antinomy::games::GAMES.iter() {
        if g.steam_folders.iter().any(|f| {
            let lower = f.to_lowercase();
            parts.iter().any(|p| p == &lower)
        }) {
            return Some(g.steam_app_id);
        }
    }
    let file_name = exe.file_name()?.to_string_lossy().to_lowercase();
    let stem = file_name.strip_suffix(".exe").unwrap_or(&file_name);
    for g in antinomy::games::GAMES.iter() {
        if g.exe_subpaths.iter().any(|sub| {
            let name = sub.rsplit(['/', '\\']).next().unwrap_or(sub).to_lowercase();
            let sub_stem = name.strip_suffix(".exe").unwrap_or(&name);
            sub_stem == stem
        }) {
            return Some(g.steam_app_id);
        }
    }
    None
}

#[cfg(not(windows))]
fn steam_roots(exe: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        if !roots.contains(&p) && p.is_dir() {
            roots.push(p);
        }
    };
    for ancestor in exe.ancestors() {
        if ancestor.join("appcache").is_dir() {
            push(ancestor.to_path_buf());
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        push(home.join(".local/share/Steam"));
        push(home.join(".steam/steam"));
        push(home.join(".steam/root"));
        push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }
    roots
}

#[cfg(not(windows))]
fn load_icon(path: &std::path::Path) -> Option<Image> {
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let small = img.thumbnail(SIZE as u32, SIZE as u32).into_rgba8();
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&small, small.width(), small.height());
    Some(Image::from_rgba8(buffer))
}
