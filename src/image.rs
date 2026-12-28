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

/// La largeur des images en direct de la régie.
const LIVE_WIDTH: usize = 640;

/// Une image RVB de `ow` × `oh`, chaque point la moyenne de ceux qu'il couvre (lissée).
fn smooth_rgb(uyvy: &[u8], w: usize, h: usize, ow: usize, oh: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(ow * oh * 3);
    // Les paires de points (Cb Y Cr Y) de chaque colonne, au moins une.
    let pairs = w / 2;
    let cols: Vec<(usize, usize)> = (0..ow)
        .map(|x| {
            let a = (x * pairs / ow).min(pairs - 1);
            (a, ((x + 1) * pairs).div_ceil(ow).clamp(a + 1, pairs))
        })
        .collect();
    // Les lignes d'abord additionnées (vectorisé), les colonnes ensuite.
    let mut rows = vec![0u16; w * 2];
    let by_width: Vec<f32> = (0..=pairs).map(|n| 1.0 / n.max(1) as f32).collect();
    for oy in 0..oh {
        let y0 = oy * h / oh;
        let y1 = ((oy + 1) * h / oh).clamp(y0 + 1, (y0 + 256).min(h));
        rows.fill(0);
        for y in y0..y1 {
            for (r, v) in rows.iter_mut().zip(&uyvy[y * w * 2..(y + 1) * w * 2]) {
                *r += *v as u16;
            }
        }
        let per_row = 1.0 / (y1 - y0) as f32;
        let quads = rows.as_chunks::<4>().0;
        for (a, b) in &cols {
            let mut s = [0u32; 3];
            for p in &quads[*a..*b] {
                s[0] += p[1] as u32 + p[3] as u32;
                s[1] += p[0] as u32;
                s[2] += p[2] as u32;
            }
            // BT.709, plage légale.
            let n = by_width[b - a] * per_row;
            let y = (s[0] as f32 * 0.5 * n - 16.0) * 1.164;
            let cb = s[1] as f32 * n - 128.0;
            let cr = s[2] as f32 * n - 128.0;
            // `as u8` borne déjà à 0…255.
            out.extend_from_slice(&[
                (y + 1.793 * cr + 0.5) as u8,
                (y - 0.213 * cb - 0.533 * cr + 0.5) as u8,
                (y + 2.112 * cb + 0.5) as u8,
            ]);
        }
    }
    out
}

/// Une image en direct pour la régie : JPEG de 640 de large au plus, lissé.
pub fn live_jpeg(uyvy: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    if w < 2 || h < 2 || uyvy.len() < w * h * 2 {
        return None;
    }
    let ow = LIVE_WIDTH.min(w) & !1;
    let oh = (ow * h / w).clamp(2, 1138) & !1;
    let rgb = smooth_rgb(uyvy, w, h, ow, oh);
    let mut out = Vec::with_capacity(48 * 1024);
    jpeg_encoder::Encoder::new(&mut out, 78)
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

    #[test]
    fn smooth_pictures() {
        // Des colonnes noires et blanches (par paires) : le gris de leur moyenne.
        let bars: Vec<u8> = (0..36)
            .flat_map(|_| {
                (0..32).flat_map(|x| {
                    if x % 2 == 0 {
                        [128, 16, 128, 16]
                    } else {
                        [128, 235, 128, 235]
                    }
                })
            })
            .collect();
        let g = smooth_rgb(&bars, 64, 36, 16, 8);
        assert_eq!(g.len(), 16 * 8 * 3);
        assert!(g.iter().all(|x| (126..=129).contains(x)), "{:?}", &g[..6]);
        // La même couleur que la vignette, à un point près ; du blanc jusqu'au bout.
        let c: Vec<u8> = (0..64 * 18).flat_map(|_| [90u8, 120, 200, 120]).collect();
        let (a, b) = (smooth_rgb(&c, 64, 36, 6, 4), thumb_rgb(&c, 64, 36, 6, 4));
        assert!(
            a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 1),
            "{a:?} {b:?}"
        );
        let w: Vec<u8> = (0..64 * 36).flat_map(|_| [128u8, 235]).collect();
        assert!(smooth_rgb(&w, 64, 36, 7, 5).iter().all(|x| *x >= 254));
        assert_eq!(&live_jpeg(&w, 64, 36).unwrap()[..2], &[0xFF, 0xD8]);
        assert!(live_jpeg(&w[..100], 64, 36).is_none() && live_jpeg(&[], 0, 0).is_none());
    }
}
