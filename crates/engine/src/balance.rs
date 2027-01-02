//! Balance Photo (`develop.balance`): gives each photo its own exposure and white balance on top of the look it has,
//! so a whole job edited with one preset comes out even. A preset carries one job's numbers; the light differs from
//! frame to frame. Only Exposure and the white balance change; Highlights and Whites come down where there is glare,
//! and a night sky stays black.
//!
//! The rendered picture is what is measured, at thumbnail size: the settings move until its mean brightness, the
//! colour of its bright near-neutral pixels and its nearly white part are where they belong. When the face detector is
//! installed, portraits end brighter than other frames, and a dark face raises the frame further. A photo that is there already is left alone.
//!
//! In the Warm & Rich look the photo also gets a Point Color sample that gives robes and oranges their full colour. The
//! look alone keeps them pale, as their colour is also that of skin in warm light. The sample is only as strong as the
//! faces found in the photo allow, and without the face detector there is none. In full sun
//! the photo gets the look's sunlight version instead, which needs no samples; between the two, more Orange Saturation.

use std::sync::Arc;

use lightcraft_catalog::{Op, PhotoId};
use lightcraft_develop::{DevelopSettings, PointColor, Treatment, WbMode};
use lightcraft_faces::yunet::{Detector, Options};
use lightcraft_pipeline::{RenderRequest, profiles};
use lightcraft_raster::Rgba8;

use crate::cmd::face_detect::detector;
use crate::media::{RenderJob, SourceRef};
use crate::{Result, Session};

/// The undo step's name.
pub const LABEL: &str = "Balance Photo";

/// Long edge of the renders measured.
const EDGE: usize = 256;
/// Renders with a new exposure at most, each time it is balanced.
const ROUNDS: usize = 16;
/// Tries at the white balance, and turns of brightness then white balance, at most.
const WHITE_ROUNDS: usize = 4;
const PASSES: usize = 4;
/// How far from its target a measure may stay: about four 8-bit levels.
const TOLERANCE: f64 = 0.015;
/// The same for the mean brightness, whose target tells scenes apart by less than that.
const MEAN_TOLERANCE: f64 = 0.006;
/// A pixel darker than this (luminance, sRGB 0–1) is near black.
const NEAR_BLACK: f64 = 0.06;
/// A frame with more near black than this in its unedited look is a night frame. (Black clothes in a day frame stay
/// below it.)
const NIGHT: f64 = 0.25;
/// How bright a balanced night frame is with no black in it, how much darker with nothing else, and the least. The sky
/// stays black, so the more there is of it the darker the frame.
const NIGHT_MEAN: (f64, f64, f64) = (0.52, 0.5, 0.12);
/// By the light of lamps a frame whose darkest tenth is below the first of these in its unedited look is a night frame as
/// well, however little black there is in it; above the second it is not.
const NIGHT_SKY: (f64, f64) = (0.018, 0.03);
/// Anywhere but in the sun a frame this dark (mean brightness) was shot to be: flames in the dark. It ends brighter by this much only, and with
/// nothing white in it it keeps the light as shot. Above the second it is like any other.
const FLAMES: (f64, f64) = (0.15, 0.2);
const FLAMES_LIFT: f64 = 0.06;
/// A frame with less near black than this is a day frame; between the two it is some of each.
const DAY: f64 = 0.2;
/// How bright a balanced day frame is with nothing white in it (gold, wood, offerings), and how much brighter one with
/// `WHITE_FULL` of it white is: white cloth, walls and sky are to look white, not grey.
const CALM: f64 = 0.6;
const WHITE_KEEP: f64 = 0.06;
const WHITE_FULL: f64 = 0.55;
/// How bright most scenes are as shot, how much of a scene's difference from that a balanced photo keeps, and the most
/// it may differ: a frame far too dark is still brought up.
const SCENE: f64 = 0.45;
const SCENE_KEEP: f64 = 0.5;
const SCENE_REACH: (f64, f64) = (-0.08, 0.08);
/// How much brighter a portrait is than other frames, and how wide a face is (of the frame) in a frame that is none
/// yet and in one that is.
const PORTRAIT: f64 = 0.01;
const PORTRAIT_WIDTH: (f64, f64) = (0.08, 0.16);
/// How bright a face should be, how much of what it lacks moves the whole frame, and the most it may move it by.
const FACE: f64 = 0.65;
const FACE_PULL: f64 = 0.15;
const FACE_REACH: (f64, f64) = (-0.08, 0.12);
/// Flash and sun fall on the face itself: there it says more about the exposure than the frame does. How much of what it
/// lacks moves the frame, the most it may, and how bright a face in the sun should be: it keeps its shade.
const FACE_LIT_PULL: f64 = 0.45;
const FACE_LIT_REACH: (f64, f64) = (-0.2, 0.2);
const FACE_SUN: f64 = 0.56;
/// The same for a face that flash has lit more than enough: brightening the frame any further only bleaches what is behind.
const FACE_FILLED_PULL: f64 = 1.2;
/// Long edge of the render faces are looked for in, and how wide a face must be (of the frame) to count.
const FACE_EDGE: usize = 640;
const FACE_MIN: f32 = 0.04;
/// A pixel lighter than this in the unedited look is glare: nearly white before anything brightens it.
const GLARE: f64 = 0.8;
/// The part of the frame that may be.
const GLARE_MAX: f64 = 0.045;
/// Where Highlights and Whites go (at least) for a frame with more. (Much lower turns white cloth grey.)
const GLARE_LIGHT: (f64, f64) = (-50.0, -20.0);
/// A pixel with a channel above this is blown.
const BLOWN: f64 = 0.985;
/// The part of the frame a brighter exposure may blow: a white sky keeps its clouds, a bright shirt its folds.
const BLOWN_MAX: f64 = 0.18;
/// The same behind a face, which comes first: some more of the wall behind a person may go white.
const BLOWN_BEHIND: f64 = 0.25;
/// Red minus blue, and green against both, of bright neutral pixels: a slightly cool, clean white with a trace of pink.
/// (With green level with the other two, skin turns yellow.)
const NEUTRAL: (f64, f64) = (-0.055, -0.02);
/// How bright a neutral pixel is at least, and the most its channels may differ: white cloth, walls and windows, not
/// cream, pale flowers or skin.
const NEUTRAL_LIGHT: f64 = 0.6;
const NEUTRAL_SPREAD: f64 = 0.1;
/// The same for a clean white seen in the first of the cooler lights of `WHITE_AT`.
const WHITE_SPREAD: f64 = 0.13;
/// The part of the frame such pixels must cover to say anything about the light.
const NEUTRAL_MIN: f64 = 0.03;
/// Where the tint ends when neutrals set it. Lamps and daylight lie near the same line; a tint far off it comes from
/// coloured things (gold makes whites yellow-green), not from the light.
const LIGHT_TINT: (f64, f64) = (-3.0, 2.0);
/// Unless the camera read a tint further off than this: that is a lamp of its own colour, and the tint ends near it.
const LAMP_TINT: f64 = 12.0;
/// And the more of the frame is white, the more its own tint counts: from this part on, up to wholly at the second. (But
/// towards magenta, which shows on white cloth and skin first, no further than half the magenta the camera itself gave.)
const TINT_WHITE: (f64, f64) = (0.3, 0.6);
/// Cameras leave a scene much of its light's warmth, which turns blues to lavender and greys to mauve. A photo ends about
/// this much (mired) cooler than as shot, but never cooler than makes its whites clean: half way between the two.
const COOLER: f64 = 65.0;
/// Where the exposure tells how bright the light was, that says how much of its warmth a camera leaves: next to none in
/// sun, most under lamps. The light values (EV at ISO 100) of lamps and of sun, how much cooler (mired) a photo then ends
/// in each, and how much the whites have a say.
const LAMPS_TO_SUN: (f64, f64) = (5.5, 10.5);
const COOLER_LAMPS: f64 = 75.0;
const COOLER_SUN: f64 = 17.0;
const WHITES_SAY: f64 = 0.25;
/// Lamps are not all warm. Whites that are clean less than this much cooler (mired) than as shot were lit by white ones,
/// and each mired short of it takes this many off.
const WARM_LAMPS: f64 = 60.0;
const WHITE_LAMPS: f64 = 3.0;
/// White light takes the red out of robes: in the look for ceremonies orange has at least this Saturation there, this much
/// less by warm lamps, and at most this Hue.
const WHITE_ORANGE: (f64, f64, f64) = (8.0, 28.0, -10.0);
/// How white the lamps must be for robes to need a sample of their own as well.
const WHITE_ENOUGH: f64 = 0.15;
/// Flash by day, when the exposure leaves the light around at least this bright (EV at ISO 100), fills shade with a light
/// of its own, which the camera gets right: how much cooler (mired) than as shot the photo ends, how much brighter, and the
/// part of the frame that may end blown, as the sky behind does.
const FILL_LIGHT: f64 = 8.0;
const FILL_COOLER: f64 = 10.0;
const FILL_BRIGHTER: f64 = 0.03;
const BLOWN_BY_FILL: f64 = 0.45;
/// At most these Highlights and Whites there, so that what is behind keeps some of its colour.
const FILL_TONES: (f64, f64) = (-100.0, -45.0);
/// Presets calm orange for skin under lamps. In sun, skin has no orange to spare and robes look faded: there the look for
/// ceremonies has at least this Orange Saturation, and this much less by the light of lamps.
const SUN_ORANGE: f64 = 14.0;
const LAMP_ORANGE: f64 = 80.0;
/// With more sun the look also turns yellow cloth green. The most orange Luminance and yellow Hue may be there.
const SUN_ORANGE_LUM: f64 = 0.0;
const LAMP_ORANGE_LUM: f64 = 10.0;
const SUN_YELLOW: f64 = -15.0;
/// In full sun the look gives way to its sunlight one. Highlights (at most), Shadows, Whites, Blacks and the most
/// Vibrance there: what the sun is on keeps its colour, and shade its depth.
const SUN_LIGHT: [f64; 4] = [-100.0, 45.0, -45.0, -28.0];
const SUN_VIBRANCE: f64 = 28.0;
/// Haze and stray light leave some of those photos without shade. The luminance a hundredth of the pixels are below from
/// which shade is pulled down, and where it is in full, and the Shadows and Whites then.
const FLOATS: (f64, f64) = (0.065, 0.19);
const DEEP_LIGHT: (f64, f64) = (-50.0, -25.0);
/// A frame with this much near black in its unedited look has something black in the haze: it shows sooner, and Blacks
/// bring it back. (Without, they would only redden robes.)
const VEILED: f64 = 0.1;
const VEILED_FLOATS: (f64, f64) = (0.04, 0.09);
const VEILED_BLACKS: f64 = -68.0;
/// Skin comes out of that look too orange: the Saturation of a Point Color sample that calms it (more, or a range that ends
/// before robes, parts a face into patches), and the orange Saturation that gives robes back what it takes from them.
const SUN_SKIN: f64 = -25.0;
const SUN_ROBES: f64 = -12.0;
/// In front of a dark hall the exposure takes more of the colour: Shadows there, the least orange Saturation, the most
/// orange Luminance, and the most red, orange and yellow Hue.
const DARK_HALL_SHADOWS: f64 = 65.0;
const DARK_HALL_ORANGE: (f64, f64) = (35.0, -25.0);
const DARK_HALL_HUES: [f64; 3] = [-15.0, -40.0, -30.0];
/// How much greener than its whites say a photo in the sun ends: their trace of pink shows on shirts there.
const SUN_TINT: f64 = -4.0;
/// Black behind people in the sun is a dark hall, not a night sky: how bright the frame ends (like `NIGHT_MEAN`), and
/// Highlights and Shadows hold what the sun is on and what it is not.
const DARK_HALL: (f64, f64, f64) = (0.61, 0.65, 0.31);
const DARK_HALL_LIGHT: (f64, f64) = (-100.0, 100.0);
/// How much (mired) of the light's warmth the whites keep at least.
const WARMTH: f64 = 2.0;
/// How much cooler than as shot (mired) whites are looked for. Under the light as shot real white is cream and bluish
/// things look white. A hall of gold fools the camera further: where nothing is white yet, cooler still.
const WHITE_AT: [f64; 4] = [30.0, 60.0, 90.0, 0.0];
/// A white balance this close (mired, tint) to where it belongs stays.
const WB_TOLERANCE: (f64, f64) = (3.0, 1.5);
/// The furthest from the as-shot white balance a photo is taken (mired, tint).
const WB_REACH: (f64, f64) = (120.0, 20.0);
/// How sure the detector must be of a face that holds the robes' colour back: less sure ones are often folds of a robe.
const FACE_SURE: f32 = 0.7;
/// How much more colourful (brightest minus darkest channel) a pixel must get for robes' colour to show there, and the part
/// of a face where it may: more shows as orange patches, most often on a cheek the sun is on.
const FACE_COLOUR: f64 = 0.05;
const FACE_STAIN: f64 = 0.01;
/// Skin is less colourful than this (brightest minus darkest channel), a robe beside a neck more.
const NECK_COLOUR: f64 = 0.4;
/// A robe or an orange has folds or a shaded side this colourful in the plain look, skin hardly any. They must cover this
/// part of the frame, and this part of what the robe sample changes: else it would only colour hands and arms.
const ROBE_COLOUR: f64 = 0.65;
const ROBE_MIN: f64 = 0.03;
const ROBE_SHARE: f64 = 0.1;
/// The exposure stays within this many stops of none.
const EV_REACH: f64 = 3.0;

/// What the picture on screen looks like, in sRGB values 0–1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measure {
    /// Mean luminance.
    pub mean: f64,
    /// The luminance a tenth of the pixels are below, and a hundredth.
    pub p10: f64,
    pub p1: f64,
    /// The fraction of near-black pixels.
    pub black: f64,
    /// The fraction of blown pixels, and of nearly white ones.
    pub blown: f64,
    pub glare: f64,
    /// The fraction of bright near-neutral pixels, and their mean red − blue and green − (red + blue) / 2.
    pub neutral: f64,
    pub red_blue: f64,
    pub green: f64,
}

/// Luminance of an sRGB pixel, on its encoded values.
fn luminance(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn rgb(p: &[u8; 4]) -> [f64; 3] {
    [p[0], p[1], p[2]].map(|v| f64::from(v) / 255.0)
}

fn brightest(c: [f64; 3]) -> f64 {
    c[0].max(c[1]).max(c[2])
}

fn colourful(c: [f64; 3]) -> f64 {
    brightest(c) - c[0].min(c[1]).min(c[2])
}

/// Whether the colour robes gain from `plain` to `robed` (the same picture) goes to robes, or oranges, and not to skin.
fn robes_gain(plain: &Rgba8, robed: &Rgba8) -> bool {
    let (mut deep, mut changed, mut changed_deep) = (0.0, 0.0, 0.0);
    for (a, b) in plain.data.iter().zip(&robed.data) {
        let (a, b) = (rgb(a), rgb(b));
        let (c, green) = (colourful(a), a[1] - a[2]);
        let is_deep = c > ROBE_COLOUR && a[0] > a[1] && green > 0.27 * c && green < 0.75 * c;
        deep += f64::from(u8::from(is_deep));
        if colourful(b) - c > FACE_COLOUR {
            changed += 1.0;
            changed_deep += f64::from(u8::from(is_deep));
        }
    }
    changed > 0.0 && deep >= ROBE_MIN * plain.data.len() as f64 && changed_deep >= ROBE_SHARE * changed
}

/// (a blown pixel is white whatever the light was)
fn is_neutral(c: [f64; 3]) -> bool {
    is_nearly_neutral(c, NEUTRAL_SPREAD)
}

/// Whether it is a bright pixel whose channels differ by less than `spread`.
fn is_nearly_neutral(c: [f64; 3], spread: f64) -> bool {
    luminance(c) > NEUTRAL_LIGHT && brightest(c) <= BLOWN && colourful(c) < spread
}

impl Measure {
    pub fn of(img: &Rgba8) -> Measure {
        Self::with_neutrals(img, |_, c| is_neutral(c))
    }

    /// Measured with the neutral pixels chosen by `neutral` (index, colour).
    fn with_neutrals(img: &Rgba8, neutral: impl Fn(usize, [f64; 3]) -> bool) -> Measure {
        if img.data.is_empty() {
            return Measure::default();
        }
        let n = img.data.len() as f64;
        let (mut sum, mut black, mut blown, mut glare, mut count, mut acc) = (0.0, 0.0, 0.0, 0.0, 0.0, [0.0; 3]);
        let mut lum = Vec::with_capacity(img.data.len());
        for (i, p) in img.data.iter().enumerate() {
            let c = rgb(p);
            let l = luminance(c);
            sum += l;
            black += f64::from(u8::from(l < NEAR_BLACK));
            blown += f64::from(u8::from(brightest(c) > BLOWN));
            glare += f64::from(u8::from(l > GLARE));
            lum.push(l);
            if neutral(i, c) {
                count += 1.0;
                for (a, v) in acc.iter_mut().zip(c) {
                    *a += v;
                }
            }
        }
        lum.sort_unstable_by(f64::total_cmp);
        let below = |share: usize| lum.get(lum.len() / share).copied().unwrap_or(0.0);
        let [r, g, b] = acc.map(|a| if count > 0.0 { a / count } else { 0.0 });
        Measure {
            mean: sum / n,
            p10: below(10),
            p1: below(100),
            black: black / n,
            blown: blown / n,
            glare: glare / n,
            neutral: count / n,
            red_blue: r - b,
            green: g - (r + b) / 2.0,
        }
    }

    /// The mean brightness a frame whose unedited look measures this should have. By day the more white there is in it
    /// the brighter, and a scene shot darker than others stays somewhat darker; a frame of mostly dark sky stays darker
    /// than one lit all over, but by flash or in the sun neither counts. It depends on the unedited look alone, so balancing twice changes nothing.
    /// (`face`: the width of the largest face in it, as a fraction of the frame; `light`: as [`light_value`] tells it.)
    fn target_mean(&self, face: f64, light: Option<f64>, fill: bool) -> f64 {
        let sun = in_full_sun(light);
        let by = |v: f64, (from, full): (f64, f64)| ((v - from) / (full - from)).clamp(0.0, 1.0);
        let without = |(most, black, least): (f64, f64, f64)| (most - black * self.black).max(least);
        let portrait = PORTRAIT * ((face - PORTRAIT_WIDTH.0) / (PORTRAIT_WIDTH.1 - PORTRAIT_WIDTH.0)).clamp(0.0, 1.0);
        let day = portrait
            + CALM
            + WHITE_KEEP * (self.neutral / WHITE_FULL).min(1.0);
        if fill {
            return day + FILL_BRIGHTER;
        }
        let day = day + (SCENE_KEEP * (self.mean - SCENE)).clamp(if sun { 0.0 } else { SCENE_REACH.0 }, SCENE_REACH.1);
        let dark = by(self.black, (DAY, NIGHT));
        if sun {
            return day + (without(DARK_HALL) - day) * dark;
        }
        let sky = by(self.p10, (NIGHT_SKY.1, NIGHT_SKY.0)) * in_lamps(light);
        let lit = day + (without(NIGHT_MEAN) - day) * dark.max(sky);
        lit + (lit.min(self.mean + FLAMES_LIFT) - lit) * self.flames(light)
    }

    /// How much the frame is one of flames in the dark. (Exposed for the flames, it seems lit by more than lamps.)
    fn flames(&self, light: Option<f64>) -> f64 {
        match light {
            Some(light) if light < LAMPS_TO_SUN.1 => ((FLAMES.1 - self.mean) / (FLAMES.1 - FLAMES.0)).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    fn neutral_off(&self) -> bool {
        self.neutral >= NEUTRAL_MIN && ((self.red_blue - NEUTRAL.0).abs() > TOLERANCE || (self.green - NEUTRAL.1).abs() > TOLERANCE)
    }
}

/// One photo to balance, detached from the session: [`Self::run`] works on any thread.
pub struct Input {
    pub id: PhotoId,
    /// The settings it was read with.
    pub settings: Arc<DevelopSettings>,
    unedited: DevelopSettings,
    job: RenderJob,
    /// How bright the light was (EV at ISO 100), when the exposure tells.
    light: Option<f64>,
    /// Finds the faces, when the user has downloaded it.
    detector: Option<Arc<Detector>>,
    /// The largest face, as fractions of the picture.
    face: Option<[f32; 4]>,
    /// Whether it was taken with flash by day.
    fill: bool,
    /// How white the lamps or flash that lit it are, as far as its whites have told.
    white_light: f64,
    /// The faces it is sure of, when it looked.
    faces: Option<Vec<[f32; 4]>>,
}

/// How bright the light was (EV at ISO 100) that `meta`'s exposure was right for. Unknown with flash, which is a light of its own.
fn light_value(meta: &lightcraft_catalog::Meta) -> Option<f64> {
    light_around(meta).filter(|_| meta.flash != Some(true))
}

/// The same with flash or without: what the exposure leaves for the light around.
fn light_around(meta: &lightcraft_catalog::Meta) -> Option<f64> {
    let (n, t, iso) = (f64::from(meta.aperture?), meta.shutter_seconds()?, f64::from(meta.iso?));
    Some((n * n / t * 100.0 / iso).log2()).filter(|v| v.is_finite())
}

/// How much of light this bright (EV at ISO 100) is sun: from 0, lamps, to 1.
fn sun_in(light: f64) -> f64 {
    ((light - LAMPS_TO_SUN.0) / (LAMPS_TO_SUN.1 - LAMPS_TO_SUN.0)).clamp(0.0, 1.0)
}

/// Pulls down the shade of a photo in the sunlight look by how far its darkest tones, `dark`, float.
fn deepen_shade(s: &mut DevelopSettings, dark: f64, veiled: bool) {
    let (from, full) = if veiled { VEILED_FLOATS } else { FLOATS };
    let by = ((dark - from) / (full - from)).clamp(0.0, 1.0);
    let towards = |v: &mut f64, to: f64| *v = (*v + (to - *v) * by).round();
    towards(&mut s.light.shadows, DEEP_LIGHT.0);
    towards(&mut s.light.whites, DEEP_LIGHT.1);
    if veiled {
        towards(&mut s.light.blacks, VEILED_BLACKS);
    }
}

/// Whether Balance Photo added this sample.
fn is_ours(p: &PointColor) -> bool {
    profiles::is_robe_sample(p) || profiles::is_skin_sample(p)
}

/// Whether the exposure says it was taken in full sun.
fn in_full_sun(light: Option<f64>) -> bool {
    light.is_some_and(|light| light >= LAMPS_TO_SUN.1)
}

/// How much of a photo's light is known to be lamps': none where its exposure tells nothing.
fn in_lamps(light: Option<f64>) -> f64 {
    light.map_or(0.0, |light| 1.0 - sun_in(light))
}

/// How much cooler than as shot (mired) a photo taken in light this bright ends.
fn cooler_in(light: f64) -> f64 {
    COOLER_LAMPS + (COOLER_SUN - COOLER_LAMPS) * sun_in(light)
}

/// The brightness of the middle of a face (`face` is x0, y0, x1, y1 as fractions of the picture), without hair and
/// what is around it.
fn face_brightness(img: &Rgba8, face: [f32; 4]) -> Option<f64> {
    let mut lum: Vec<f64> = pixels_of_face(img, face, 0.3, 0.25).map(luminance).collect();
    lum.sort_unstable_by(f64::total_cmp);
    lum.get(lum.len() / 2).copied()
}

/// Whether `robed` colours more than a speck of the face in `plain` (the same picture), from cheek to cheek.
fn stains_face(plain: &Rgba8, robed: &Rgba8, face: [f32; 4]) -> bool {
    let of = |img| pixels_of_face(img, face, 0.1, 0.1).map(colourful);
    let (mut all, mut stained) = (0.0, 0.0);
    for (a, b) in of(plain).zip(of(robed)) {
        all += 1.0;
        stained += f64::from(u8::from(b - a > FACE_COLOUR));
    }
    stained > FACE_STAIN * all
}

/// The same for the face and the neck below it, down to the collarbones; a robe there, which is deep already, doesn't count.
fn stains_neck(plain: &Rgba8, robed: &Rgba8, face: [f32; 4]) -> bool {
    let of = |img| pixels_within(img, face, 0.1..1.5, -0.1).map(colourful);
    let (mut all, mut stained) = (0.0, 0.0);
    for (a, b) in of(plain).zip(of(robed)).filter(|(a, _)| *a < NECK_COLOUR) {
        all += 1.0;
        stained += f64::from(u8::from(b - a > FACE_COLOUR));
    }
    stained > FACE_STAIN * all
}

/// The pixels there from `top` of its height down to the mouth, without `side` of its width on either side.
fn pixels_of_face(img: &Rgba8, face: [f32; 4], top: f32, side: f32) -> impl Iterator<Item = [f64; 3]> {
    pixels_within(img, face, top..0.75, side)
}

/// The pixels in `rows` of a face's height, without `side` of its width on either side.
fn pixels_within(img: &Rgba8, [x0, y0, x1, y1]: [f32; 4], rows: std::ops::Range<f32>, side: f32) -> impl Iterator<Item = [f64; 3]> {
    let span = |a: f32, b: f32, lo: f32, hi: f32, n: usize| {
        let at = |f: f32| (((a + (b - a) * f) * n as f32).max(0.0) as usize).min(n);
        at(lo)..(at(hi) + 1).min(n)
    };
    let columns = span(x0, x1, side, 1.0 - side, img.width);
    span(y0, y1, rows.start, rows.end, img.height)
        .filter_map(move |y| img.data.get(y * img.width + columns.start..y * img.width + columns.end))
        .flatten()
        .map(rgb)
}

/// The white balance as shot, and how far from it the picture may go.
struct Wb {
    info: lightcraft_pipeline::SourceInfo,
    mired: (f64, f64),
    tint: (f64, f64),
    /// Where the light's tint can be.
    light: (f64, f64),
}

impl Wb {
    fn new(info: lightcraft_pipeline::SourceInfo) -> Wb {
        let shot = 1e6 / info.as_shot_temp.max(1.0);
        let around = |v: f64, r: f64| (v - r, v + r);
        let tint = info.as_shot_tint;
        let light = (LIGHT_TINT.0.min(tint + LAMP_TINT), LIGHT_TINT.1.max(tint - LAMP_TINT));
        Wb { mired: around(shot, WB_REACH.0), tint: around(tint, WB_REACH.1), light, info }
    }

    fn get(&self, s: &DevelopSettings) -> (f64, f64) {
        let (temp, tint) = lightcraft_pipeline::auto::current_wb(&self.info, s);
        (1e6 / temp.max(1.0), tint)
    }

    fn set(&self, s: &mut DevelopSettings, mired: f64, tint: f64) {
        lightcraft_pipeline::local::normalize_wb(s, &self.info);
        s.wb.mode = WbMode::Custom;
        s.wb.temp = (1e5 / mired.clamp(self.mired.0, self.mired.1)).round().clamp(200.0, 5000.0) * 10.0;
        s.wb.tint = tint.clamp(self.tint.0, self.tint.1).round().clamp(-150.0, 150.0);
    }
}

impl Input {
    pub fn new(s: &mut Session, id: PhotoId) -> Option<Input> {
        let settings = s.develop_of(id)?;
        Self::with(s, id, settings)
    }

    /// The photo as `settings` develop it, which it need not have yet.
    pub fn with(s: &mut Session, id: PhotoId, settings: Arc<DevelopSettings>) -> Option<Input> {
        let photo = s.catalog.photo(id).filter(|p| !p.is_video())?.clone();
        // (the samples an earlier balance added are judged anew)
        let mut settings = settings;
        if settings.point_colors.iter().any(is_ours) {
            Arc::make_mut(&mut settings).point_colors.retain(|p| !is_ours(p));
        }
        let mut job = s.variant_job(id, &settings, EDGE)?;
        job.cache = None;
        let light = light_value(&photo.meta);
        let fill = photo.meta.flash == Some(true) && light_around(&photo.meta).is_some_and(|light| light >= FILL_LIGHT);
        let white_light = f64::from(u8::from(fill));
        Some(Input { id, unedited: s.before_settings(&photo), settings, job, light, fill, white_light, detector: detector(s).ok(), face: None, faces: None })
    }

    /// Renders `s` with its long edge `edge`.
    fn render_at(&mut self, s: &DevelopSettings, edge: usize) -> std::result::Result<Rgba8, String> {
        let request = std::mem::replace(&mut self.job.request, RenderRequest { apply_crop: true, ..RenderRequest::fit(edge, edge) });
        let img = self.render(s);
        self.job.request = request;
        img
    }

    fn render(&mut self, s: &DevelopSettings) -> std::result::Result<Rgba8, String> {
        let mut job = self.job.clone();
        job.settings = Arc::new(s.clone());
        let r = job.run();
        if let Some(source) = r.loaded {
            self.job.source = SourceRef::Loaded(Box::new(source));
        }
        r.rendered.map(|r| r.image)
    }

    /// The largest face in the photo. (Looked for in the unedited look, so balancing twice changes nothing.)
    fn find_face(&mut self) -> Option<[f32; 4]> {
        let detector = self.detector.take()?;
        let unedited = self.unedited.clone();
        let img = self.render_at(&unedited, FACE_EDGE).ok()?;
        let rgb: Vec<u8> = img.data.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let faces = detector.detect(&rgb, img.width, img.height, &Options::default()).ok()?;
        let wide = |f: &[f32; 4]| f[2] - f[0];
        self.faces = Some(faces.iter().filter(|f| f.score >= FACE_SURE).map(|f| [f.x0, f.y0, f.x1, f.y1]).collect());
        faces.iter().map(|f| [f.x0, f.y0, f.x1, f.y1]).filter(|f| wide(f) >= FACE_MIN).max_by(|a, b| wide(a).total_cmp(&wide(b)))
    }

    /// The photo's settings balanced (its own when it needs nothing). An error: it can't be read or rendered.
    pub fn run(mut self) -> std::result::Result<DevelopSettings, String> {
        let mut s = (*self.settings).clone();
        let mut img = self.render(&s)?;
        let unedited = self.unedited.clone();
        let base = Measure::of(&self.render(&unedited)?);
        if self.face.is_none() {
            self.face = self.find_face();
        }
        if base.glare > GLARE_MAX {
            let l = &mut s.light;
            (l.highlights, l.whites) = (l.highlights.min(GLARE_LIGHT.0), l.whites.min(GLARE_LIGHT.1));
            img = self.render(&s)?;
        }
        let info = match &self.job.source {
            SourceRef::Loaded(l) => l.info_or(self.job.info.clone()),
            _ => self.job.info.clone(),
        };
        if self.dark_hall(&base) {
            let l = &mut s.light;
            (l.highlights, l.shadows) = (l.highlights.min(DARK_HALL_LIGHT.0), l.shadows.max(DARK_HALL_LIGHT.1));
            img = self.render(&s)?;
        }
        if self.fill {
            let l = &mut s.light;
            (l.highlights, l.whites) = (l.highlights.min(FILL_TONES.0), l.whites.min(FILL_TONES.1));
            img = self.render(&s)?;
        }
        let sun = self.light.map_or(0.0, sun_in);
        if sun >= 1.0 && profiles::use_sunlight(&mut s) {
            // (set, not capped: the shade pulled down by an earlier balance is measured afresh)
            let l = &mut s.light;
            l.highlights = l.highlights.min(SUN_LIGHT[0]);
            [l.shadows, l.whites, l.blacks] = [SUN_LIGHT[1], SUN_LIGHT[2], SUN_LIGHT[3]];
            s.color.vibrance = s.color.vibrance.min(SUN_VIBRANCE);
            s.mixer.orange.sat = s.mixer.orange.sat.max(SUN_ROBES);
            s.point_colors.extend(profiles::skin_sample(&s, [0.0, SUN_SKIN, 0.0, 0.0]));
            if self.dark_hall(&base) {
                s.light.shadows = DARK_HALL_SHADOWS;
                let m = &mut s.mixer;
                m.orange.sat = m.orange.sat.max(DARK_HALL_ORANGE.0);
                m.orange.lum = m.orange.lum.min(DARK_HALL_ORANGE.1);
                for (v, most) in [&mut m.red.hue, &mut m.orange.hue, &mut m.yellow.hue].into_iter().zip(DARK_HALL_HUES) {
                    *v = v.min(most);
                }
            }
            img = self.render(&s)?;
        } else if sun > 0.0 && !profiles::robe_samples(&s).is_empty() {
            let m = &mut s.mixer;
            m.orange.sat = m.orange.sat.max((SUN_ORANGE - LAMP_ORANGE * (1.0 - sun)).round());
            m.orange.lum = m.orange.lum.min((LAMP_ORANGE_LUM + (SUN_ORANGE_LUM - LAMP_ORANGE_LUM) * sun).round());
            m.yellow.hue = m.yellow.hue.min((SUN_YELLOW * sun).round());
            img = self.render(&s)?;
        }
        let wb = (s.treatment == Treatment::Color).then(|| Wb::new(info));
        // brightness decides which pixels are bright neutrals, and the white balance moves the brightness a little
        for _ in 0..PASSES {
            let before = s.clone();
            self.balance_tone(&mut s, &mut img, &base)?;
            if let Some(wb) = &wb {
                self.balance_white(&mut s, wb, &mut img, &base)?;
            }
            if self.white_light > 0.0 && !profiles::robe_samples(&s).is_empty() {
                let (orange, (sat, less, hue)) = (&mut s.mixer.orange, WHITE_ORANGE);
                orange.sat = orange.sat.max((sat - less * (1.0 - self.white_light)).round());
                orange.hue = orange.hue.min((hue * self.white_light).round());
                img = self.render(&s)?;
            }
            if s == before {
                break;
            }
        }
        if profiles::is_sunlight(&s) && sun >= 1.0 {
            deepen_shade(&mut s, Measure::of(&img).p1, base.black > VEILED);
        }
        // (the sunlight look has none: its oranges have their colour)
        let faces = self.faces.clone();
        self.colour_robes(&mut s)?;
        if let (true, Some(_), Some(faces)) = (self.white_light > WHITE_ENOUGH, self.light, faces) {
            self.deepen_robes(&mut s, &faces)?;
        }
        Ok(s)
    }

    /// Whether the frame's black is that of a hall behind people in the sun.
    fn dark_hall(&self, base: &Measure) -> bool {
        base.black > NIGHT && in_full_sun(self.light)
    }

    /// Adds the strongest of the look's robe samples that leaves every face as it is, when there are robes to colour.
    fn colour_robes(&mut self, s: &mut DevelopSettings) -> std::result::Result<(), String> {
        let samples = profiles::robe_samples(s);
        let Some(faces) = self.faces.take().filter(|_| !samples.is_empty()) else { return Ok(()) };
        let plain = self.render_at(s, FACE_EDGE)?;
        // (the weaker samples change too little else to tell whether there are robes: the last at full strength tells)
        let full = samples.first().map(|p| p.sat_shift);
        let mut robes = false;
        // (before the skin, which would take the colour out of them)
        let at = s.point_colors.iter().position(profiles::is_skin_sample).unwrap_or(s.point_colors.len());
        for sample in samples {
            let strong = Some(sample.sat_shift) == full;
            if !robes && !strong {
                break;
            }
            let mut with = s.clone();
            with.point_colors.insert(at, sample);
            let robed = self.render_at(&with, FACE_EDGE)?;
            if strong {
                robes = robes_gain(&plain, &robed);
            }
            if robes && !faces.iter().any(|f| stains_face(&plain, &robed, *f)) {
                *s = with;
                if let (true, Some(p)) = (faces.is_empty(), s.point_colors.get_mut(at)) {
                    *p = profiles::wide_robe_sample(*p);
                }
                break;
            }
        }
        Ok(())
    }

    /// Adds the strongest of the look's samples for robes under white lamps that leaves every face and neck as it is.
    fn deepen_robes(&mut self, s: &mut DevelopSettings, faces: &[[f32; 4]]) -> std::result::Result<(), String> {
        let samples = profiles::lamp_robe_samples(s);
        if samples.is_empty() {
            return Ok(());
        }
        let plain = self.render_at(s, FACE_EDGE)?;
        for sample in samples {
            let mut with = s.clone();
            with.point_colors.push(sample);
            let robed = self.render_at(&with, FACE_EDGE)?;
            if !faces.iter().any(|f| stains_neck(&plain, &robed, *f)) {
                *s = with;
                break;
            }
        }
        Ok(())
    }

    /// Moves Exposure to the mean brightness a frame like `base` should have, brighter when the face in it is darker than
    /// a face should be (a white wall behind doesn't hold it down). `img` is `s` rendered, before and after.
    fn balance_tone(&mut self, s: &mut DevelopSettings, img: &mut Rgba8, base: &Measure) -> std::result::Result<(), String> {
        let target = base.target_mean(self.face.map_or(0.0, |f| f64::from(f[2] - f[0])), self.light, self.fill);
        let most_blown = match self.face {
            _ if self.fill => BLOWN_BY_FILL,
            Some(_) => BLOWN_BEHIND,
            None => BLOWN_MAX,
        };
        let (face_light, pull, reach) = match in_full_sun(self.light) {
            true => (FACE_SUN, FACE_LIT_PULL, FACE_LIT_REACH),
            false if self.fill => (FACE, FACE_LIT_PULL, FACE_LIT_REACH),
            false => (FACE, FACE_PULL, FACE_REACH),
        };
        // the highest exposure known not to blow too much (or the photo's own), and the lowest known to: a cooler white
        // balance can blow what was fine before it
        let (mut fine, mut over) = (s.light.exposure.min(self.settings.light.exposure), f64::INFINITY);
        for _ in 0..ROUNDS {
            let m = Measure::of(img);
            let before = s.clone();
            let ev = s.light.exposure;
            let face = self.face.and_then(|f| face_brightness(img, f));
            let target = target + face.map_or(0.0, |f| {
                let pull = if self.fill && f > face_light { FACE_FILLED_PULL } else { pull };
                pull * (face_light - f).clamp(reach.0, reach.1)
            });
            if m.blown <= most_blown {
                fine = fine.max(ev);
            } else if ev > fine {
                over = over.min(ev);
            }
            let mut to = ev;
            if (m.mean - target).abs() > MEAN_TOLERANCE {
                // a stop moves a midtone by about 0.18 of the encoded range
                to = (ev + ((target - m.mean) / 0.18).clamp(-1.5, 1.5)).clamp(ev.min(-EV_REACH), ev.max(EV_REACH));
            }
            if to > ev && m.blown > 0.9 * most_blown {
                to = ev;
            }
            if to >= over {
                to = if over - fine > 0.03 { (fine + over) / 2.0 } else { fine };
            }
            s.light.exposure = (to * 100.0).round() / 100.0;
            if *s == before {
                break;
            }
            *img = self.render(s)?;
        }
        Ok(())
    }

    /// Moves temperature and tint until the bright neutral pixels have their colour. Which pixels those are is judged
    /// once, under a light set by the one the camera saw: judged under the changing balance, cream walls and skin turn
    /// neutral as the picture cools and pull it further still.
    fn balance_white(&mut self, photo: &mut DevelopSettings, wb: &Wb, img: &mut Rgba8, base: &Measure) -> std::result::Result<(), String> {
        // (and solved from there each time, so the answer doesn't depend on the balance the photo has)
        let mut s = photo.clone();
        let shot_mired = 1e6 / wb.info.as_shot_temp.max(1.0);
        let shot_tint = wb.info.as_shot_tint;
        // a photo as shot keeps that when nothing in it looks white; any other number may be a preset's, made for another
        // photo's light
        if photo.wb.mode == WbMode::AsShot {
            wb.set(&mut s, shot_mired, shot_tint);
            if Measure::of(&self.render(&s)?).neutral < NEUTRAL_MIN {
                return Ok(());
            }
        }
        let (mut shot, mut chosen, mut white, mut gold) = (Rgba8::new(0, 0), Vec::new(), 0.0, false);
        for cooler in WHITE_AT {
            wb.set(&mut s, shot_mired + cooler, shot_tint.clamp(wb.light.0, wb.light.1));
            shot = self.render(&s)?;
            chosen = shot.data.iter().map(|p| is_neutral(rgb(p))).collect::<Vec<bool>>();
            white = Measure::of(&shot).neutral;
            gold = cooler > WHITE_AT[0];
            if white >= NEUTRAL_MIN {
                break;
            }
        }
        if white < NEUTRAL_MIN {
            let cooler = self.light.map_or(if self.fill { FILL_COOLER } else { COOLER }, cooler_in) * (1.0 - base.flames(self.light));
            return self.set_white(photo, wb, (shot_mired + cooler, shot_tint.clamp(LIGHT_TINT.0, LIGHT_TINT.1)), img);
        }
        let on = |i: &Rgba8| Measure::with_neutrals(i, |k, _| chosen.get(k).copied().unwrap_or(false));
        // (cooled, a clean white is a little blue: it counts here all the same)
        let clean = shot.data.iter().filter(|p| is_nearly_neutral(rgb(p), WHITE_SPREAD)).count() as f64 / shot.data.len().max(1) as f64;
        let more = WB_REACH.1 * ((clean - TINT_WHITE.0) / (TINT_WHITE.1 - TINT_WHITE.0)).clamp(0.0, 1.0);
        // (a tint read in a hall of gold is the gold's, not a lamp's)
        let (green, pink) = if gold { LIGHT_TINT } else { wb.light };
        let most = if shot_tint > LIGHT_TINT.1 { (shot_tint / 2.0).max(pink) } else { f64::INFINITY };
        let light = (green - more, (pink + more).min(most));
        for _ in 0..WHITE_ROUNDS {
            let now = on(&shot);
            let (mired, tint) = wb.get(&s);
            if !now.neutral_off() && (light.0..=light.1).contains(&tint) {
                break;
            }
            // how much each control moves those very pixels is tried first, then the two are solved together, and the
            // temperature again for the tint a light can have
            // towards the middle of the reach, so the trial is never clamped away
            let probe = |v: f64, (lo, hi): (f64, f64), by: f64| if v > (lo + hi) / 2.0 { -by } else { by };
            let (dm, dt) = (probe(mired, wb.mired, 15.0), probe(tint, wb.tint, 10.0));
            let [a, b] = [(dm, 0.0), (0.0, dt)].map(|(m, t)| {
                let mut x = s.clone();
                wb.set(&mut x, mired + m, tint + t);
                x
            });
            let (a, b) = (on(&self.render(&a)?), on(&self.render(&b)?));
            let (rm, gm) = ((a.red_blue - now.red_blue) / dm, (a.green - now.green) / dm);
            let (rt, gt) = ((b.red_blue - now.red_blue) / dt, (b.green - now.green) / dt);
            let (er, eg) = (NEUTRAL.0 - now.red_blue, NEUTRAL.1 - now.green);
            let det = rm * gt - rt * gm;
            if det.abs() < 1e-9 || rm.abs() < 1e-9 {
                break;
            }
            let before = s.clone();
            let to = (tint + (rm * eg - er * gm) / det).clamp(light.0, light.1);
            wb.set(&mut s, mired + (er - rt * (to - tint)) / rm, to);
            if s == before {
                break;
            }
            shot = self.render(&s)?;
        }
        let (solved, tint) = wb.get(&s);
        let mired = match self.light {
            // (whites that are blue as shot say the camera erred, whatever the light)
            Some(_) if solved < shot_mired => solved - WARMTH,
            Some(light) => {
                let short = (shot_mired + WARM_LAMPS - solved).max(0.0) * (1.0 - sun_in(light));
                self.white_light = (short / WARM_LAMPS).min(1.0);
                let white_lamps = WHITE_LAMPS * short;
                (solved + (1.0 - WHITES_SAY) * (shot_mired + cooler_in(light) - solved) - white_lamps).max(shot_mired)
            }
            None if self.fill => shot_mired + FILL_COOLER,
            None if gold => solved,
            None => (solved - WARMTH).min((solved + shot_mired + COOLER) / 2.0),
        };
        self.set_white(photo, wb, (mired, tint + SUN_TINT * self.light.map_or(0.0, sun_in)), img)
    }

    /// Gives `photo` the white balance `to` (mired, tint) unless it is there already. `img` is it rendered, before and after.
    fn set_white(&mut self, photo: &mut DevelopSettings, wb: &Wb, to: (f64, f64), img: &mut Rgba8) -> std::result::Result<(), String> {
        let now = wb.get(photo);
        if (to.0 - now.0).abs() > WB_TOLERANCE.0 || (to.1 - now.1).abs() > WB_TOLERANCE.1 {
            wb.set(photo, to.0, to.1);
            *img = self.render(photo)?;
        }
        Ok(())
    }
}

/// Applies balanced settings, one undo step for each photo that changed. How many did.
pub fn commit(s: &mut Session, balanced: Vec<(PhotoId, DevelopSettings)>) -> Result<usize> {
    let mut changed = 0;
    for (id, settings) in balanced {
        // (an equal edit would still be an undo step)
        if s.develop_of(id).is_none_or(|now| *now == settings) {
            continue;
        }
        if let Some(op) = s.develop_op(id, settings, LABEL) {
            s.commit(LABEL, Op::Batch { ops: vec![op] })?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Commits a preset (`label` is its step's name) together with the balance on top of it: one undo step for each photo.
pub fn commit_preset(s: &mut Session, label: &str, photos: Vec<(PhotoId, DevelopSettings)>) -> Result<()> {
    for (id, settings) in photos {
        if let Some(op) = s.develop_op(id, settings, label) {
            s.commit(label, Op::Batch { ops: vec![op] })?;
        }
    }
    Ok(())
}

/// The same when the preset is on the photos already: its step, which must be the last one, makes way for them.
pub fn recommit_preset(s: &mut Session, label: &str, photos: Vec<(PhotoId, DevelopSettings)>) -> Result<()> {
    // (an undo may show the photo it changed; nothing is undone for the user here)
    let shown = (s.selection.clone(), s.active_mask, s.active_spot);
    s.undo_step()?;
    (s.selection, s.active_mask, s.active_spot) = shown;
    commit_preset(s, label, photos)
}

#[cfg(test)]
mod tests;
