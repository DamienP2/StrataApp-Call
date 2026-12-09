//! Les petites images : vignettes JPEG d'une image UYVY (aperçus de la régie), noir UYVY.

/// Une image UYVY 8 bits pleine : du noir (Y 16, Cb Cr 128).
pub fn black(w: usize, h: usize) -> Vec<u8> {
    let mut v = vec![0u8; w * h * 2];
    for px in v.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[128, 16, 128, 16]);
    }
    v
}

fn clamp(x: f32) -> u8 {
    x.round().clamp(0.0, 255.0) as u8
}

/// YCbCr BT.709 (plage légale) vers RVB.
fn rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    let y = (y as f32 - 16.0) * 1.164;
    let cb = cb as f32 - 128.0;
    let cr = cr as f32 - 128.0;
    [
        clamp(y + 1.793 * cr),
        clamp(y - 0.213 * cb - 0.533 * cr),
        clamp(y + 2.112 * cb),
    ]
}

/// Une vignette RVB de `ow` × `oh` d'une image UYVY de `w` × `h` (au plus proche).
pub fn thumb_rgb(uyvy: &[u8], w: usize, h: usize, ow: usize, oh: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(ow * oh * 3);
    if w == 0 || h == 0 || uyvy.len() < w * h * 2 {
        out.resize(ow * oh * 3, 0);
        return out;
    }
    for oy in 0..oh {
        let y = oy * h / oh;
        for ox in 0..ow {
            let x = (ox * w / ow) & !1;
            let i = (y * w + x) * 2;
            let (cb, y0, cr, y1) = (uyvy[i], uyvy[i + 1], uyvy[i + 2], uyvy[i + 3]);
            let luma = if (ox * w / ow).is_multiple_of(2) {
                y0
            } else {
                y1
            };
            out.extend_from_slice(&rgb(luma, cb, cr));
        }
    }
    out
}

/// Une vignette JPEG (320 de large, à la proportion de l'image).
pub fn thumb_jpeg(uyvy: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let ow = 320usize;
    let oh = (ow * h / w.max(1)).clamp(90, 568) & !1;
    let rgb = thumb_rgb(uyvy, w, h, ow, oh);
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 72)
        .encode(&rgb, ow as u16, oh as u16, jpeg_encoder::ColorType::Rgb)
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_and_thumbs() {
        let b = black(64, 36);
        assert_eq!(b.len(), 64 * 36 * 2);
        let t = thumb_rgb(&b, 64, 36, 8, 4);
        assert_eq!(t.len(), 8 * 4 * 3);
        assert!(t.iter().all(|x| *x == 0));
        // Blanc légal : Y 235.
        let w: Vec<u8> = (0..64 * 36).flat_map(|_| [128u8, 235]).collect();
        assert!(thumb_rgb(&w, 64, 36, 2, 2).iter().all(|x| *x >= 254));
        let j = thumb_jpeg(&b, 64, 36).unwrap();
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
        assert_eq!(thumb_rgb(&[], 0, 0, 2, 2).len(), 12);
    }
}
