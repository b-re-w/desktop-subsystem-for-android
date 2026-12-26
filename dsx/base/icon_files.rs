//! Icon files made from PNG images: Windows' `.ico` and macOS' `.icns`. Both take a PNG as it
//! is, so nothing is decoded or drawn again.

use crate::png;

/// The most images an `.ico` file holds here: more than any icon theme has sizes.
const MAX_IMAGES: usize = 32;

/// The chunk type of a PNG `size` pixels square in an `.icns` file: the largest size macOS
/// names that the PNG fills.
pub fn icns_type(size: u32) -> [u8; 4] {
    match size {
        1024.. => *b"ic10",
        512.. => *b"ic09",
        256.. => *b"ic08",
        128.. => *b"ic07",
        64.. => *b"icp6",
        32.. => *b"icp5",
        _ => *b"icp4",
    }
}

/// An `.icns` file holding `images`, each a PNG. Of two that would be the same chunk the larger
/// is kept. Fails when there is none, or for data that is not a PNG.
pub fn icns(images: &[&[u8]]) -> Result<Vec<u8>, String> {
    let mut chunks: Vec<([u8; 4], u32, &[u8])> = Vec::new();
    for image in images {
        let (width, height) = png::size(image).ok_or("the icon is not a PNG image")?;
        let size = width.min(height);
        let kind = icns_type(size);
        match chunks.iter_mut().find(|(known, _, _)| *known == kind) {
            Some(known) if known.1 >= size => {}
            Some(known) => *known = (kind, size, image),
            None => chunks.push((kind, size, image)),
        }
    }
    if chunks.is_empty() {
        return Err("there is no image for the icon".into());
    }
    let mut out = b"icns\0\0\0\0".to_vec();
    for (kind, _, image) in chunks {
        let length = u32::try_from(image.len() + 8).map_err(|_| "the icon is too large")?;
        out.extend_from_slice(&kind);
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(image);
    }
    let total = u32::try_from(out.len()).map_err(|_| "the icon is too large")?;
    out[4..8].copy_from_slice(&total.to_be_bytes());
    Ok(out)
}

/// An `.ico` file holding `images`, each a square PNG of at most 256 pixels, one for each size.
/// Fails when there is none, or for an image that is not one of those.
pub fn ico(images: &[&[u8]]) -> Result<Vec<u8>, String> {
    let mut sized: Vec<(u32, &[u8])> = Vec::new();
    for image in images {
        let (width, height) = png::size(image).ok_or("the icon is not a PNG image")?;
        if width != height || !(1..=256).contains(&width) {
            return Err(format!(
                "an icon image is {width} by {height} pixels; Windows takes squares up to 256"
            ));
        }
        if !sized.iter().any(|(size, _)| *size == width) {
            sized.push((width, image));
        }
    }
    if sized.is_empty() || sized.len() > MAX_IMAGES {
        return Err(format!("an icon of {} images cannot be made", sized.len()));
    }
    sized.sort_by_key(|(size, _)| *size);
    let mut out = Vec::new();
    // Reserved, the type (an icon) and the number of images.
    for value in [0u16, 1, sized.len() as u16] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let mut at = 6 + 16 * sized.len();
    for (size, image) in &sized {
        // 256 is written as 0; no palette, one plane, 32 bits for a pixel.
        let side = (*size % 256) as u8;
        out.extend_from_slice(&[side, side, 0, 0, 1, 0, 32, 0]);
        let length = u32::try_from(image.len()).map_err(|_| "the icon is too large")?;
        let offset = u32::try_from(at).map_err(|_| "the icon is too large")?;
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        at += image.len();
    }
    for (_, image) in &sized {
        out.extend_from_slice(image);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png::{encode, Rgba};

    fn image(size: u32) -> Vec<u8> {
        encode(
            &Rgba {
                width: size,
                height: size,
                pixels: vec![0x80; (size * size * 4) as usize],
            },
            true,
        )
    }

    #[test]
    fn a_mac_icon_holds_each_png_unchanged() {
        let (small, large) = (image(32), image(192));
        let icon = icns(&[&small, &large]).unwrap();
        assert_eq!(&icon[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(icon[4..8].try_into().unwrap()) as usize,
            icon.len()
        );
        assert_eq!(&icon[8..12], b"icp5");
        assert_eq!(&icon[16..16 + small.len()], &small[..]);
        assert_eq!(&icon[16 + small.len()..][..4], b"ic07");
        assert!(icon.ends_with(&large));
        assert!(icns(&[]).is_err());
        assert!(icns(&[b"GIF89a"]).is_err());
    }

    #[test]
    fn a_windows_icon_lists_each_size_once_and_where_it_is() {
        let (small, large) = (image(16), image(256));
        let icon = ico(&[&large, &small, &small]).unwrap();
        assert_eq!(&icon[..6], &[0, 0, 1, 0, 2, 0]);
        assert_eq!((icon[6], icon[22]), (16, 0));
        let at = u32::from_le_bytes(icon[34..38].try_into().unwrap()) as usize;
        assert_eq!(&icon[at..], &large[..]);
        assert!(ico(&[&image(300)]).is_err());
        assert!(ico(&[]).is_err());
    }
}
