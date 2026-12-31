use super::*;
use std::io::{BufRead, BufReader, Cursor, Seek, Write};
use tokio::io::AsyncWriteExt;

const MAX_IMAGE: usize = 64 * 1024 * 1024;

pub(super) fn descramble_image(picture: image::DynamicImage, num: u32) -> image::DynamicImage {
    if num <= 1 || picture.height() < num {
        return picture;
    }
    let src = picture.to_rgba8();
    let (w, h) = (src.width(), src.height());
    let mut dst = image::RgbaImage::new(w, h);
    let over = h % num;
    let move_h = h / num;
    for i in 0..num {
        let mut strip_h = move_h;
        let y_src = h - move_h * (i + 1) - over;
        let mut y_dst = move_h * i;
        if i == 0 {
            strip_h += over;
        } else {
            y_dst += over;
        }
        let strip = image::imageops::crop_imm(&src, 0, y_src, w, strip_h).to_image();
        image::imageops::replace(&mut dst, &strip, 0, i64::from(y_dst));
    }
    image::DynamicImage::ImageRgba8(dst)
}

fn convert_with(
    mut source: impl BufRead + Seek,
    width: u32,
    descramble: u32,
    mut destination: impl Write,
    preserve_jpeg: bool,
) -> Result<()> {
    use image::{GenericImageView, ImageDecoder};
    let image_error = |e: image::ImageError| error(502, e.to_string());
    let mut reader = image::ImageReader::new(&mut source).with_guessed_format()?;
    let is_jpeg = reader.format() == Some(image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 64_000_000 {
        return Err(error(502, "图片超过像素大小上限"));
    }
    let orientation = decoder.orientation().map_err(image_error)?;
    if preserve_jpeg && is_jpeg && descramble <= 1 {
        use image::metadata::Orientation::*;
        let oriented_width = match orientation {
            Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH => h,
            _ => w,
        };
        if width == 0 || oriented_width <= width {
            drop(decoder);
            source.rewind()?;
            io::copy(&mut source, &mut destination)?;
            return Ok(());
        }
    }
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(image_error)?;
    picture.apply_orientation(orientation);
    picture = descramble_image(picture, descramble);
    let (w, h) = picture.dimensions();
    if width > 0 && w > width {
        let height =
            ((u64::from(h) * u64::from(width) + u64::from(w) / 2) / u64::from(w)).max(1) as u32;
        picture = picture.resize_exact(width, height, image::imageops::FilterType::Lanczos3);
    }
    let source = picture.into_rgba8();
    let rgb = image::RgbImage::from_fn(source.width(), source.height(), |x, y| {
        let [r, g, b, a] = source.get_pixel(x, y).0;
        let blend =
            |v: u8| ((u16::from(v) * u16::from(a) + 255 * (255 - u16::from(a)) + 127) / 255) as u8;
        image::Rgb([blend(r), blend(g), blend(b)])
    });
    image::codecs::jpeg::JpegEncoder::new_with_quality(destination, 92)
        .encode_image(&rgb)
        .map_err(image_error)
}

#[cfg(test)]
fn convert(source: impl BufRead + Seek, width: u32, destination: impl Write) -> Result<()> {
    convert_with(source, width, 0, destination, false)
}

fn check(reply: &reqwest::Response) -> Result<()> {
    let status = reply.status();
    if !status.is_success() {
        return Err(error(
            status.as_u16(),
            format!("图片节点返回 HTTP {status}"),
        ));
    }
    if reply.content_length().is_some_and(|n| n > MAX_IMAGE as u64) {
        return Err(error(502, "图片超过 64 MB"));
    }
    Ok(())
}

pub(super) async fn jpeg_with_descramble(
    app: &App,
    reply: reqwest::Response,
    width: u32,
    descramble: u32,
) -> Result<Vec<u8>> {
    check(&reply)?;
    let permit = app
        .image_decoders
        .clone()
        .acquire_owned()
        .await
        .expect("semaphore is open");
    let bytes = providers::eh::client::bounded(reply, MAX_IMAGE).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut output = Vec::new();
        convert_with(Cursor::new(bytes), width, descramble, &mut output, false)?;
        Ok(output)
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
}

pub(super) async fn stage_with_descramble(
    app: &App,
    mut reply: reqwest::Response,
    width: u32,
    descramble: u32,
    folder: &Path,
) -> Result<tempfile::NamedTempFile> {
    check(&reply)?;
    let raw = tempfile::tempfile_in(&app.dir)?;
    let mut raw = tokio::fs::File::from_std(raw);
    let mut size = 0;
    while let Some(chunk) = reply.chunk().await? {
        size += chunk.len();
        if size > MAX_IMAGE {
            return Err(error(502, "图片超过 64 MB"));
        }
        raw.write_all(&chunk).await?;
    }
    raw.flush().await?;
    let mut raw = raw.into_std().await;
    let out = tempfile::Builder::new()
        .prefix(".partial-")
        .suffix(".jpeg")
        .tempfile_in(folder)?;
    let permit = app
        .image_decoders
        .clone()
        .acquire_owned()
        .await
        .expect("semaphore is open");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        raw.rewind()?;
        convert_with(BufReader::new(raw), width, descramble, out.as_file(), true)?;
        out.as_file().sync_all()?;
        Ok(out)
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
}

pub(super) async fn stage_from_bytes(
    app: &App,
    bytes: Vec<u8>,
    width: u32,
    folder: &Path,
) -> Result<tempfile::NamedTempFile> {
    let out = tempfile::Builder::new()
        .prefix(".partial-")
        .suffix(".jpeg")
        .tempfile_in(folder)?;
    let permit = app
        .image_decoders
        .clone()
        .acquire_owned()
        .await
        .expect("semaphore is open");
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        convert_with(Cursor::new(bytes), width, 0, out.as_file(), true)?;
        out.as_file().sync_all()?;
        Ok(out)
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    #[test]
    fn jpeg_limits_width_without_enlarging_and_flattens_alpha() {
        let source = RgbaImage::from_pixel(900, 180, Rgba([128, 16, 0, 0]));
        let mut png = Cursor::new(Vec::new());
        source.write_to(&mut png, ImageFormat::Png).unwrap();
        for (requested, expected) in [(780, (780, 156)), (1280, (900, 180)), (0, (900, 180))] {
            png.rewind().unwrap();
            let mut jpeg = Vec::new();
            convert(&mut png, requested, &mut jpeg).unwrap();
            let image = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg)
                .unwrap()
                .into_rgb8();
            assert_eq!(image.dimensions(), expected);
            assert_eq!(image.get_pixel(0, 0).0, [255; 3]);
        }
    }

    #[test]
    fn download_keeps_jpeg_bytes_unless_image_processing_is_needed() {
        let source = image::RgbImage::from_fn(900, 18, |x, y| image::Rgb([x as u8, y as u8, 30]));
        let mut encoded = Cursor::new(Vec::new());
        source.write_to(&mut encoded, ImageFormat::Jpeg).unwrap();
        let input = encoded.into_inner();
        for width in [0, 1280] {
            let mut output = Vec::new();
            convert_with(Cursor::new(&input), width, 0, &mut output, true).unwrap();
            assert_eq!(output, input);
        }
        let mut resized = Vec::new();
        convert_with(Cursor::new(&input), 780, 0, &mut resized, true).unwrap();
        assert_eq!(image::load_from_memory(&resized).unwrap().width(), 780);
        let mut restored = Vec::new();
        convert_with(Cursor::new(&input), 0, 2, &mut restored, true).unwrap();
        assert_ne!(restored, input);
        let mut png = Cursor::new(Vec::new());
        source.write_to(&mut png, ImageFormat::Png).unwrap();
        png.rewind().unwrap();
        let mut converted = Vec::new();
        convert_with(png, 0, 0, &mut converted, true).unwrap();
        assert_eq!(image::guess_format(&converted).unwrap(), ImageFormat::Jpeg);
    }

    #[test]
    fn descramble_restores_non_divisible_sliced_image() {
        let (w, h, num) = (12u32, 103u32, 10u32);
        let clean = RgbaImage::from_fn(w, h, |x, y| Rgba([x as u8, y as u8, (y / 10) as u8, 255]));
        // Scramble in reverse of descramble_image: dst slice i comes from clean's y_src.
        let mut scrambled = RgbaImage::new(w, h);
        let over = h % num;
        let move_h = h / num;
        for i in 0..num {
            let mut strip_h = move_h;
            let y_dst_when_scrambled = h - move_h * (i + 1) - over;
            let mut y_clean = move_h * i;
            if i == 0 {
                strip_h += over;
            } else {
                y_clean += over;
            }
            let strip = image::imageops::crop_imm(&clean, 0, y_clean, w, strip_h).to_image();
            image::imageops::replace(&mut scrambled, &strip, 0, i64::from(y_dst_when_scrambled));
        }
        let restored = descramble_image(image::DynamicImage::ImageRgba8(scrambled), num).into_rgba8();
        assert_eq!(restored, clean);
    }
}
