//! A square icon out of the pictures that Ferestre has of a game.
//!
//! Plasma draws a picture that has another shape distorted or small, and a large one in an SVG
//! file with every tenth pixel only. So it is cut and made smaller here.

use super::files::open;
use crate::paths::Paths;
use crate::{catalog, local};
use anyhow::{bail, ensure, Context, Result};
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// How wide an icon is at most: what a taskbar on a very dense screen shows.
const WIDTH: usize = 256;
/// One that is smaller is only taken if there is nothing better.
const SHARP: usize = 64;
/// More pixels, or bytes in the file, than any picture of a game has. A larger one is not decoded.
const PIXELS: usize = 8 << 20;
const BYTES: u64 = 32 << 20;

/// The icon of a game as a PNG file. `None` if there is no picture of it. May ask the
/// Store's catalogue for one.
pub(super) fn icon(paths: &Paths, product_id: &str) -> Option<Vec<u8>> {
    let picture = best(&pictures(paths, product_id))?.square();
    picture
        .png()
        .map_err(|error| eprintln!("-- no icon could be made for the taskbar: {error:#}"))
        .ok()
}

/// The pictures of a game that may do, the best kind first.
fn pictures(paths: &Paths, product_id: &str) -> Vec<PathBuf> {
    if local::is_local_id(product_id) {
        let files = local::artwork(paths, product_id);
        return files.icon.into_iter().chain(files.portrait).collect();
    }
    let cache = paths.catalog_cache();
    let icon = |px| cache.image_path(product_id, px);
    let is_there = |file: &PathBuf| file.is_file();
    let large = [WIDTH as u32, 320].into_iter().filter_map(icon);
    let large = large.into_iter().find(is_there).or_else(|| {
        let product = cache.get(product_id)?;
        catalog::icon(&cache, &product, WIDTH as u32).ok()
    });
    let others = [cache.cover_path(product_id), icon(64)];
    large
        .into_iter()
        .chain(others.into_iter().flatten().filter(is_there))
        .collect()
}

/// The first that is square and sharp, or else the largest.
fn best(files: &[PathBuf]) -> Option<Picture> {
    let mut best: Option<Picture> = None;
    for picture in files.iter().filter_map(|file| Picture::read(file).ok()) {
        if picture.is_square() && picture.side() >= SHARP {
            return Some(picture);
        }
        if best.as_ref().is_none_or(|it| it.side() < picture.side()) {
            best = Some(picture);
        }
    }
    best
}

struct Picture {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl Picture {
    fn read(file: &Path) -> Result<Picture> {
        let open = || Ok::<_, anyhow::Error>(BufReader::new(open(file, true, BYTES)?));
        // A file's name does not always say what it is.
        let picture = Picture::of_png(open()?).or_else(|_| Picture::of_jpeg(open()?))?;
        let Picture { width, height, .. } = picture;
        ensure!(width > 0 && height > 0, "an empty picture");
        ensure!(picture.rgba.len() == width * height * 4, "a cut picture");
        Ok(picture)
    }

    fn of_png(file: BufReader<std::fs::File>) -> Result<Picture> {
        let mut decoder = png::Decoder::new(file);
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info()?;
        let info = reader.info();
        let (width, height) = (info.width as usize, info.height as usize);
        ensure!(width.saturating_mul(height) <= PIXELS, "a huge picture");
        let mut pixels = vec![0; reader.output_buffer_size().context("a huge picture")?];
        let frame = reader.next_frame(&mut pixels)?;
        pixels.truncate(frame.buffer_size());
        let rgba = match frame.color_type {
            png::ColorType::Rgba => pixels,
            png::ColorType::GrayscaleAlpha => pixels
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|it| [it[0], it[0], it[0], it[1]])
                .collect(),
            other => bail!("a picture of {other:?}"),
        };
        Ok(Picture {
            width,
            height,
            rgba,
        })
    }

    fn of_jpeg(file: BufReader<std::fs::File>) -> Result<Picture> {
        let mut decoder = jpeg_decoder::Decoder::new(file);
        decoder.read_info()?;
        let info = decoder.info().context("a picture without a size")?;
        let pixels = usize::from(info.width) * usize::from(info.height);
        ensure!(pixels <= PIXELS, "a huge picture");
        // No larger than it is needed.
        decoder.scale(WIDTH as u16, WIDTH as u16)?;
        let pixels = decoder.decode()?;
        let info = decoder.info().context("a picture without a size")?;
        let rgba = match info.pixel_format {
            jpeg_decoder::PixelFormat::RGB24 => pixels
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|it| [it[0], it[1], it[2], 255])
                .collect(),
            jpeg_decoder::PixelFormat::L8 => pixels
                .into_iter()
                .flat_map(|it| [it, it, it, 255])
                .collect(),
            other => bail!("a picture of {other:?}"),
        };
        Ok(Picture {
            width: info.width.into(),
            height: info.height.into(),
            rgba,
        })
    }

    fn side(&self) -> usize {
        self.width.min(self.height)
    }

    fn is_square(&self) -> bool {
        self.width.max(self.height) * 10 <= self.side() * 11
    }

    /// The middle of it, as wide as an icon. Every pixel is the mean of those it stands for.
    fn square(&self) -> Picture {
        let side = self.side();
        let (left, top) = ((self.width - side) / 2, (self.height - side) / 2);
        let to = side.min(WIDTH);
        // The part of the picture that belongs to a pixel, with how much of each of its own.
        let parts = |at: usize| {
            let (from, until) = (at * side, (at + 1) * side);
            (from / to..until.div_ceil(to))
                .map(move |it| (it, until.min((it + 1) * to) - from.max(it * to)))
        };
        let mut rgba = Vec::with_capacity(to * to * 4);
        for y in 0..to {
            for x in 0..to {
                let (mut sums, mut all) = ([0u64; 4], 0u64);
                for (row, high) in parts(y) {
                    for (column, wide) in parts(x) {
                        let at = ((top + row) * self.width + left + column) * 4;
                        let weight = (high * wide) as u64;
                        let alpha = u64::from(self.rgba[at + 3]) * weight;
                        all += weight;
                        sums[3] += alpha;
                        for (sum, value) in sums.iter_mut().zip(&self.rgba[at..at + 3]) {
                            *sum += u64::from(*value) * alpha;
                        }
                    }
                }
                let opaque = sums[3].max(1);
                rgba.extend(
                    sums[..3]
                        .iter()
                        .map(|sum| ((sum + opaque / 2) / opaque) as u8),
                );
                rgba.push(((sums[3] + all / 2) / all) as u8);
            }
        }
        Picture {
            width: to,
            height: to,
            rgba,
        }
    }

    fn png(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.rgba)?;
        writer.finish()?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Red above, blue in the middle square, red below.
    fn poster(width: usize, height: usize) -> Picture {
        let band = (height - width.min(height)) / 2;
        let rgba = (0..width * height).flat_map(|at| {
            let row = at / width;
            match (band..height - band).contains(&row) {
                true => [0, 0, 255, 255],
                false => [255, 0, 0, 255],
            }
        });
        Picture {
            width,
            height,
            rgba: rgba.collect(),
        }
    }

    fn save(dir: &Path, name: &str, picture: &Picture) -> PathBuf {
        let file = dir.join(name);
        std::fs::write(&file, picture.png().unwrap()).unwrap();
        file
    }

    #[test]
    fn a_poster_becomes_a_square_of_its_middle() {
        for (width, height, side) in [(600, 900, 256), (100, 150, 100), (300, 300, 256)] {
            let icon = poster(width, height).square();
            assert_eq!((icon.width, icon.height), (side, side));
            assert_eq!(icon.rgba, [0, 0, 255, 255].repeat(side * side));
        }
    }

    #[test]
    fn a_pixel_is_the_mean_of_what_it_stands_for() {
        // Lines of black and white, and what cannot be seen has no colour.
        let lines = |hidden: [u8; 4]| Picture {
            width: 512,
            height: 512,
            rgba: [[255, 255, 255, 255], hidden].concat().repeat(512 * 256),
        };
        let mean = |hidden| lines(hidden).square().rgba[..4].to_vec();
        assert_eq!(mean([0, 0, 0, 255]), [128, 128, 128, 255]);
        assert_eq!(mean([0, 0, 0, 0]), [255, 255, 255, 128]);
    }

    #[test]
    fn a_sharp_icon_is_taken_and_else_the_larger_picture() {
        let dir = tempfile::tempdir().unwrap();
        let icon = save(dir.path(), "icon.png", &poster(128, 128));
        // What Steam has as an icon.
        let small = save(dir.path(), "small.png", &poster(32, 32));
        // The name says JPEG.
        let tall = save(dir.path(), "tall.jpg", &poster(200, 300));
        let side = |files: &[&PathBuf]| {
            let files: Vec<PathBuf> = files.iter().map(|file| file.to_path_buf()).collect();
            best(&files).map(|picture| picture.side())
        };
        assert_eq!(side(&[&icon, &tall]), Some(128));
        assert_eq!(side(&[&small, &tall]), Some(200));
        assert_eq!(side(&[&small]), Some(32));
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, b"\x89PNG\r\n\x1a\n and no more").unwrap();
        assert_eq!(side(&[&broken, &dir.path().join("none.png")]), None);
    }

    /// The start of a JPEG file of this size.
    fn jpeg_of(width: u16, height: u16) -> Vec<u8> {
        let mut file = vec![0xff, 0xd8, 0xff, 0xc2, 0, 17, 8];
        file.extend([height.to_be_bytes(), width.to_be_bytes()].concat());
        file.extend([3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
        // A scan begins, without which its size is not looked at.
        file.extend([0xff, 0xda, 0, 12, 3, 1, 0, 2, 0, 3, 0, 0, 63, 0]);
        file
    }

    #[test]
    fn a_huge_picture_is_not_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("it");
        std::fs::write(&file, jpeg_of(16384, 16384)).unwrap();
        let error = Picture::read(&file).err().unwrap();
        assert_eq!(error.to_string(), "a huge picture");
        std::fs::write(&file, jpeg_of(600, 900)).unwrap();
        let error = Picture::read(&file).err().unwrap();
        assert_ne!(error.to_string(), "a huge picture");
        let mut wide = Vec::new();
        let mut encoder = png::Encoder::new(&mut wide, 9000, 1000);
        encoder.set_color(png::ColorType::Grayscale);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![0; 9_000_000]).unwrap();
        writer.finish().unwrap();
        std::fs::write(&file, wide).unwrap();
        assert!(Picture::read(&file).is_err());
    }

    #[test]
    fn a_store_game_has_what_the_catalogue_gave() {
        let home = tempfile::tempdir().unwrap();
        let home_text = home.path().to_str().unwrap();
        let env = crate::paths::Env::from_map([("HOME", home_text)]);
        let paths = Paths::resolve(&env).unwrap();
        let id = "9ZZTESTGAME1";
        assert_eq!(icon(&paths, id), None);
        let cover = paths.catalog_cache().cover_path(id).unwrap();
        std::fs::create_dir_all(cover.parent().unwrap()).unwrap();
        save(
            cover.parent().unwrap(),
            cover.file_name().unwrap().to_str().unwrap(),
            &poster(600, 900),
        );
        assert!(icon(&paths, id).unwrap().starts_with(b"\x89PNG"));
        let large = paths.catalog_cache().image_path(id, 320).unwrap();
        std::fs::write(&large, poster(320, 320).png().unwrap()).unwrap();
        assert_eq!(pictures(&paths, id), [large, cover]);
    }
}
