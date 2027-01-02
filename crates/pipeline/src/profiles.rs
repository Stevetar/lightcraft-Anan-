//! Base rendering profiles, backed by `craft_develop::profiles`, and Warm & Rich, which is LightCraft's own.

use std::borrow::Cow;

use lightcraft_develop::{DevelopSettings, Hsl, MAX_POINT_COLORS, PointColor, Wheel};

const WARM_RICH: &str = "lc.warm-rich";
const WARM_SUN: &str = "lc.warm-sun";

/// The settings the pipeline actually renders: user settings plus the profile's look.
pub fn effective(s: &DevelopSettings) -> Cow<'_, DevelopSettings> {
    if s.profile.id == WARM_RICH {
        return warm_rich(s);
    }
    if is_sunlight(s) {
        return warm_sun(s);
    }
    let craft = crate::bridge::to_craft_settings(s);
    match craft_develop::profiles::effective(&craft) {
        Cow::Borrowed(_) => Cow::Borrowed(s),
        Cow::Owned(modified) => {
            let mut out = s.clone();
            crate::bridge::apply_craft_profile_fields(&mut out, &modified);
            Cow::Owned(out)
        }
    }
}

/// How far bright oranges roll off towards yellow ([`crate::finish::warm_roll_off`]): Warm & Rich's and its sunlight look's, by their amount.
pub(crate) fn warm_roll(s: &DevelopSettings) -> f32 {
    if s.profile.id == WARM_RICH || is_sunlight(s) { (s.profile.amount / 100.0).clamp(0.0, 1.0) as f32 } else { 0.0 }
}

/// How far the brightest channel leads the tone ([`crate::finish`]): the sunlight look's, by its amount.
pub(crate) fn sun_tone(s: &DevelopSettings) -> f32 {
    if is_sunlight(s) { warm_roll(s) } else { 0.0 }
}

/// Gives a photo in Warm & Rich its look for full sun. Whether it has that now.
pub fn use_sunlight(s: &mut DevelopSettings) -> bool {
    if s.profile.id == WARM_RICH {
        s.profile.id = WARM_SUN.into();
    }
    is_sunlight(s)
}

/// Whether the photo has the look for full sun.
pub fn is_sunlight(s: &DevelopSettings) -> bool {
    s.profile.id == WARM_SUN
}

/// Warm & Rich Sunlight: Warm & Rich calms skin and oranges for the light of lamps, which leaves them pale, pink or in
/// patches in full sun. Here the tone curve keeps their colour, so next to nothing is left to do: robes a little less
/// red, skies a little lighter.
fn warm_sun(s: &DevelopSettings) -> Cow<'_, DevelopSettings> {
    let k = (s.profile.amount / 100.0).clamp(0.0, 2.0);
    if k == 0.0 {
        return Cow::Borrowed(s);
    }
    let mut e = s.clone();
    let add = |v: &mut f64, d: f64| *v = (*v + d * k).clamp(-100.0, 100.0);
    add(&mut e.mixer.red.hue, 15.0);
    add(&mut e.mixer.orange.hue, 20.0);
    add(&mut e.mixer.orange.lum, 5.0);
    add(&mut e.mixer.aqua.lum, 20.0);
    add(&mut e.mixer.blue.lum, 20.0);
    Cow::Owned(e)
}

/// Point Color samples that give robes and oranges their full colour in Warm & Rich, the strongest first; none in other
/// looks, or with no room for one. They come before the look's own and move saffron out of the range of its skin sample,
/// which would turn it a pale peach. Skin in warm light can have the very same colour, so whoever adds one has to see
/// that the faces in the photo stay as they are (Balance Photo does).
pub fn robe_samples(s: &DevelopSettings) -> Vec<PointColor> {
    let k = (s.profile.amount / 100.0).clamp(0.0, 1.0);
    if s.profile.id != WARM_RICH || k == 0.0 || s.point_colors.len() + LOOK_SAMPLES >= MAX_POINT_COLORS {
        return Vec::new();
    }
    let sample = |(sat, sat_range)| PointColor { sat_shift: sat * k, sat_range, hue_shift: ROBE.hue_shift * k, ..ROBE };
    [(35.0, 80.0), (35.0, 60.0), (35.0, 40.0), (28.0, 30.0), (20.0, 22.0)].map(sample).into()
}

/// The strongest of [`robe_samples`] for a photo without faces: it reaches into the shade of robes and oranges as well,
/// where skin in shade would turn orange too.
pub fn wide_robe_sample(p: PointColor) -> PointColor {
    PointColor { lum: 0.76, lum_range: 100.0, sat_shift: p.sat_shift * 50.0 / 35.0, ..p }
}

/// Point Color samples that give robes under white lamps, which take their colour away, the depth they have in daylight.
/// The strongest first; none where [`robe_samples`] has none. The last starts beyond the colour of any skin; the others
/// can take hold of a neck in shade, so whoever adds one has to see that it stays as it is.
pub fn lamp_robe_samples(s: &DevelopSettings) -> Vec<PointColor> {
    let k = (s.profile.amount / 100.0).clamp(0.0, 1.0);
    if robe_samples(s).is_empty() {
        return Vec::new();
    }
    [(0.17, 60.0), (0.17, 30.0), (0.19, 40.0)]
        .map(|(chroma, sat_range)| PointColor {
            chroma,
            sat_range,
            hue_shift: LAMP_ROBE.hue_shift * k,
            sat_shift: LAMP_ROBE.sat_shift * k,
            lum_shift: LAMP_ROBE.lum_shift * k,
            ..LAMP_ROBE
        })
        .into()
}

/// Whether `p` is one of [`robe_samples`] or [`lamp_robe_samples`], or a [`wide_robe_sample`].
pub fn is_robe_sample(p: &PointColor) -> bool {
    (p.chroma, p.hue, p.hue_range) == (ROBE.chroma, ROBE.hue, ROBE.hue_range) || (p.hue, p.hue_range) == (LAMP_ROBE.hue, LAMP_ROBE.hue_range)
}

/// A robe under white lamps: duller and darker than one in the sun.
const LAMP_ROBE: PointColor = PointColor {
    lum: 0.6,
    chroma: 0.17,
    hue: 52.0,
    hue_shift: 8.0,
    sat_shift: 45.0,
    lum_shift: 17.0,
    variance: 0.0,
    range: 50.0,
    hue_range: 45.0,
    sat_range: 60.0,
    lum_range: 100.0,
};

/// Saffron in the light, as it comes out of the camera. Centred on anything darker it takes hold of skin in shade, where
/// each grain of noise or stubble under a jaw then turns orange or not.
const ROBE: PointColor = PointColor {
    lum: 0.86,
    chroma: 0.155,
    hue: 62.0,
    hue_shift: 14.0,
    sat_shift: 0.0,
    lum_shift: 0.0,
    variance: 0.0,
    range: 50.0,
    hue_range: 55.0,
    sat_range: 0.0,
    lum_range: 60.0,
};

/// How many samples [`warm_rich`] adds.
const LOOK_SAMPLES: usize = 4;

/// Warm & Rich, for ceremonies: natural warm skin, saffron and gold that keep their colour in bright light, deep pink
/// fabric, dark blue night skies. Greys and whites stay as they are; only deep shadows take a little blue.
///
/// Like the other looks these are offsets on the user's settings, scaled by the amount. They were tuned by hand and
/// least squares to per-region colour averages (skin, saffron, gold, pink, sky…) of a photographer's own finished
/// pictures, recorded in a behaviour specification by a separate observer; no picture or table of them is part of it.
fn warm_rich(s: &DevelopSettings) -> Cow<'_, DevelopSettings> {
    let k = (s.profile.amount / 100.0).clamp(0.0, 2.0);
    if k == 0.0 {
        return Cow::Borrowed(s);
    }
    let mut e = s.clone();
    let add = |v: &mut f64, d: f64| *v = (*v + d * k).clamp(-100.0, 100.0);
    add(&mut e.light.contrast, -10.0);
    add(&mut e.curve.lights, 13.0);
    add(&mut e.curve.highlights, 4.0);
    let mix = |band: &mut Hsl, hue: f64, sat: f64, lum: f64| {
        add(&mut band.hue, hue);
        add(&mut band.sat, sat);
        add(&mut band.lum, lum);
    };
    mix(&mut e.mixer.red, 16.0, -15.0, 0.0);
    mix(&mut e.mixer.orange, 22.0, -8.0, -21.0);
    mix(&mut e.mixer.yellow, 13.0, -4.0, 4.0);
    mix(&mut e.mixer.green, 0.0, 6.0, 0.0);
    mix(&mut e.mixer.magenta, 0.0, 24.0, -36.0);
    add_wheel(&mut e.grading.shadows, 235.0, 8.0 * k);
    // (each a wide range: a narrow one splits a fabric, or a face and its neck, into patches)
    let points: [PointColor; LOOK_SAMPLES] = [
        SKIN,
        // bright saffron and gold: deeper, and towards yellow, not peach
        PointColor { lum: 0.84, chroma: 0.14, hue: 67.0, hue_shift: 11.0, sat_shift: 42.0, sat_range: 63.0, ..Default::default() },
        // pink fabric: deeper
        PointColor {
            lum: 0.74,
            chroma: 0.2,
            hue: 2.0,
            hue_shift: -11.0,
            sat_shift: 14.0,
            lum_shift: -14.0,
            hue_range: 80.0,
            sat_range: 100.0,
            lum_range: 100.0,
            ..Default::default()
        },
        // deep saffron: lighter and deeper
        PointColor {
            lum: 0.5,
            chroma: 0.1,
            hue: 64.0,
            hue_shift: -3.0,
            sat_shift: 33.0,
            lum_shift: 21.0,
            hue_range: 40.0,
            sat_range: 60.0,
            lum_range: 33.0,
            ..Default::default()
        },
    ];
    // the user's own samples come first and keep their numbers; past the limit the look goes without
    let room = MAX_POINT_COLORS.saturating_sub(e.point_colors.len());
    let own_skin = e.point_colors.iter().any(is_skin_sample);
    e.point_colors.extend(points.into_iter().filter(|p| !(own_skin && is_skin_sample(p))).take(room).map(|p| PointColor {
        hue_shift: p.hue_shift * k,
        sat_shift: p.sat_shift * k,
        lum_shift: p.lum_shift * k,
        ..p
    }));
    Cow::Owned(e)
}

/// Skin, fair to tanned: calmer, as far as the deepest. It comes before saffron, which would lift the brightest skin out of
/// this range and leave orange patches on a forehead, and ends before the hue of robes. (Its hue makes up for the turn
/// towards yellow the oranges take in [`warm_rich`].)
const SKIN: PointColor = PointColor {
    lum: 0.71,
    chroma: 0.05,
    hue: 44.0,
    hue_shift: -20.0,
    sat_shift: -36.0,
    lum_shift: 0.0,
    variance: 0.0,
    range: 50.0,
    hue_range: 40.0,
    sat_range: 100.0,
    lum_range: 76.0,
};

/// The look's skin with other shifts, to take its place in light it does not suit; none in other looks.
pub fn skin_sample(s: &DevelopSettings, [hue, sat, lum, variance]: [f64; 4]) -> Option<PointColor> {
    let k = (s.profile.amount / 100.0).clamp(0.0, 1.0);
    let sample = PointColor { hue_shift: hue * k, sat_shift: sat * k, lum_shift: lum * k, variance: variance * k, ..SKIN };
    ((s.profile.id == WARM_RICH || is_sunlight(s)) && k > 0.0).then_some(sample)
}

/// Whether `p` is a sample of the look's skin. One of the user's own takes the place of the look's: a second one on top
/// would part a face into patches.
pub fn is_skin_sample(p: &PointColor) -> bool {
    (p.lum, p.chroma, p.hue, p.hue_range) == (SKIN.lum, SKIN.chroma, SKIN.hue, SKIN.hue_range)
}

/// Adds a tint to a colour-grading wheel as a colour vector, so it combines with the user's.
fn add_wheel(w: &mut Wheel, hue: f64, sat: f64) {
    let at = |h: f64, s: f64| (s * h.to_radians().cos(), s * h.to_radians().sin());
    let ((ua, ub), (pa, pb)) = (at(w.hue, w.sat), at(hue, sat));
    let (a, b) = (ua + pa, ub + pb);
    w.sat = a.hypot(b).min(100.0);
    if w.sat > 1e-9 {
        w.hue = b.atan2(a).to_degrees().rem_euclid(360.0);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lightcraft_raster::Rgb32f;

    use super::*;
    use crate::{RenderRequest, SourceInfo, render};

    /// Hue (degrees) and chroma of a flat patch, on the colour wheel of its encoded values.
    fn patch(linear: [f32; 3], id: &str) -> (f64, f64) {
        let mut s = DevelopSettings::default();
        s.profile.id = id.into();
        patch_of(linear, &s)
    }

    fn patch_of(linear: [f32; 3], s: &DevelopSettings) -> (f64, f64) {
        let img = Arc::new(Rgb32f::from_fn(32, 32, |_, _| linear));
        let out = render(&img, &SourceInfo::default(), s, &RenderRequest::fit(32, 32)).image;
        let [r, g, b, _] = out.data[16 * 32 + 16].map(f64::from);
        let (x, y) = (r - (g + b) / 2.0, (g - b) * 3f64.sqrt() / 2.0);
        (y.atan2(x).to_degrees(), x.hypot(y))
    }

    #[test]
    fn warm_rich_warms_skin_without_saturating_it_and_deepens_pink() {
        let (skin, pink) = ([0.55, 0.36, 0.27], [0.75, 0.16, 0.36]);
        let (before, after) = (patch(skin, "lc.color"), patch(skin, WARM_RICH));
        assert!(after.0 > before.0, "towards yellow: {before:?} → {after:?}");
        assert!(after.1 < before.1 * 1.1, "never orange: {before:?} → {after:?}");
        let (before, after) = (patch(pink, "lc.color"), patch(pink, WARM_RICH));
        assert!(after.1 > before.1, "{before:?} → {after:?}");
    }

    #[test]
    fn warm_rich_keeps_a_bright_orange_orange() {
        let orange = |v: f32| patch([v, 0.42 * v, 0.06 * v], WARM_RICH);
        let mid = orange(0.55);
        for v in [0.9, 1.1, 1.3] {
            let bright = orange(v);
            assert!(bright.0 > mid.0 - 3.0, "{v}: towards yellow as it brightens, never pink: {mid:?} → {bright:?}");
            assert!(bright.1 > mid.1 * 0.7, "{v}: not pale: {mid:?} → {bright:?}");
        }
    }

    /// The sun on part of a robe lights it up without turning it pale or pink, and white cloth stays white.
    #[test]
    fn sunlight_keeps_a_robe_deep_and_white_cloth_white() {
        let robe = |v: f32, id: &str| patch([v, 0.33 * v, 0.06 * v], id);
        let shade = robe(0.3, WARM_SUN);
        for v in [0.8, 1.2, 2.0] {
            let lit = robe(v, WARM_SUN);
            assert!(lit.0 > shade.0 - 3.0, "{v}: never towards pink: {shade:?} → {lit:?}");
            assert!(lit.1 > robe(v, "lc.color").1, "{v}: more colour than the plain look leaves it: {lit:?}");
            assert!(patch([v; 3], WARM_SUN).1 < 4.0, "{v}: white stays white");
        }
    }

    /// The shaded folds and edges of a robe are redder than the rest of it.
    #[test]
    fn warm_rich_keeps_the_redder_folds_of_a_robe_orange() {
        let fold = |v: f32| patch([v, 0.16 * v, 0.06 * v], WARM_RICH);
        let mid = fold(0.55);
        for v in [1.0, 1.2] {
            let bright = fold(v);
            assert!(bright.0 > mid.0 - 3.0 && bright.1 > mid.1 * 0.8, "{v}: neither pink nor pale: {mid:?} → {bright:?}");
        }
    }

    /// A skin sample of the user's takes the place of the look's own, so skin keeps the colour it asks for.
    #[test]
    fn a_skin_sample_replaces_the_looks_own() {
        let mut s = DevelopSettings::default();
        s.profile.id = WARM_RICH.into();
        let skin = |s: &DevelopSettings| patch_of([0.55, 0.36, 0.27], s).1;
        let look = skin(&s);
        s.point_colors.extend(skin_sample(&s, [SKIN.hue_shift, SKIN.sat_shift, 0.0, 0.0]));
        assert!((skin(&s) - look).abs() < 0.5, "the look's own shifts change nothing");
        s.point_colors = skin_sample(&s, [SKIN.hue_shift, 0.0, 0.0, 0.0]).into_iter().collect();
        assert!(skin(&s) > look, "less calm, more colour");
    }

    /// A camera's own look bleaches bright colours. A robe in the sun comes through that orange, not pink;
    /// photos edited before process V15 stay as they were.
    #[test]
    fn warm_rich_keeps_a_robe_in_the_sun_orange() {
        let knots = std::array::from_fn(|i| {
            let x = 0.004 * 1.18f32.powi(i as i32);
            [x, 1.0 - (-2.0 * x).exp()]
        });
        let tone = crate::tone::CameraTone::new(knots).unwrap().with_chroma([1.3, 1.2, 1.1, 1.0, 0.9, 0.7, 0.5, 0.4]);
        let info = SourceInfo { raw: true, camera_tone: tone, ..Default::default() };
        let threads = |process: lightcraft_develop::Process| {
            let mut s = DevelopSettings { process: process.version(), ..Default::default() };
            s.profile.id = WARM_RICH.into();
            [0.02f32, 0.06, 0.1].map(|blue| {
                let img = Arc::new(Rgb32f::from_fn(32, 32, |_, _| [1.6, 0.5, 1.6 * blue]));
                let out = render(&img, &info, &s, &RenderRequest::fit(32, 32)).image;
                let [r, _, b, _] = out.data[16 * 32 + 16].map(f64::from);
                r - b
            })
        };
        let (old, new) = (threads(lightcraft_develop::Process::V14), threads(lightcraft_develop::Process::V15));
        assert!(new.iter().zip(&old).all(|(n, o)| n > o), "deeper: {old:?} → {new:?}");
    }

    #[test]
    fn robe_samples_give_bright_saffron_its_full_colour() {
        let look = DevelopSettings { profile: lightcraft_develop::Profile { id: WARM_RICH.into(), ..Default::default() }, ..Default::default() };
        let samples = robe_samples(&look);
        assert!(samples.iter().all(is_robe_sample) && !samples.is_empty());
        let saffron = [0.62, 0.28, 0.08];
        let plain = patch_of(saffron, &look);
        let mut last = f64::INFINITY;
        for p in samples {
            let robed = patch_of(saffron, &DevelopSettings { point_colors: vec![p], ..look.clone() });
            assert!(robed.1 > plain.1 && robed.1 <= last, "deeper, the strongest first: {plain:?} → {robed:?}");
            last = robed.1;
        }
        // the paler lit side of an orange keeps up with the rest of it, instead of staying pink
        let lit = |points| patch_of([0.7, 0.44, 0.26], &DevelopSettings { point_colors: points, ..look.clone() });
        let (before, after) = (lit(vec![]), lit(robe_samples(&look)[..1].to_vec()));
        assert!(after.1 > before.1 * 1.2, "{before:?} → {after:?}");
        assert!(robe_samples(&DevelopSettings::default()).is_empty(), "other looks have none");
    }

    /// A robe under white lamps is dull: its samples deepen it, and the last of them leaves skin alone.
    #[test]
    fn lamp_robe_samples_deepen_a_dull_robe_and_spare_skin() {
        let look = DevelopSettings { profile: lightcraft_develop::Profile { id: WARM_RICH.into(), ..Default::default() }, ..Default::default() };
        let samples = lamp_robe_samples(&look);
        let gain = |c, p: &PointColor| patch_of(c, &DevelopSettings { point_colors: vec![*p], ..look.clone() }).1 - patch_of(c, &look).1;
        let (robe, skin) = ([0.3, 0.09, 0.03], [0.4, 0.27, 0.2]);
        assert!(samples.iter().all(|p| is_robe_sample(p) && gain(robe, p) > 3.0));
        assert!(samples.last().is_some_and(|p| gain(skin, p).abs() < 1.0));
        assert!(lamp_robe_samples(&DevelopSettings::default()).is_empty(), "other looks have none");
    }

    /// The skin under a jaw is as deep as a pale robe. Were it in the robe samples' range, noise and stubble there would
    /// flip between skin and orange from one pixel to the next.
    #[test]
    fn robe_samples_leave_skin_in_shade_smooth() {
        let look = DevelopSettings { profile: lightcraft_develop::Profile { id: WARM_RICH.into(), ..Default::default() }, ..Default::default() };
        let robed = DevelopSettings { point_colors: robe_samples(&look)[..1].to_vec(), ..look.clone() };
        for v in [0.15, 0.2, 0.3] {
            for green in [0.42, 0.5] {
                // from pale to deep, a little at a time
                let shades = (0..=12u8).map(|i| [v, v * green, v * green * (0.85 - 0.06 * f32::from(i))]);
                let gains: Vec<f64> = shades.map(|skin| patch_of(skin, &robed).1 - patch_of(skin, &look).1).collect();
                assert!(gains.windows(2).all(|two| (two[1] - two[0]).abs() < 10.0), "{v} {green}: {gains:.0?}");
            }
        }
    }

    /// A cheek is redder and deeper than the forehead: calming one but not the other makes a face patchy.
    #[test]
    fn warm_rich_calms_all_of_a_face_alike() {
        let change = |skin: [f32; 3]| patch(skin, WARM_RICH).1 / patch(skin, "lc.color").1;
        for v in [0.3, 0.45, 0.75] {
            let (forehead, cheek) = (change([v, 0.62 * v, 0.43 * v]), change([v, 0.5 * v, 0.28 * v]));
            assert!(cheek < 1.0 && cheek / forehead < 1.12, "{v}: {forehead} {cheek}");
        }
    }

    /// Skin in warm light only gets paler as it brightens: a colour meant for robes that takes hold of its brightest
    /// parts leaves orange patches on a forehead.
    #[test]
    fn warm_rich_leaves_no_orange_patches_on_bright_skin() {
        for skin in [[1.0, 0.56, 0.35], [1.0, 0.54, 0.28], [1.0, 0.5, 0.24], [1.0, 0.46, 0.24]] {
            let shades: Vec<_> = (0..36).map(|i| patch(skin.map(|c| c * 0.35 * 1.05f32.powi(i)), WARM_RICH)).collect();
            for two in shades.windows(2) {
                assert!(two[1].1 < two[0].1 + 5.0, "{skin:?} jumps: {two:?}");
            }
        }
    }

    #[test]
    fn warm_rich_keeps_greys_and_whites_neutral() {
        for v in [0.2, 0.5, 0.85] {
            let c = patch([v; 3], WARM_RICH).1;
            assert!(c <= patch([v; 3], "lc.color").1 + 1.5, "{v}: {c}");
        }
    }

    #[test]
    fn warm_rich_scales_with_its_amount_and_leaves_room_for_the_users_samples() {
        let mut s = DevelopSettings::default();
        assert!(matches!(effective(&s), Cow::Borrowed(_)), "photos without it render as they did");
        s.profile.id = WARM_RICH.into();
        s.point_colors = vec![PointColor { hue: 200.0, hue_shift: 10.0, ..Default::default() }; MAX_POINT_COLORS - 1];
        let full = effective(&s).into_owned();
        assert_eq!(full.point_colors.len(), MAX_POINT_COLORS);
        assert_eq!(full.point_colors[..s.point_colors.len()], s.point_colors[..]);
        s.profile.amount = 50.0;
        let half = effective(&s).into_owned();
        assert!(half.mixer.magenta.lum < 0.0 && half.mixer.magenta.lum > full.mixer.magenta.lum);
        s.profile.amount = 0.0;
        assert!(matches!(effective(&s), Cow::Borrowed(_)));
    }
}
