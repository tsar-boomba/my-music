//! Resized album covers, same scheme as moq-radio

use std::io::Cursor;

use image::{DynamicImage, codecs::jpeg::JpegEncoder, imageops::FilterType};

/// Max pixels per side, largest first
pub const COVER_SIZES: [u32; 2] = [700, 300];
const JPEG_QUALITY: u8 = 85;

/// JPEG per size, None where the original is already small enough. Blocking
pub fn render(data: &[u8], sizes: &[u32]) -> image::ImageResult<Vec<(u32, Option<Vec<u8>>)>> {
    let image = image::load_from_memory(data)?;
    sizes
        .iter()
        .map(|&px| {
            // Never upscaled
            if image.width() <= px && image.height() <= px {
                return Ok((px, None));
            }
            Ok((px, Some(downscale(&image, px)?)))
        })
        .collect()
}

fn downscale(image: &DynamicImage, px: u32) -> image::ImageResult<Vec<u8>> {
    let resized = image.resize(px, px, FilterType::Lanczos3);
    // JPEG has no alpha channel
    let rgb = resized.to_rgb8();
    let mut out = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&rgb)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, ImageFormat};

    #[test]
    fn renders_sizes() {
        let mut png = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(1000, 500)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let rendered = render(png.get_ref(), &COVER_SIZES).unwrap();
        let dims = |data: &Option<Vec<u8>>| {
            image::load_from_memory(data.as_ref().unwrap())
                .unwrap()
                .dimensions()
        };
        assert_eq!(dims(&rendered[0].1), (700, 350));
        assert_eq!(dims(&rendered[1].1), (300, 150));

        let mut small = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(200, 200)
            .write_to(&mut small, ImageFormat::Png)
            .unwrap();
        let rendered = render(small.get_ref(), &COVER_SIZES).unwrap();
        assert!(rendered.iter().all(|(_, data)| data.is_none()));
    }
}
