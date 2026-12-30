//! Mod preview pictures, decoded in the background and kept for the session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use antinomy::scan::{Library, ModInfo};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::with;

/// Twice the 48 px shown, so previews stay sharp on high-DPI screens.
const SIZE_PX: u32 = 96;

#[derive(Default)]
pub struct Thumbs {
    /// `None` while loading, and for good if the file is not a usable picture.
    known: HashMap<PathBuf, Option<Image>>,
}

impl Thumbs {
    pub fn get(&self, info: Option<&ModInfo>) -> Option<Image> {
        self.known.get(info?.thumbnail_path.as_ref()?)?.clone()
    }

    /// Starts loading the pictures not asked for before.
    pub fn load(&mut self, library: &Library) {
        let mut wanted = Vec::new();
        for path in library.mods().iter().filter_map(|m| m.thumbnail_path.clone()) {
            if !self.known.contains_key(&path) {
                self.known.insert(path.clone(), None);
                wanted.push(path);
            }
        }
        let jobs = Arc::new(wanted);
        let next = Arc::new(AtomicUsize::new(0));
        for _ in 0..jobs.len().min(4) {
            let (jobs, next) = (jobs.clone(), next.clone());
            std::thread::spawn(move || {
                while let Some(path) = jobs.get(next.fetch_add(1, Ordering::Relaxed)).cloned() {
                    let Some(pixels) = decode(&path) else { continue };
                    let _ = slint::invoke_from_event_loop(move || {
                        with(|s, app| {
                            s.thumbs.known.insert(path.clone(), Some(Image::from_rgba8(pixels)));
                            s.thumb_ready(app, &path);
                        });
                    });
                }
            });
        }
    }
}

fn decode(path: &PathBuf) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    // Some mods ship a JPEG named thumbnail.png, so go by content rather than extension
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let small = img.thumbnail(SIZE_PX, SIZE_PX).into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(&small, small.width(), small.height()))
}
