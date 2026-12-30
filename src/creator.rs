//! Starting a new mod: its folders, descriptor, localization file and preview picture.

use std::fs;
use std::path::{Path, PathBuf};

use image::{Rgb, RgbImage};
use serde_json::{json, Map};
#[cfg(windows)]
use windows::core::w;
#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush, SelectObject, SetBkMode,
    SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DT_NOPREFIX, DT_WORDBREAK, OUT_DEFAULT_PRECIS, TRANSPARENT,
};

use crate::loc;
use crate::pyjson::{dumps, Layout};
use crate::signature;
use crate::textfiles::{join_rel, with_bom};

/// How a game lays out its mods.
pub struct GameLayout {
    pub localization: &'static str,
    /// Whether each language has a folder of its own.
    pub language_folders: bool,
    /// The game's name in `.metadata/metadata.json`, which newer games read instead of `descriptor.mod`.
    pub metadata: Option<&'static str>,
    pub folders: &'static [&'static str],
}

pub fn layout(game: &str) -> &'static GameLayout {
    match game {
        "vic3" => &GameLayout {
            localization: "localization",
            language_folders: true,
            metadata: Some("victoria3"),
            folders: &["common/", "events/", "gfx/interface/", "gui/"],
        },
        "eu5" => &GameLayout {
            localization: "main_menu/localization",
            language_folders: true,
            metadata: Some("eu5"),
            folders: &["in_game/common/", "in_game/events/", "in_game/gui/", "main_menu/common/", "main_menu/gfx/"],
        },
        "hoi4" => &GameLayout {
            localization: "localisation",
            language_folders: true,
            metadata: None,
            folders: &["common/", "events/", "history/", "interface/", "gfx/"],
        },
        "eu4" => &GameLayout {
            localization: "localisation",
            language_folders: false,
            metadata: None,
            folders: &["common/", "decisions/", "events/", "history/", "interface/", "gfx/"],
        },
        _ => &GameLayout {
            localization: "localization",
            language_folders: true,
            metadata: None,
            folders: &[
                "common/", "common/decisions/", "common/on_action/", "events/", "gfx/interface/", "gui/", "history/",
            ],
        },
    }
}

pub const TAGS: [&str; 8] = [
    "Gameplay", "Events", "Total Conversion", "Decisions", "Character Interactions", "Graphics", "Fixes", "Utilities",
];

/// A name as a folder name: lower case, with `_` for everything but letters and digits.
pub fn slugify(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() { "custom_mod".to_owned() } else { words.join("_") }
}

/// What the form asks for.
#[derive(Clone, Default)]
pub struct Plan {
    pub name: String,
    pub folder: String,
    pub version: String,
    pub supported_version: String,
    pub tags: Vec<String>,
    pub folders: Vec<String>,
    pub starter: bool,
}

#[derive(Debug)]
pub struct Created {
    pub name: String,
    pub mod_file: String,
    pub folder: PathBuf,
    pub localization: PathBuf,
}

/// Why this mod can't be created, or `None` if it can.
pub fn problem(name: &str, folder: &str, mod_dir: Option<&Path>) -> Option<String> {
    let folder = folder.trim();
    if name.trim().is_empty() {
        return Some("Enter a mod name.".to_owned());
    }
    if folder.is_empty() || !folder.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Some("The folder name may only use letters, digits, '_' and '-'.".to_owned());
    }
    let Some(mod_dir) = mod_dir else {
        return Some("The game data folder is not set. Choose it in Settings.".to_owned());
    };
    // The folder is named after the cleaned-up name
    let slug = slugify(folder);
    let taken = mod_dir.join(&slug).exists() || mod_dir.join(format!("{slug}.mod")).exists();
    taken.then(|| format!("mod/{slug} already exists. Choose another folder name."))
}

/// Creates the mod. Never touches one that exists.
pub fn create(plan: &Plan, mod_dir: &Path, game: &str) -> Result<Created, String> {
    if let Some(problem) = problem(&plan.name, &plan.folder, Some(mod_dir)) {
        return Err(problem);
    }
    let layout = layout(game);
    let text = |value: &str, default: &str| {
        let value = value.trim().replace('"', "");
        if value.is_empty() { default.to_owned() } else { value }
    };
    let name = plan.name.trim().replace('"', "'");
    let slug = slugify(&plan.folder);
    let (version, supported) = (text(&plan.version, "0.1.0"), text(&plan.supported_version, "1.*.*"));
    let tags = if plan.tags.is_empty() { vec!["Gameplay".to_owned()] } else { plan.tags.clone() };
    let folder = mod_dir.join(&slug);
    let localization = loc::file_for(&folder, game, &slug, "english");
    let mod_file = format!("{slug}.mod");

    let write = |file: &Path, text: &str| {
        fs::create_dir_all(file.parent().unwrap_or(file))?;
        fs::write(file, text)
    };
    let save = || -> std::io::Result<()> {
        fs::create_dir_all(&folder)?;
        for f in &plan.folders {
            fs::create_dir_all(join_rel(&folder, f.trim_matches(['/', '\\'])))?;
        }
        let starter = plan.starter.then(|| starter(game, &slug, &name)).flatten();
        let mut texts = format!(
            "l_english:\n # Localization for {name}\n {slug}_title:0 \"{name}\"\n {slug}_desc:0 \"Created with Antinomy Mod Manager\"\n"
        );
        if let Some(s) = &starter {
            texts.extend(s.texts.lines().map(|l| format!(" {l}\n")));
            write(&join_rel(&folder, &s.file), &with_bom(&s.script))?;
        }
        write(&localization, &with_bom(&texts))?;

        let quoted = tags.iter().map(|t| format!("\t\"{t}\"")).collect::<Vec<_>>().join("\n");
        let inner = format!(
            "version=\"{version}\"\ntags={{\n{quoted}\n}}\nname=\"{name}\"\npicture=\"thumbnail.png\"\nsupported_version=\"{supported}\"\n"
        );
        match layout.metadata {
            Some(game_id) => {
                let about = json!({
                    "name": name,
                    "id": format!("antinomy.{slug}"),
                    "version": version,
                    "supported_game_version": supported,
                    "short_description": "",
                    "tags": tags,
                    "relationships": [],
                    "game_custom_data": {"multiplayer_synchronized": true},
                    "game_id": game_id,
                    "picture": "thumbnail.png",
                });
                write(&folder.join(".metadata").join("metadata.json"), &dumps(&about, Layout::Indent(2), true))?;
            }
            None => write(&folder.join("descriptor.mod"), &inner)?,
        }
        write(&mod_dir.join(&mod_file), &format!("{inner}path=\"mod/{slug}\"\n"))
    };
    save().map_err(|e| format!("The mod could not be created: {e}"))?;
    thumbnail(&folder.join("thumbnail.png"), &name, &format!("{} Mod", game.to_uppercase()));
    signature::write(
        &folder,
        Map::from_iter([
            ("source".into(), json!("scaffolded")),
            ("game".into(), json!(game)),
            ("title".into(), json!(name)),
            ("version".into(), json!(version)),
        ]),
    );
    Ok(Created { name, mod_file, folder, localization })
}

// ---------------------------------------------------------------- an example event

pub struct Starter {
    file: String,
    script: String,
    /// Localization lines
    texts: String,
}

/// A small event that works, to start from.
fn starter(game: &str, slug: &str, title: &str) -> Option<Starter> {
    let ns: String = slug.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let file = format!("{}events/{ns}_events.txt", if game == "eu5" { "in_game/" } else { "" });
    let (script, texts) = match game {
        "ck3" => (
            format!(
                "namespace = {ns}\n\n{ns}.0001 = {{\n\ttype = character_event\n\ttitle = {ns}.0001.t\n\tdesc = {ns}.0001.desc\n\
                 \ttheme = default\n\tleft_portrait = root\n\n\toption = {{\n\t\tname = {ns}.0001.a\n\t}}\n}}\n"
            ),
            format!("{ns}.0001.t:0 \"{title}\"\n{ns}.0001.desc:0 \"Your first event.\"\n{ns}.0001.a:0 \"Excellent.\""),
        ),
        "vic3" => (
            format!(
                "namespace = {ns}\n\n{ns}.1 = {{\n\ttype = country_event\n\ttitle = {ns}.1.t\n\tdesc = {ns}.1.d\n\tflavor = {ns}.1.f\n\
                 \tevent_image = {{\n\t\tvideo = \"unspecified_video\"\n\t}}\n\
                 \ticon = \"gfx/interface/icons/event_icons/event_default.dds\"\n\tduration = 3\n\n\
                 \toption = {{\n\t\tname = {ns}.1.a\n\t\tdefault_option = yes\n\t}}\n}}\n"
            ),
            format!("{ns}.1.t:0 \"{title}\"\n{ns}.1.d:0 \"Your first event.\"\n{ns}.1.f:0 \"\"\n{ns}.1.a:0 \"Excellent.\""),
        ),
        "hoi4" | "eu4" => {
            let (first, picture) = match game {
                "hoi4" => ("add_namespace", "GFX_report_event_generic_read_write"),
                _ => ("namespace", "DIPLOMACY_eventPicture"),
            };
            (
                format!(
                    "{first} = {ns}\n\ncountry_event = {{\n\tid = {ns}.1\n\ttitle = {ns}.1.t\n\tdesc = {ns}.1.d\n\
                     \tpicture = {picture}\n\tis_triggered_only = yes\n\n\toption = {{\n\t\tname = {ns}.1.a\n\t}}\n}}\n"
                ),
                format!("{ns}.1.t:0 \"{title}\"\n{ns}.1.d:0 \"Your first event.\"\n{ns}.1.a:0 \"Excellent.\""),
            )
        }
        "eu5" => (
            format!(
                "namespace = {ns}\n\n{ns}.1 = {{\n\ttype = country_event\n\ttitle = {ns}.1.title\n\tdesc = {ns}.1.desc\n\n\
                 \toption = {{\n\t\tname = {ns}.1.a\n\t}}\n}}\n"
            ),
            format!("{ns}.1.title:0 \"{title}\"\n{ns}.1.desc:0 \"Your first event.\"\n{ns}.1.a:0 \"Excellent.\""),
        ),
        _ => return None,
    };
    Some(Starter { file, script, texts })
}

// ---------------------------------------------------------------- preview picture

const SIDE: u32 = 600;

/// A plain 600 by 600 preview with the mod's name. A mod works without one, so failing is fine.
pub fn thumbnail(file: &Path, title: &str, heading: &str) {
    let mut img = RgbImage::from_pixel(SIDE, SIDE, Rgb([56, 139, 253]));
    fill(&mut img, [6, 6, 594, 594], [20, 24, 33]);
    fill(&mut img, [24, 24, 577, 111], [31, 111, 235]);
    write_text(&mut img, &heading.to_uppercase(), [44, 48, 560, 104], 30, [255, 255, 255]);
    fill(&mut img, [44, 180, 281, 187], [46, 160, 67]);
    write_text(&mut img, title, [44, 214, 560, 560], 54, [240, 246, 252]);
    let _ = img.save(file);
}

/// Fills a box given as left, top, right, bottom.
fn fill(img: &mut RgbImage, [x0, y0, x1, y1]: [u32; 4], color: [u8; 3]) {
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x, y, Rgb(color));
        }
    }
}

/// Draws text wrapped to a box, `size` pixels high.
#[cfg(windows)]
fn write_text(img: &mut RgbImage, text: &str, [x0, y0, x1, y1]: [u32; 4], size: i32, color: [u8; 3]) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let (width, height) = ((x1 - x0) as i32, (y1 - y0) as i32);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top row first
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    // Windows draws white on black, which says how much of each pixel the letters cover
    unsafe {
        let dc = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        if let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let font = CreateFontW(
                -size, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY,
                0, w!("Segoe UI"),
            );
            let (old_bitmap, old_font) = (SelectObject(dc, bitmap.into()), SelectObject(dc, font.into()));
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0xff_ffff));
            let mut area = RECT { left: 0, top: 0, right: width, bottom: height };
            DrawTextW(dc, &mut wide, &mut area, DT_WORDBREAK | DT_NOPREFIX);
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (width * height) as usize);
            for (i, [_, green, ..]) in pixels.iter().enumerate() {
                let (x, y) = (x0 + i as u32 % width as u32, y0 + i as u32 / width as u32);
                let under = img.get_pixel(x, y).0;
                let mix = |k: usize| ((color[k] as u32 * *green as u32 + under[k] as u32 * (255 - *green as u32)) / 255) as u8;
                img.put_pixel(x, y, Rgb([mix(0), mix(1), mix(2)]));
            }
            SelectObject(dc, old_font);
            SelectObject(dc, old_bitmap);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(dc);
    }
}

/// Non-Windows builds render the clean badge/background thumbnail without GDI text rasterization.
#[cfg(not(windows))]
fn write_text(_img: &mut RgbImage, _text: &str, _rect: [u32; 4], _size: i32, _color: [u8; 3]) {}
