//! Balance Photo (`develop.balance`): gives each photo its own exposure and white balance on top of the look it has,
//! so a whole job edited with one preset comes out even. A preset carries one job's numbers; the light differs from
//! frame to frame. Only Exposure, the white balance and, on night frames, Shadows and Blacks change.
//!
//! The rendered picture is what is measured, at thumbnail size: the settings move until its mean brightness, the
//! colour of its bright near-neutral pixels and (at night) its darkest tenth are where they belong. A photo that is
//! there already is left alone.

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
/// Renders with new settings per photo at most.
const ROUNDS: usize = 16;
/// How far from its target a measure may stay: about four 8-bit levels.
const TOLERANCE: f64 = 0.015;
/// A pixel darker than this (luminance, sRGB 0–1) is near black.
const NEAR_BLACK: f64 = 0.06;
/// A frame with more near black than this in its unedited look is a night frame.
const NIGHT: f64 = 0.15;
/// The darkest tenth of a night frame ends no lower than this: a dark sky keeps some light.
const NIGHT_P10: f64 = 0.12;
/// The most Shadows and Blacks are raised to for it.
const NIGHT_LIFT: (f64, f64) = (60.0, 60.0);
/// A pixel with a channel above this is blown.
const BLOWN: f64 = 0.985;
/// The part of the frame a brighter exposure may blow: a white sky keeps its clouds, a bright shirt its folds.
const BLOWN_MAX: f64 = 0.18;
/// Red minus blue, and green against both, of bright neutral pixels: a slightly cool, clean white.
const NEUTRAL: (f64, f64) = (-0.05, 0.0);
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
    /// The fraction of blown pixels.
    pub blown: f64,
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
        let (mut sum, mut black, mut blown, mut count, mut acc) = (0.0, 0.0, 0.0, 0.0, [0.0; 3]);
        let mut lum = Vec::with_capacity(img.data.len());
        for (i, p) in img.data.iter().enumerate() {
            let c = rgb(p);
            let l = luminance(c);
            sum += l;
            black += f64::from(u8::from(l < NEAR_BLACK));
            blown += f64::from(u8::from(brightest(c) > BLOWN));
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
        Measure { mean: sum / n, p10, black: black / n, blown: blown / n, neutral: count / n, red_blue: r - b, green: g - (r + b) / 2.0 }
    }

    /// The mean brightness a frame whose unedited look measures this should have: a frame of mostly dark sky stays
    /// darker than one lit all over.
    fn target_mean(&self) -> f64 {
        (0.64 - 0.5 * self.black).clamp(0.45, 0.62)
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
        let photo = s.catalog.photo(id).filter(|p| !p.is_video())?.clone();
        let settings = s.develop_of(id)?;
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
        let (target, night) = (base.target_mean(), base.black > NIGHT);
        let info = match &self.job.source {
            SourceRef::Loaded(l) => l.info_or(self.job.info.clone()),
            _ => self.job.info.clone(),
        };
        let wb = Wb::new(info, &s);
        let colour = s.treatment == Treatment::Color;
        // a preset's white balance from other light can leave no neutral pixel to judge by: start from the as-shot one
        if colour && Measure::of(&img).neutral < NEUTRAL_MIN && s.wb.mode != WbMode::AsShot {
            let mut shot = s.clone();
            wb.set(&mut shot, 1e6 / wb.info.as_shot_temp.max(1.0), wb.info.as_shot_tint);
            let trial = self.render(&shot)?;
            if Measure::of(&trial).neutral >= NEUTRAL_MIN {
                (s, img) = (shot, trial);
            }
        }
        // the highest exposure known not to blow too much, and the lowest known to
        let (mut fine, mut over) = (s.light.exposure, f64::INFINITY);
        for _ in 0..ROUNDS {
            let m = Measure::of(&img);
            let before = s.clone();
            if colour && m.neutral_off() {
                self.balance_white(&mut s, &wb, &img)?;
            }
            if night && m.p10 < NIGHT_P10 - TOLERANCE {
                lift(&mut s, NIGHT_P10 - m.p10);
            }
            let ev = s.light.exposure;
            if m.blown <= BLOWN_MAX {
                fine = fine.max(ev);
            } else if ev > fine {
                over = over.min(ev);
            }
            let mut to = ev;
            if (m.mean - target).abs() > TOLERANCE {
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
            if s == before {
                break;
            }
            img = self.render(&s)?;
        }
        Ok(s)
    }

    /// Moves temperature and tint so that the neutral pixels of `img` get their colour: how much each control moves
    /// those very pixels is tried first, then the two are solved together.
    fn balance_white(&mut self, s: &mut DevelopSettings, wb: &Wb, img: &Rgba8) -> std::result::Result<(), String> {
        let chosen: Vec<bool> = img.data.iter().map(|p| is_neutral(rgb(p))).collect();
        let on = |i: &Rgba8| Measure::with_neutrals(i, |k, _| chosen.get(k).copied().unwrap_or(false));
        let now = on(img);
        let (mired, tint) = wb.get(s);
        // towards the middle of the reach, so the trial is never clamped away
        let probe = |v: f64, (lo, hi): (f64, f64), by: f64| if v > (lo + hi) / 2.0 { -by } else { by };
        let (dm, dt) = (probe(mired, wb.mired, 15.0), probe(tint, wb.tint, 10.0));
        let mut tried = [(dm, 0.0), (0.0, dt)].map(|(m, t)| {
            let mut x = s.clone();
            wb.set(&mut x, mired + m, tint + t);
            x
        });
        let [a, b] = &mut tried;
        let (a, b) = (on(&self.render(a)?), on(&self.render(b)?));
        let (rm, gm) = ((a.red_blue - now.red_blue) / dm, (a.green - now.green) / dm);
        let (rt, gt) = ((b.red_blue - now.red_blue) / dt, (b.green - now.green) / dt);
        let (er, eg) = (NEUTRAL.0 - now.red_blue, NEUTRAL.1 - now.green);
        let det = rm * gt - rt * gm;
        if det.abs() > 1e-9 {
            wb.set(s, mired + (er * gt - rt * eg) / det, tint + (rm * eg - er * gm) / det);
        }
        Ok(())
    }
}

/// Raises Shadows, then Blacks, for a darkest tenth `short` of where it should be. What is higher already stays.
fn lift(s: &mut DevelopSettings, short: f64) {
    let by = (short * 400.0).round().max(4.0);
    let l = &mut s.light;
    if l.shadows < NIGHT_LIFT.0 {
        l.shadows = (l.shadows + by).min(NIGHT_LIFT.0);
    } else if l.blacks < NIGHT_LIFT.1 {
        l.blacks = (l.blacks + by).min(NIGHT_LIFT.1);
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

#[cfg(test)]
mod tests;
