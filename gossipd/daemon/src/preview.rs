//! Small pictures of files, for the screens. The files come from others and
//! may be made to do harm: how big they may be is decided before anything is
//! read, one at a time is, and a decoder that gives up takes nobody with it.

use std::path::{Path, PathBuf};

use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use serde_json::{json, Value};

const MOST_BYTES: u64 = 20 << 20;
const LONGEST_SIDE: u32 = 10_000;
const MOST_MEMORY: u64 = 200 << 20;

/// The picture at `path`, no larger than `size` and in proportion: a PNG, or
/// its pixels on the colour `on`.
pub async fn small(path: PathBuf, size: (u32, u32), on: Option<[u8; 3]>) -> Result<Value, String> {
    static ONE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let _one = ONE.acquire().await.map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || shrink(&path, size, on)).await.unwrap_or_else(|_| Err("the picture is broken".into()))
}

fn shrink(path: &Path, (width, height): (u32, u32), on: Option<[u8; 3]>) -> Result<Value, String> {
    let odd = |e: image::ImageError| match e {
        image::ImageError::Limits(_) => "the picture is too large",
        image::ImageError::Unsupported(_) => "this kind of file has none",
        _ => "the picture is broken",
    };
    // Before it is opened: a pipe would keep us waiting.
    let about = std::fs::metadata(path).map_err(|_| "the file is not there any more")?;
    if !about.is_file() {
        return Err("this kind of file has none".into());
    }
    if about.len() > MOST_BYTES {
        return Err("the file is too large".into());
    }
    let mut reader = ImageReader::open(path).and_then(ImageReader::with_guessed_format).map_err(|_| "the file can't be read")?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(LONGEST_SIDE);
    limits.max_image_height = Some(LONGEST_SIDE);
    limits.max_alloc = Some(MOST_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(odd)?;
    // `from_decoder` doesn't look at the limit.
    if decoder.total_bytes() > MOST_MEMORY {
        return Err("the picture is too large".into());
    }
    // How the camera was held.
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let picture = DynamicImage::from_decoder(decoder).map_err(odd)?;
    let (mut width, mut height, mut of) = (width, height, [picture.width(), picture.height()]);
    use Orientation::{Rotate270, Rotate270FlipH, Rotate90, Rotate90FlipH};
    if matches!(turn, Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH) {
        (width, height) = (height, width);
        of.reverse();
    }
    let mut picture = match picture.width() > width || picture.height() > height {
        true => picture.thumbnail(width, height),
        false => picture,
    };
    picture.apply_orientation(turn);
    let data = match on {
        Some(on) => {
            let blend = |c: u8, on: u8, a: u8| ((c as u32 * a as u32 + on as u32 * (255 - a as u32) + 127) / 255) as u8;
            picture.to_rgba8().pixels().flat_map(|p| [0, 1, 2].map(|i| blend(p[i], on[i], p[3]))).collect()
        }
        None => {
            let mut png = std::io::Cursor::new(Vec::new());
            DynamicImage::from(picture.to_rgba8()).write_to(&mut png, ImageFormat::Png).map_err(odd)?;
            png.into_inner()
        }
    };
    Ok(json!({"width": picture.width(), "height": picture.height(), "of": of, "data": data_encoding::BASE64.encode(&data)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    fn dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gossip-preview-{}", crate::sync::hex_id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sizes(v: &Value) -> (u64, u64, u64, u64) {
        let n = |v: &Value| v.as_u64().unwrap();
        (n(&v["width"]), n(&v["height"]), n(&v["of"][0]), n(&v["of"][1]))
    }

    #[test]
    fn small_and_in_proportion() {
        let dir = dir();
        let at = dir.join("wide.png");
        RgbaImage::from_pixel(400, 100, Rgba([200, 10, 10, 255])).save(&at).unwrap();
        let png = shrink(&at, (40, 40), None).unwrap();
        assert_eq!(sizes(&png), (40, 10, 400, 100));
        let data = data_encoding::BASE64.decode(png["data"].as_str().unwrap().as_bytes()).unwrap();
        let back = image::load_from_memory_with_format(&data, ImageFormat::Png).unwrap();
        assert_eq!((back.width(), back.height()), (40, 10));
        assert_eq!(sizes(&shrink(&at, (1000, 1000), None).unwrap()), (400, 100, 400, 100), "never larger than it is");
        // What it is counts, not what it is called.
        for (name, format) in [("a.gif", ImageFormat::Gif), ("a.txt", ImageFormat::Jpeg), ("a", ImageFormat::WebP)] {
            let picture = DynamicImage::from(RgbaImage::from_pixel(30, 60, Rgba([9, 9, 9, 255])));
            let picture = if format == ImageFormat::Jpeg { picture.to_rgb8().into() } else { picture };
            picture.save_with_format(dir.join(name), format).unwrap();
            assert_eq!(sizes(&shrink(&dir.join(name), (20, 20), None).unwrap()), (10, 20, 30, 60), "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn transparent_parts_show_what_is_behind() {
        let dir = dir();
        let at = dir.join("half.png");
        RgbaImage::from_fn(2, 1, |x, _| if x == 0 { Rgba([255, 0, 0, 255]) } else { Rgba([255, 255, 255, 0]) }).save(&at).unwrap();
        let v = shrink(&at, (2, 1), Some([10, 20, 30])).unwrap();
        assert_eq!(data_encoding::BASE64.decode(v["data"].as_str().unwrap().as_bytes()).unwrap(), [255, 0, 0, 10, 20, 30]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn odd_files_have_no_preview() {
        let dir = dir();
        let picture = dir.join("ok.png");
        RgbaImage::from_fn(64, 64, |x, y| Rgba([x as u8 * 3, y as u8 * 3, 7, 255])).save(&picture).unwrap();
        let whole = std::fs::read(&picture).unwrap();
        std::fs::write(dir.join("words"), "only words").unwrap();
        std::fs::write(dir.join("empty"), "").unwrap();
        std::fs::write(dir.join("cut"), &whole[..whole.len() / 2]).unwrap();
        // It says it is 30000 by 30000, and says so correctly.
        let mut liar = whole.clone();
        liar[16..20].copy_from_slice(&30_000u32.to_be_bytes());
        liar[20..24].copy_from_slice(&30_000u32.to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(&liar[12..29]);
        liar[29..33].copy_from_slice(&crc.sum().to_be_bytes());
        std::fs::write(dir.join("liar"), liar).unwrap();
        // Within the limit for each side, but 324 MB.
        let mut vast = whole.clone();
        vast[16..20].copy_from_slice(&9_000u32.to_be_bytes());
        vast[20..24].copy_from_slice(&9_000u32.to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(&vast[12..29]);
        vast[29..33].copy_from_slice(&crc.sum().to_be_bytes());
        std::fs::write(dir.join("vast"), vast).unwrap();
        assert_eq!(shrink(&dir.join("vast"), (20, 20), None).unwrap_err(), "the picture is too large");
        let mut large = whole;
        large.resize(MOST_BYTES as usize + 1, 0);
        std::fs::write(dir.join("large"), large).unwrap();
        std::fs::create_dir(dir.join("folder")).unwrap();
        #[cfg(unix)]
        assert!(std::process::Command::new("mkfifo").arg(dir.join("pipe")).status().unwrap().success());
        for name in ["words", "empty", "cut", "liar", "large", "folder", "missing", #[cfg(unix)] "pipe"] {
            let why = shrink(&dir.join(name), (20, 20), None).unwrap_err();
            assert!(why != "not yet" && !why.contains(dir.to_str().unwrap()), "{name}: {why}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
