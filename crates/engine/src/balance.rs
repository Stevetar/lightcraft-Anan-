//! Balance Photo (`develop.balance`): gives each photo its own exposure and white balance on top of the look it has,
//! so a whole job edited with one preset comes out even. A preset carries one job's numbers; the light differs from
//! frame to frame. Only Exposure and the white balance change; Highlights and Whites come down where there is glare,
//! and night frames get Shadows, the curve's Shadows and Blacks raised.
//!
//! The rendered picture is what is measured, at thumbnail size: the settings move until its mean brightness, the
//! colour of its bright near-neutral pixels, its nearly white part and (at night) its darkest tenth are where they
//! belong. A photo that is there already is left alone.

use std::sync::Arc;

use lightcraft_catalog::{Op, PhotoId};
use lightcraft_develop::{DevelopSettings, Treatment, WbMode};
use lightcraft_raster::Rgba8;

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
/// A frame with more near black than this in its unedited look is a night frame.
const NIGHT: f64 = 0.15;
/// The darkest tenth of a night frame ends no lower than this: a dark sky keeps some light.
const NIGHT_P10: f64 = 0.12;
/// How bright a scene with no black in it is, on average, as shot, when it is lit like most.
const SCENE: f64 = 0.505;
/// How much of a scene's difference from that a balanced photo keeps, and the most it may differ: a frame far too dark
/// is still brought up.
const SCENE_KEEP: f64 = 0.3;
const SCENE_REACH: (f64, f64) = (-0.06, 0.03);
/// The most Shadows, the curve's Shadows and Blacks are raised to for it.
const NIGHT_LIFT: (f64, f64, f64) = (100.0, 100.0, 60.0);
/// A pixel lighter than this is glare: nearly white.
const GLARE: f64 = 0.9;
/// The part of the frame that may be.
const GLARE_MAX: f64 = 0.08;
/// A pixel with a channel above this is blown.
const BLOWN: f64 = 0.985;
/// The part of the frame a brighter exposure may blow: a white sky keeps its clouds, a bright shirt its folds.
const BLOWN_MAX: f64 = 0.18;
/// Red minus blue, and green against both, of bright neutral pixels: a slightly cool, clean white.
const NEUTRAL: (f64, f64) = (-0.07, 0.0);
/// The part of the frame such pixels must cover to say anything about the light.
const NEUTRAL_MIN: f64 = 0.03;
/// The furthest from the as-shot white balance a photo is taken (mired, tint): a frame of gold and saffron with few
/// real neutrals stays warm.
const WB_REACH: (f64, f64) = (60.0, 20.0);
/// The exposure stays within this many stops of none.
const EV_REACH: f64 = 3.0;

/// What the picture on screen looks like, in sRGB values 0–1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Measure {
    /// Mean luminance.
    pub mean: f64,
    /// The luminance a tenth of the pixels are below.
    pub p10: f64,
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

/// (a blown pixel is white whatever the light was)
fn is_neutral(c: [f64; 3]) -> bool {
    luminance(c) > 0.55 && brightest(c) <= BLOWN && brightest(c) - c[0].min(c[1]).min(c[2]) < 0.14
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
        let tenth = lum.len() / 10;
        let p10 = *lum.select_nth_unstable_by(tenth, f64::total_cmp).1;
        let [r, g, b] = acc.map(|a| if count > 0.0 { a / count } else { 0.0 });
        Measure {
            mean: sum / n,
            p10,
            black: black / n,
            blown: blown / n,
            glare: glare / n,
            neutral: count / n,
            red_blue: r - b,
            green: g - (r + b) / 2.0,
        }
    }

    /// The mean brightness a frame whose unedited look measures this should have: a frame of mostly dark sky stays
    /// darker than one lit all over, and a scene shot darker than others stays somewhat darker (less so the more black
    /// there is in it, which says that already). It depends on the unedited look alone, so balancing twice changes
    /// nothing.
    fn target_mean(&self) -> f64 {
        let lit = self.mean / (1.0 - self.black).max(0.1);
        let scene = (SCENE_KEEP * (lit - SCENE)).clamp(SCENE_REACH.0, SCENE_REACH.1) * (1.0 - self.black / NIGHT).max(0.0);
        (0.68 - 0.65 * self.black).clamp(0.38, 0.65) + scene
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
}

/// The white balance the picture has now, and how far it may go.
struct Wb {
    info: lightcraft_pipeline::SourceInfo,
    mired: (f64, f64),
    tint: (f64, f64),
}

impl Wb {
    fn new(info: lightcraft_pipeline::SourceInfo, s: &DevelopSettings) -> Wb {
        let (temp, tint) = lightcraft_pipeline::auto::current_wb(&info, s);
        let (now, shot) = (1e6 / temp.max(1.0), 1e6 / info.as_shot_temp.max(1.0));
        // (a photo already further out than that keeps what it has, so balancing twice changes nothing)
        let reach = |shot: f64, r: f64, now: f64| ((shot - r).min(now), (shot + r).max(now));
        Wb { mired: reach(shot, WB_REACH.0, now), tint: reach(info.as_shot_tint, WB_REACH.1, tint), info }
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
        let mut job = s.variant_job(id, &settings, EDGE)?;
        job.cache = None;
        Some(Input { id, unedited: s.before_settings(&photo), settings, job })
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

    /// The photo's settings balanced (its own when it needs nothing). An error: it can't be read or rendered.
    pub fn run(mut self) -> std::result::Result<DevelopSettings, String> {
        let mut s = (*self.settings).clone();
        let mut img = self.render(&s)?;
        let unedited = self.unedited.clone();
        let base = Measure::of(&self.render(&unedited)?);
        let info = match &self.job.source {
            SourceRef::Loaded(l) => l.info_or(self.job.info.clone()),
            _ => self.job.info.clone(),
        };
        let wb = (s.treatment == Treatment::Color).then(|| Wb::new(info, &s));
        // brightness decides which pixels are bright neutrals, and the white balance moves the brightness a little
        for _ in 0..PASSES {
            let before = s.clone();
            self.balance_tone(&mut s, &mut img, &base)?;
            if let Some(wb) = &wb {
                self.balance_white(&mut s, wb, &mut img)?;
            }
            if s == before {
                break;
            }
        }
        Ok(s)
    }

    /// Moves Exposure to the mean brightness a frame like `base` should have, then pulls glare back and lifts a night
    /// sky. `img` is `s` rendered, before and after.
    fn balance_tone(&mut self, s: &mut DevelopSettings, img: &mut Rgba8, base: &Measure) -> std::result::Result<(), String> {
        let (target, night) = (base.target_mean(), base.black > NIGHT);
        // the highest exposure known not to blow too much, and the lowest known to
        let (mut fine, mut over) = (s.light.exposure, f64::INFINITY);
        for _ in 0..ROUNDS {
            let m = Measure::of(img);
            let before = s.clone();
            let ev = s.light.exposure;
            if m.blown <= BLOWN_MAX {
                fine = fine.max(ev);
            } else if ev > fine {
                over = over.min(ev);
            }
            let mut to = ev;
            if (m.mean - target).abs() > MEAN_TOLERANCE {
                // a stop moves a midtone by about 0.18 of the encoded range
                to = (ev + ((target - m.mean) / 0.18).clamp(-1.5, 1.5)).clamp(ev.min(-EV_REACH), ev.max(EV_REACH));
            }
            if to > ev && m.blown > 0.9 * BLOWN_MAX {
                to = ev;
            }
            if to >= over {
                to = if over - fine > 0.03 { (fine + over) / 2.0 } else { fine };
            }
            s.light.exposure = (to * 100.0).round() / 100.0;
            // (the ends of the range are judged near the final brightness only)
            if (to - ev).abs() < 0.25 {
                if m.glare > GLARE_MAX {
                    pull(s, m.glare - GLARE_MAX);
                }
                if night && m.p10 < NIGHT_P10 - TOLERANCE {
                    lift(s, NIGHT_P10 - m.p10);
                }
            }
            if *s == before {
                break;
            }
            *img = self.render(s)?;
        }
        Ok(())
    }

    /// Moves temperature and tint until the bright neutral pixels have their colour. Which pixels those are is judged
    /// once, under the light the camera saw: judged under the changing balance, cream walls and skin turn neutral as
    /// the picture cools and pull it further still.
    fn balance_white(&mut self, s: &mut DevelopSettings, wb: &Wb, img: &mut Rgba8) -> std::result::Result<(), String> {
        let mut shot = s.clone();
        wb.set(&mut shot, 1e6 / wb.info.as_shot_temp.max(1.0), wb.info.as_shot_tint);
        let chosen: Vec<bool> = self.render(&shot)?.data.iter().map(|p| is_neutral(rgb(p))).collect();
        let on = |i: &Rgba8| Measure::with_neutrals(i, |k, _| chosen.get(k).copied().unwrap_or(false));
        for _ in 0..WHITE_ROUNDS {
            let now = on(img);
            if !now.neutral_off() {
                break;
            }
            // how much each control moves those very pixels is tried first, then the two are solved together
            let (mired, tint) = wb.get(s);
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
            if det.abs() < 1e-9 {
                break;
            }
            let before = s.clone();
            wb.set(s, mired + (er * gt - rt * eg) / det, tint + (rm * eg - er * gm) / det);
            if *s == before {
                break;
            }
            *img = self.render(s)?;
        }
        Ok(())
    }
}

/// Raises Shadows, then the curve's Shadows, then Blacks, for a darkest tenth `short` of where it should be. What is
/// higher already stays. (Blacks last: it washes out deep colours.)
fn lift(s: &mut DevelopSettings, short: f64) {
    let by = (short * 800.0).round().max(5.0);
    for (v, most) in [(&mut s.light.shadows, NIGHT_LIFT.0), (&mut s.curve.shadows, NIGHT_LIFT.1), (&mut s.light.blacks, NIGHT_LIFT.2)] {
        if *v < most {
            *v = (*v + by).min(most);
            break;
        }
    }
}

/// Lowers Highlights, and Whites about a third as far, for glare `excess` over what a frame may have.
fn pull(s: &mut DevelopSettings, excess: f64) {
    let l = &mut s.light;
    l.highlights = (l.highlights - (excess * 300.0).round().max(5.0)).max(l.highlights.min(-100.0));
    l.whites = l.whites.min((l.highlights * 0.35).round());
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
