use super::*;
use std::io::{BufRead, BufReader, Cursor, Seek, Write};
use tokio::io::AsyncWriteExt;

const MAX_IMAGE: usize = 64 * 1024 * 1024;

fn convert(source: impl BufRead + Seek, width: u32, destination: impl Write) -> Result<()> {
    use image::{GenericImageView, ImageDecoder};
    let image_error = |e: image::ImageError| error(502, e.to_string());
    let mut reader = image::ImageReader::new(source).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 64_000_000 {
        return Err(error(502, "图片超过像素大小上限"));
    }
    let orientation = decoder.orientation().map_err(image_error)?;
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(image_error)?;
    picture.apply_orientation(orientation);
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

pub(super) async fn jpeg(app: &App, reply: reqwest::Response, width: u32) -> Result<Vec<u8>> {
    check(&reply)?;
    let permit = app
        .image_decoders
        .clone()
        .acquire_owned()
        .await
        .expect("semaphore is open");
    let bytes = eh::bounded(reply, MAX_IMAGE).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut output = Vec::new();
        convert(Cursor::new(bytes), width, &mut output)?;
        Ok(output)
    })
    .await
    .map_err(|e| error(500, e.to_string()))?
}

pub(super) async fn stage(
    app: &App,
    mut reply: reqwest::Response,
    width: u32,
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
        convert(BufReader::new(raw), width, out.as_file())?;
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
}
