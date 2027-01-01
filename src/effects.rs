//! Tears and sweat on the faces of a panel scene (BGRA patch pixels), played
//! with the AI loop. Nothing is drawn on: the picture's own wet highlights
//! (the white glints of drawn tears and sweat, a teary eye's shine) are
//! found on the page and made to glisten, a slow shimmer running down the
//! face. A face without such glints is left as drawn. (Drawn-on drops, as
//! clear water or as anime symbols, did not suit the pictures: NOTES step26.)
use crate::panel_motion::{Kind, Scene};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drop {
    /// "nervous" or tagged sweat.
    Sweat,
    /// "sad" or tagged tears (tears win when both).
    Tears,
}

/// (x, y, w, h) in patch pixels.
pub type Box4 = (f32, f32, f32, f32);

/// A wet highlight pixel: where it is, how strongly it stands out (0..1)
/// and the colour around it (BGR), to dim it towards.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Glint {
    x: u16,
    y: u16,
    strength: f32,
    around: [u8; 3],
    /// Its own colour on the page (BGR).
    own: [u8; 3],
}

/// One face's effect.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceFx {
    pub kind: Drop,
    pub face: Box4,
    /// The eyes, picture-left first, once the finder has found them: tears
    /// then glisten only from the eyes down.
    pub eyes: Option<[Box4; 2]>,
    glints: Vec<Glint>,
}

impl FaceFx {
    /// Whether there is anything on this face to make glisten.
    pub fn glistens(&self) -> bool {
        !self.glints.is_empty()
    }
}

/// The faces whose character is sad or nervous (a face belongs to the rig
/// whose box holds its centre), and those the tagger saw tears or sweat on
/// whatever their expression; one effect per face.
pub fn for_scene(scene: &Scene) -> Vec<FaceFx> {
    let mut out = Vec::new();
    for (j, f) in scene.faces.iter().enumerate() {
        let (cx, cy) = (f.x + f.w / 2, f.y + f.h / 2);
        let p = scene.puppets.iter().find(|p| (p.rect.x..p.rect.x + p.rect.w).contains(&cx) && (p.rect.y..p.rect.y + p.rect.h).contains(&cy));
        let (mut tears, mut sweat) = scene.drops.get(j).copied().unwrap_or_default();
        if let Some(p) = p {
            tears |= matches!((p.kind, p.also), (Kind::Sad, _) | (_, Some(Kind::Sad)));
            sweat |= matches!((p.kind, p.also), (Kind::Nervous, _) | (_, Some(Kind::Nervous)));
        }
        if f.w < 24 || f.h < 24 || !(tears || sweat) {
            continue;
        }
        let kind = if tears { Drop::Tears } else { Drop::Sweat };
        out.push(FaceFx { kind, face: (f.x as f32, f.y as f32, f.w as f32, f.h as f32), eyes: None, glints: Vec::new() });
    }
    out
}

/// Finds each face's wet highlights on its BGRA page (`pw` wide): pixels
/// light, nearly colourless and well above their surroundings' brightness.
/// A face where too much stands out (a white page, pale skin) or almost
/// nothing does gets none.
pub fn set_glints(fx: &mut [FaceFx], clean: &[u8], pw: usize) {
    let ph = clean.len() / 4 / pw.max(1);
    for f in fx {
        f.glints = find_glints(clean, pw, ph, f.face);
    }
}

fn find_glints(clean: &[u8], pw: usize, ph: usize, face: Box4) -> Vec<Glint> {
    let (x, y, w, h) = face;
    let r = (w / 24.).clamp(2., 8.) as usize;
    let (x0, y0) = (x.max(0.) as usize, y.max(0.) as usize);
    let (x1, y1) = (((x + w).max(0.) as usize).min(pw), ((y + h).max(0.) as usize).min(ph));
    if x1 <= x0 + 2 * r || y1 <= y0 + 2 * r {
        return Vec::new();
    }
    // Summed tables of luma and B, G, R over the box grown by r.
    let (gx0, gy0, gx1, gy1) = (x0.saturating_sub(r), y0.saturating_sub(r), (x1 + r).min(pw), (y1 + r).min(ph));
    let (gw, gh) = (gx1 - gx0, gy1 - gy0);
    let luma = |o: usize| (u32::from(clean[o]) * 29 + u32::from(clean[o + 1]) * 150 + u32::from(clean[o + 2]) * 77) >> 8;
    let mut sum = vec![[0u64; 4]; (gw + 1) * (gh + 1)];
    for yy in 0..gh {
        let mut row = [0u64; 4];
        for xx in 0..gw {
            let o = ((gy0 + yy) * pw + gx0 + xx) * 4;
            let v = [u64::from(luma(o)), u64::from(clean[o]), u64::from(clean[o + 1]), u64::from(clean[o + 2])];
            for c in 0..4 {
                row[c] += v[c];
                sum[(yy + 1) * (gw + 1) + xx + 1][c] = sum[yy * (gw + 1) + xx + 1][c] + row[c];
            }
        }
    }
    let mean = |cx: usize, cy: usize| -> [f32; 4] {
        let (a, b) = (cx.saturating_sub(r).max(gx0) - gx0, cy.saturating_sub(r).max(gy0) - gy0);
        let (c, d) = ((cx + r + 1).min(gx1) - gx0, (cy + r + 1).min(gy1) - gy0);
        let n = ((c - a) * (d - b)) as f32;
        let at = |xx: usize, yy: usize| sum[yy * (gw + 1) + xx];
        let mut out = [0f32; 4];
        for (k, o) in out.iter_mut().enumerate() {
            *o = (at(c, d)[k] + at(a, b)[k] - at(a, d)[k] - at(c, b)[k]) as f32 / n;
        }
        out
    };
    let mut glints = Vec::new();
    for yy in y0..y1 {
        for xx in x0..x1 {
            let o = (yy * pw + xx) * 4;
            let l = luma(o) as f32;
            if l < 170. {
                continue;
            }
            let (hi, lo) = (clean[o..o + 3].iter().max().unwrap(), clean[o..o + 3].iter().min().unwrap());
            if hi - lo > 70 {
                continue;
            }
            let m = mean(xx, yy);
            let lift = l - m[0];
            // Above its surroundings, on light ground (not hair shine on dark hair).
            if lift < 20. || m[0] < 110. {
                continue;
            }
            // A small spot: few pixels around it are as light (skin beside a
            // dark line is as light as the skin next to it).
            let (wx0, wy0, wx1, wy1) = (xx.saturating_sub(r), yy.saturating_sub(r), (xx + r + 1).min(pw), (yy + r + 1).min(ph));
            let as_light = (wy0..wy1).flat_map(|v| (wx0..wx1).map(move |u| (v * pw + u) * 4)).filter(|&q| luma(q) as f32 >= l - 15.).count();
            if as_light as f32 > 0.12 * ((wx1 - wx0) * (wy1 - wy0)) as f32 {
                continue;
            }
            let around = [m[1].round() as u8, m[2].round() as u8, m[3].round() as u8];
            let own = [clean[o], clean[o + 1], clean[o + 2]];
            glints.push(Glint { x: xx as u16, y: yy as u16, strength: ((lift - 20.) / 50.).clamp(0.3, 1.), around, own });
        }
    }
    let area = ((x1 - x0) * (y1 - y0)) as f32;
    if glints.len() < 3 || glints.len() as f32 > 0.025 * area {
        return Vec::new();
    }
    glints
}

/// Hands the finder's eyes (patch-local x, y, w, h) to the faces they lie
/// in (box grown a tenth): a pair, picture-left first.
pub fn set_eyes(fx: &mut [FaceFx], eyes: &[(usize, usize, usize, usize)]) {
    for f in fx {
        let (x, y, w, h) = f.face;
        let mut mine: Vec<Box4> = eyes
            .iter()
            .map(|e| (e.0 as f32, e.1 as f32, e.2 as f32, e.3 as f32))
            .filter(|e| {
                let (cx, cy) = (e.0 + e.2 / 2., e.1 + e.3 / 2.);
                cx >= x - 0.1 * w && cx <= x + 1.1 * w && cy >= y - 0.1 * h && cy <= y + 1.1 * h
            })
            .collect();
        if mine.len() == 2 {
            mine.sort_by(|a, b| a.0.total_cmp(&b.0));
            f.eyes = Some([mine[0], mine[1]]);
        }
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

/// Seconds one pass of the shine takes.
fn shine_period(kind: Drop) -> f32 {
    if kind == Drop::Tears { 2.6 } else { 3.2 }
}

/// The time to draw `fx` with, `at` seconds into an animation of `length` seconds
/// that plays over and over: a whole number of passes fit in it, so none jumps.
pub fn looped(fx: &FaceFx, at: f32, length: f32) -> f32 {
    let period = shine_period(fx.kind);
    let passes = (length / period).round().max(1.);
    at / length.max(0.001) * passes * period
}

/// A face's highlights at one moment: the box they and their glow lie in (x0, y0,
/// x1, y1), each glint (x, y) with how much of its contrast to its surroundings
/// shows (below 1 dimmed, above 1 brightened), and the glow's strength over the box.
struct Shine {
    bounds: (usize, usize, usize, usize),
    glints: Vec<(usize, usize, Glint, f32)>,
    glow: Vec<f32>,
}

/// `fx`'s highlights at time `t` (seconds), its face moved by `shift`: a band of
/// shine runs down the face, each glint dimmed towards its surroundings between
/// passes and brightened, with a faint glow around it, as the band goes by.
fn shine(pw: usize, ph: usize, fx: &FaceFx, shift: (f32, f32), t: f32) -> Option<Shine> {
    let (_, fy, _, fh) = fx.face;
    let (sx, sy) = (shift.0.round() as i64, shift.1.round() as i64);
    // Tears: from the eyes to two eye heights under them (not the mouth).
    let keep = |g: &Glint| match (fx.kind, fx.eyes) {
        (Drop::Tears, Some([a, b])) => {
            let ew = (a.2 + b.2) / 2.;
            let (gx, gy) = (f32::from(g.x), f32::from(g.y));
            let bottom = (a.1 + a.3).max(b.1 + b.3) + 2. * (a.3 + b.3) / 2.;
            gx >= a.0 - 0.6 * ew && gx <= b.0 + b.2 + 0.6 * ew && gy >= a.1.min(b.1) && gy <= bottom
        }
        _ => true,
    };
    let glints: Vec<(usize, usize, Glint)> = fx
        .glints
        .iter()
        .filter(|g| keep(g))
        .filter_map(|g| {
            let (x, y) = (i64::from(g.x) + sx, i64::from(g.y) + sy);
            (x >= 1 && y >= 1 && (x as usize) + 1 < pw && (y as usize) + 1 < ph).then_some((x as usize, y as usize, *g))
        })
        .collect();
    if glints.is_empty() {
        return None;
    }
    let period = shine_period(fx.kind);
    let (bx0, by0) = (glints.iter().map(|g| g.0).min()? - 1, glints.iter().map(|g| g.1).min()? - 1);
    let (bx1, by1) = (glints.iter().map(|g| g.0).max()? + 2, glints.iter().map(|g| g.1).max()? + 2);
    let bw = bx1 - bx0;
    let mut is_glint = vec![false; bw * (by1 - by0)];
    for g in &glints {
        is_glint[(g.1 - by0) * bw + g.0 - bx0] = true;
    }
    let mut glow = vec![0f32; bw * (by1 - by0)];
    let mut out = Vec::with_capacity(glints.len());
    for &(x, y, g) in &glints {
        // The band: one pass down the face per period, soft-edged.
        let phase = (t / period - (y as f32 - fy - sy as f32) / (1.6 * fh)).rem_euclid(1.);
        let level = smooth(1. - (phase - 0.5).abs() / 0.22);
        out.push((x, y, g, (0.5 + 0.7 * level) * g.strength + (1. - g.strength)));
        for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
            let (nx, ny) = ((x as i64 + dx) as usize, (y as i64 + dy) as usize);
            let i = (ny - by0) * bw + nx - bx0;
            if !is_glint[i] {
                glow[i] = glow[i].max(0.3 * level * g.strength);
            }
        }
    }
    Some(Shine { bounds: (bx0, by0, bx1, by1), glints: out, glow })
}

/// Draws `fx`'s highlights (see `shine`) into the picture. Returns the box drawn
/// over (x0, y0, x1, y1), to restore before the next frame.
pub fn draw(px: &mut [u8], pw: usize, ph: usize, fx: &FaceFx, shift: (f32, f32), t: f32) -> Option<(usize, usize, usize, usize)> {
    let Shine { bounds, glints, glow } = shine(pw, ph, fx, shift, t)?;
    for (x, y, g, k) in glints {
        let o = (y * pw + x) * 4;
        for c in 0..3 {
            let (v, a) = (f32::from(px[o + c]), f32::from(g.around[c]));
            px[o + c] = (a + (v - a) * k).round().clamp(0., 255.) as u8;
        }
    }
    let bw = bounds.2 - bounds.0;
    for (i, &a) in glow.iter().enumerate() {
        if a > 0. {
            let o = ((bounds.1 + i / bw) * pw + bounds.0 + i % bw) * 4;
            for c in 0..3 {
                let v = f32::from(px[o + c]);
                px[o + c] = (v + (255. - v) * a).round() as u8;
            }
        }
    }
    Some(bounds)
}

/// What `draw` does as a picture to lay over, for the GPU: its box (x0, y0, x1, y1)
/// and its BGRA pixels, out = picture + under * (1 - alpha). A brightened glint adds
/// what it gains over the page's own colour, whatever lies under it.
pub fn overlay(pw: usize, ph: usize, fx: &FaceFx, shift: (f32, f32), t: f32) -> Option<((usize, usize, usize, usize), Vec<u8>)> {
    let Shine { bounds, glints, glow } = shine(pw, ph, fx, shift, t)?;
    let bw = bounds.2 - bounds.0;
    let mut px: Vec<u8> = glow.iter().flat_map(|a| [(255. * a).round() as u8; 4]).collect();
    for (x, y, g, k) in glints {
        let o = ((y - bounds.1) * bw + x - bounds.0) * 4;
        for c in 0..3 {
            let (v, a) = (f32::from(g.own[c]), f32::from(g.around[c]));
            px[o + c] = if k < 1. { a * (1. - k) } else { (v - a) * (k - 1.) }.round().clamp(0., 255.) as u8;
        }
        px[o + 3] = (255. * (1. - k)).round().clamp(0., 255.) as u8;
    }
    Some((bounds, px))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A skin-toned 200 x 200 patch with a few white specks (drawn tear
    /// glints) at (100..103, 120..123) and (130, 140).
    fn face_page() -> Vec<u8> {
        let (pw, ph) = (200, 200);
        let mut px: Vec<u8> = (0..pw * ph).flat_map(|_| [170u8, 190, 230, 255]).collect();
        for (x, y) in (100..103).flat_map(|x| (120..123).map(move |y| (x, y))).chain([(130, 140)]) {
            px[(y * pw + x) * 4..(y * pw + x) * 4 + 3].copy_from_slice(&[255, 255, 255]);
        }
        px
    }

    fn fx_on(px: &[u8], kind: Drop) -> FaceFx {
        let mut fx = [FaceFx { kind, face: (50., 40., 100., 110.), eyes: None, glints: Vec::new() }];
        set_glints(&mut fx, px, 200);
        fx[0].clone()
    }

    #[test]
    fn glistens_the_drawn_highlights_and_nothing_else() {
        let page = face_page();
        let fx = fx_on(&page, Drop::Tears);
        assert_eq!(fx.glints.len(), 10);
        let mut seen = std::collections::HashSet::new();
        for k in 0..32 {
            let mut px = page.clone();
            let b = draw(&mut px, 200, 200, &fx, (0., 0.), k as f32 * 0.1).unwrap();
            seen.insert(px[(121 * 200 + 101) * 4]);
            for i in 0..200 * 200 {
                if px[i * 4..i * 4 + 3] != page[i * 4..i * 4 + 3] {
                    let (x, y) = (i % 200, i / 200);
                    assert!(x >= b.0 && x < b.2 && y >= b.1 && y < b.3, "pixel {x},{y} outside {b:?}");
                    // Only the specks and the pixels touching them.
                    assert!((99..=104).contains(&x) && (119..=124).contains(&y) || (129..=131).contains(&x) && (139..=141).contains(&y), "{x},{y}");
                }
            }
        }
        // The speck dims and comes back over time.
        assert!(seen.len() > 4, "{seen:?}");
    }

    #[test]
    fn laid_over_the_page_it_is_what_draw_draws() {
        let page = face_page();
        for (kind, shift) in [(Drop::Tears, (0., 0.)), (Drop::Sweat, (3., -2.))] {
            let fx = fx_on(&page, kind);
            // The face moved: its page with it.
            let moved: Vec<u8> = (0..200 * 200).flat_map(|i| {
                let (x, y) = ((i % 200) as i32 - shift.0 as i32, (i / 200) as i32 - shift.1 as i32);
                let o = ((y.clamp(0, 199) * 200 + x.clamp(0, 199)) * 4) as usize;
                [page[o], page[o + 1], page[o + 2], 255]
            }).collect();
            for k in 0..32 {
                let t = k as f32 * 0.1;
                let mut want = moved.clone();
                let bounds = draw(&mut want, 200, 200, &fx, shift, t).unwrap();
                let (b, over) = overlay(200, 200, &fx, shift, t).unwrap();
                assert_eq!(b, bounds);
                let mut got = moved.clone();
                for (i, o) in over.chunks_exact(4).enumerate() {
                    let at = ((b.1 + i / (b.2 - b.0)) * 200 + b.0 + i % (b.2 - b.0)) * 4;
                    for c in 0..3 {
                        got[at + c] = (f32::from(o[c]) + f32::from(got[at + c]) * (1. - f32::from(o[3]) / 255.)).round().min(255.) as u8;
                    }
                }
                assert!(want.iter().zip(&got).all(|(a, b)| a.abs_diff(*b) <= 2), "{kind:?} at {t}");
            }
        }
    }

    #[test]
    fn a_plain_face_or_a_white_page_gets_nothing() {
        let plain: Vec<u8> = (0..200 * 200).flat_map(|_| [170u8, 190, 230, 255]).collect();
        let fx = fx_on(&plain, Drop::Sweat);
        assert!(draw(&mut plain.clone(), 200, 200, &fx, (0., 0.), 1.).is_none());
        // Half white: far too much stands out to be wet highlights.
        let half: Vec<u8> = (0..200 * 200).flat_map(|i| if (i % 200 / 4 + i / 200 / 4) % 2 == 0 { [255u8, 255, 255, 255] } else { [120, 120, 120, 255] }).collect();
        assert!(fx_on(&half, Drop::Sweat).glints.is_empty());
    }

    #[test]
    fn tears_with_eyes_glisten_only_below_them() {
        let page = face_page();
        let mut fx = fx_on(&page, Drop::Tears);
        // Eyes at y 125: the speck block at 120..123 is above them.
        set_eyes(std::slice::from_mut(&mut fx), &[(80, 125, 20, 10), (120, 125, 20, 10), (400, 10, 20, 10)]);
        assert_eq!(fx.eyes, Some([(80., 125., 20., 10.), (120., 125., 20., 10.)]));
        let mut px = page.clone();
        let b = draw(&mut px, 200, 200, &fx, (0., 0.), 0.5).unwrap();
        assert!(b.1 >= 138, "{b:?}");
    }

    #[test]
    fn only_sad_and_nervous_faces_get_drops() {
        let scene = Scene::parse("P nervous 0 0 64 64 1 1 ff ff 32 32 100 0 | F 10 10 40 40 | P calm 64 0 64 64 1 1 ff ff 32 32 100 0 | F 74 10 40 40", 128, 64).unwrap();
        let fx = for_scene(&scene);
        assert_eq!(fx.len(), 1);
        assert_eq!(fx[0].kind, Drop::Sweat);
        assert_eq!(fx[0].face, (10., 10., 40., 40.));
    }

    #[test]
    fn tagged_tears_and_sweat_show_whatever_the_expression() {
        let scene = Scene::parse("P flushed 0 0 64 64 1 1 ff ff 32 32 100 0 | F 10 10 40 40 tears+sweat | P calm 64 0 64 64 1 1 ff ff 32 32 100 0 | F 74 10 40 40 sweat | P calm 0 0 8 8 1 1 ff ff 4 4 100 0 | F 1 1 4 4 newword", 128, 64).unwrap();
        let fx = for_scene(&scene);
        let kinds: Vec<_> = fx.iter().map(|f| (f.face.0, f.kind)).collect();
        assert_eq!(kinds, vec![(10., Drop::Tears), (74., Drop::Sweat)]);
    }

    /// The glistening on the saved test pictures (faces and eyes from the
    /// face-part finder), at four moments, to %TEMP%\opencode\af\fx-N-K.png,
    /// glints marked red in fx-N-m.png. Run by hand.
    #[test]
    #[ignore]
    fn glistens_on_saved_pictures() {
        let temp = std::path::PathBuf::from(std::env::var("TEMP").unwrap()).join(r"opencode\af");
        let model = crate::animeface::AnimeFace::load(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/motion-lite/animeface-2009.bin"))).unwrap();
        for n in 0..8 {
            let Ok(ppm) = std::fs::read(temp.join(format!("{n}-full.ppm"))) else { continue };
            let text = String::from_utf8_lossy(&ppm[..32]).to_string();
            let f: Vec<&str> = text.split_whitespace().take(4).collect();
            let (pw, ph): (usize, usize) = (f[1].parse().unwrap(), f[2].parse().unwrap());
            let clean: Vec<u8> = ppm[ppm.len() - pw * ph * 3..].chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            let faces = model.detect(&clean, pw, ph);
            let mut fx: Vec<FaceFx> = faces.iter().map(|f| FaceFx { kind: Drop::Tears, face: (f.face.x as f32, f.face.y as f32, f.face.w as f32, f.face.h as f32), eyes: None, glints: Vec::new() }).collect();
            let eyes: Vec<_> = faces.iter().flat_map(|f| f.eyes).map(|e| (e.x.max(0) as usize, e.y.max(0) as usize, e.w as usize, e.h as usize)).collect();
            set_glints(&mut fx, &clean, pw);
            set_eyes(&mut fx, &eyes);
            eprintln!("FX {n}: {} faces, glints {:?}", faces.len(), fx.iter().map(|f| f.glints.len()).collect::<Vec<_>>());
            let save = |px: &[u8], name: String| {
                let out: Vec<u8> = px.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
                image::RgbImage::from_raw(pw as u32, ph as u32, out).unwrap().save(temp.join(name)).unwrap();
            };
            let mut marked = clean.clone();
            for g in fx.iter().flat_map(|f| f.glints.iter()) {
                marked[(usize::from(g.y) * pw + usize::from(g.x)) * 4..][..3].copy_from_slice(&[0, 0, 255]);
            }
            save(&marked, format!("fx-{n}-m.png"));
            for (k, t) in [0.0f32, 0.65, 1.3, 1.95].iter().enumerate() {
                let mut px = clean.clone();
                for f in &fx {
                    draw(&mut px, pw, ph, f, (0., 0.), *t);
                }
                save(&px, format!("fx-{n}-{k}.png"));
            }
        }
    }
}
