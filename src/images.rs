//! Pictures of the news: fetched once into a cache on the disk, unpacked
//! away from the interface, and gone with the window.

use crate::app::Shared;
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

const LARGEST: usize = 32 << 20;
/// The size a wallpaper is asked for at, by which it is known.
pub const WALLPAPER: u32 = 1920;
const RETRY: Duration = Duration::from_secs(30);

enum Slot {
    Loading,
    There(egui::TextureHandle),
    Failed(Instant),
}

pub struct Images {
    slots: HashMap<String, Slot>,
    tx: mpsc::Sender<(String, Option<egui::ColorImage>)>,
    rx: mpsc::Receiver<(String, Option<egui::ColorImage>)>,
}

impl Images {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { slots: HashMap::new(), tx, rx }
    }

    /// Take in what has been loaded since the last time.
    pub fn collect(&mut self, ctx: &egui::Context) {
        while let Ok((url, image)) = self.rx.try_recv() {
            let slot = match image {
                Some(image) => Slot::There(ctx.load_texture(&url, image, egui::TextureOptions::LINEAR)),
                None => Slot::Failed(Instant::now()),
            };
            self.slots.insert(url, slot);
        }
    }

    /// The picture at `url`, no larger than `most` pixels a side; none while
    /// it is on its way.
    pub fn get(&mut self, shared: &Arc<Shared>, url: &str, most: u32) -> Option<egui::TextureHandle> {
        match self.slots.get(url) {
            Some(Slot::There(texture)) => return Some(texture.clone()),
            Some(Slot::Loading) => return None,
            Some(Slot::Failed(at)) if at.elapsed() < RETRY => return None,
            _ => {}
        }
        if !url.starts_with("https://") {
            return None;
        }
        self.slots.insert(url.to_string(), Slot::Loading);
        let (tx, shared, url) = (self.tx.clone(), shared.clone(), url.to_string());
        shared.rt.clone().spawn(async move {
            let image = load(&shared.http, &url, most).await.map_err(|e| crate::note!("a picture could not be loaded: {:#}", e)).ok();
            let _ = tx.send((url, image));
            shared.repaint();
        });
        None
    }
}

fn cached(url: &str) -> PathBuf {
    use md5::Digest;
    crate::util::cache_dir().join("images").join(crate::util::hex(&md5::Md5::digest(url.as_bytes())))
}

async fn load(http: &reqwest::Client, url: &str, most: u32) -> Result<egui::ColorImage> {
    let path = cached(url);
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(_) => {
            let mut answer = http.get(url).send().await?.error_for_status()?;
            let mut bytes = Vec::new();
            while let Some(part) = answer.chunk().await? {
                bytes.extend_from_slice(&part);
                if bytes.len() > LARGEST {
                    bail!("larger than a picture should be");
                }
            }
            bytes
        }
    };
    // One at a time: a wallpaper takes tens of megabytes to unpack.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = TURN.lock().await;
    tokio::task::spawn_blocking(move || {
        let image = decode(&bytes, most, most == WALLPAPER);
        match &image {
            Ok(_) if !path.exists() => {
                let _ = std::fs::create_dir_all(path.parent().expect("inside the cache"));
                let _ = crate::util::write_atomic(&path, &bytes);
            }
            Ok(_) => {}
            Err(_) => drop(std::fs::remove_file(&path)),
        }
        image
    })
    .await?
}

fn decode(bytes: &[u8], most: u32, wallpaper: bool) -> Result<egui::ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(8192), Some(8192));
    reader.limits(limits);
    let mut picture = reader.decode()?;
    if picture.width() > most || picture.height() > most {
        picture = picture.resize(most, most, image::imageops::FilterType::Triangle);
    }
    let rgba = picture.into_rgba8();
    let rgba = if wallpaper { without_margin(rgba) } else { rgba };
    Ok(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba))
}

/// The wallpaper comes in the shape of the official launcher's window, with
/// a transparent margin around it that somebody's ear may reach into: the
/// sides are cut off for as far as they are mostly transparent.
fn without_margin(image: image::RgbaImage) -> image::RgbaImage {
    let (w, h) = image.dimensions();
    let clear_row = |y: u32| (0..w).filter(|x| image.get_pixel(*x, y)[3] < 250).count() * 2 > w as usize;
    let clear_column = |x: u32| (0..h).filter(|y| image.get_pixel(x, *y)[3] < 250).count() * 2 > h as usize;
    let (Some(top), Some(left)) = ((0..h).find(|y| !clear_row(*y)), (0..w).find(|x| !clear_column(*x))) else { return image };
    let bottom = (0..h).rev().find(|y| !clear_row(*y)).unwrap_or(h - 1);
    let right = (0..w).rev().find(|x| !clear_column(*x)).unwrap_or(w - 1);
    if (left, top, right, bottom) == (0, 0, w - 1, h - 1) {
        return image;
    }
    image::imageops::crop_imm(&image, left, top, right - left + 1, bottom - top + 1).to_image()
}

/// Pictures that have not been fetched anew for two months are of news long gone.
pub fn prune() {
    prune_in(&crate::util::cache_dir().join("images"), Duration::from_secs(60 * 86_400));
}

fn prune_in(dir: &Path, age: Duration) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let ours = file.file_name().to_str().is_some_and(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit()));
        let old = file.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > age));
        if ours && old {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_made_to_fit() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(400, 200, image::Rgb([10, 20, 30])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let small = decode(&png, 100, false).unwrap();
        assert_eq!((small.size, small.pixels[0]), ([100, 50], egui::Color32::from_rgb(10, 20, 30)));
        assert_eq!(decode(&png, 1000, false).unwrap().size, [400, 200]);
        assert!(decode(b"not a picture", 100, false).is_err());
    }

    #[test]
    fn a_transparent_margin_is_cut_off() {
        let mut image = image::RgbaImage::new(10, 8);
        for (x, y) in (2..9).flat_map(|x| (3..7).map(move |y| (x, y))) {
            image.put_pixel(x, y, image::Rgba([1, 2, 3, 255]));
        }
        image.put_pixel(4, 1, image::Rgba([1, 2, 3, 255])); // The ear.
        assert_eq!(without_margin(image).dimensions(), (7, 4));
        assert_eq!(without_margin(image::RgbaImage::new(5, 5)).dimensions(), (5, 5));
    }

    #[test]
    fn only_old_pictures_of_ours_are_pruned() {
        let dir = std::env::temp_dir().join(format!("promilia-images-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["0123456789abcdef0123456789abcdef", "keep.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        prune_in(&dir, Duration::from_secs(60));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::thread::sleep(Duration::from_millis(50));
        prune_in(&dir, Duration::ZERO);
        assert!(dir.join("keep.txt").exists() && std::fs::read_dir(&dir).unwrap().count() == 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
