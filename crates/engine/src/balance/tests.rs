use std::sync::Arc;

use lightcraft_catalog::PhotoId;
use lightcraft_pipeline::SourceInfo;
use serde_json::json;

use super::*;
use crate::media::SourceLevel;

/// A demo library whose first photo is a raw made of a grey ramp up to `top` (scene linear) with the colour cast
/// `cast`; the part `sky` of its rows is almost black.
fn photo(top: f32, cast: [f32; 3], sky: f32) -> (Session, PhotoId) {
    let mut s = Session::with_demo();
    let id = s.visible_cloned()[0];
    // (the exposure is the demo photo's, not this picture's)
    let meta = lightcraft_catalog::Meta { iso: None, ..s.catalog.photo(id).unwrap().meta.clone() };
    s.catalog.apply(Op::SetMeta { id, meta: Box::new(meta) }).unwrap();
    let (w, h) = (96, 64);
    let mut img = lightcraft_raster::Rgb32f::new(w, h);
    for (i, px) in img.data.iter_mut().enumerate() {
        let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
        let v = if y < sky { 0.0006 } else { top * (0.15 + 0.85 * x) };
        *px = cast.map(|c| c * v);
    }
    let info = SourceInfo { raw: true, as_shot_temp: 5200.0, as_shot_tint: 0.0, ..Default::default() };
    s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), info);
    s.execute("library.select", &json!({"ids": [id.0]})).unwrap();
    (s, id)
}

fn look(s: &mut Session, id: PhotoId) -> Measure {
    let settings = s.develop_of(id).unwrap();
    let mut input = Input::new(s, id).unwrap();
    Measure::of(&input.render(&settings).unwrap())
}

fn balance(s: &mut Session) {
    s.execute("develop.balance", &json!({})).unwrap();
}

#[test]
fn a_dark_frame_gets_brighter_and_keeps_its_look() {
    let (mut s, id) = photo(0.12, [1.0; 3], 0.0);
    s.execute("develop.set", &json!({"control": "color.vibrance", "value": 25.0})).unwrap();
    let before = look(&mut s, id);
    balance(&mut s);
    let after = look(&mut s, id);
    assert!(after.mean > before.mean + 0.1, "{before:?} → {after:?}");
    let d = s.develop_of(id).unwrap();
    assert_eq!((d.color.vibrance, d.light.shadows, d.light.contrast), (25.0, 0.0, 0.0), "nothing else moves");
}

/// Mostly bright cloud over a dark shore: the mean asks for more light, the clouds have none to spare.
#[test]
fn a_bright_sky_is_not_blown_for_a_dark_foreground() {
    let (mut s, id) = photo(0.004, [1.0; 3], 0.0);
    let mut img = lightcraft_raster::Rgb32f::new(96, 64);
    for (i, px) in img.data.iter_mut().enumerate() {
        *px = [if i / 96 < 26 { 0.55 + 0.2 * (i % 96) as f32 / 96.0 } else { 0.01 }; 3];
    }
    s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), s.source_info(id));
    let before = look(&mut s, id);
    balance(&mut s);
    let after = look(&mut s, id);
    assert!(before.mean < 0.45 && after.blown <= before.blown.max(BLOWN_MAX), "{before:?} → {after:?}");
}

#[test]
fn a_blue_cast_frame_gets_warmer() {
    let (mut s, id) = photo(0.7, [0.9, 1.0, 1.12], 0.0);
    let before = look(&mut s, id);
    balance(&mut s);
    let after = look(&mut s, id);
    assert!(before.red_blue < NEUTRAL.0 && after.red_blue > before.red_blue, "{before:?} → {after:?}");
}

#[test]
fn a_frame_without_neutrals_keeps_its_white_balance() {
    let (mut s, id) = photo(0.5, [1.0, 0.55, 0.1], 0.0);
    let before = s.develop_of(id).unwrap().wb;
    balance(&mut s);
    assert_eq!(s.develop_of(id).unwrap().wb, before, "gold stays gold");
}

/// A preset brings the white balance of the photo it was made on: with nothing white to judge it by, a photo gets one
/// from its own light, whatever the preset said.
#[test]
fn a_presets_white_balance_gives_way_to_the_photos_own_light() {
    let [warm, cool] = [2850.0, 6500.0].map(|temp| {
        let (mut s, id) = photo(0.5, [1.0, 0.55, 0.1], 0.0);
        s.execute("develop.set", &json!({"control": "wb.temp", "value": temp})).unwrap();
        balance(&mut s);
        s.develop_of(id).unwrap().wb
    });
    assert_eq!(warm, cool);
    assert!(warm.temp < 5200.0, "cooler than as shot, which leaves blue things lavender: {warm:?}");
}

/// White cloth in warm light looks cream as shot, and a pale blue shirt beside it white. The cloth is what is white.
#[test]
fn a_blue_shirt_is_not_taken_for_white_cloth() {
    let (d, ..) = balanced(|x, _| if x < 40 { [0.56, 0.5, 0.41] } else if x < 70 { [0.46, 0.5, 0.55] } else { [0.06; 3] }, &json!({}), None);
    assert!(1e6 / d.wb.temp > 1e6 / 5200.0 + 20.0, "{:?}", d.wb);
}

/// A night sky is black, not grey: the more of it, the darker the frame ends.
#[test]
fn a_night_sky_stays_black() {
    let [day, dusk, night] = [0.0, 0.3, 0.6].map(|sky| {
        let (mut s, id) = photo(0.4, [1.0; 3], sky);
        balance(&mut s);
        let light = s.develop_of(id).unwrap().light;
        assert_eq!((light.shadows, light.blacks), (0.0, 0.0), "{sky}");
        look(&mut s, id)
    });
    assert!(day.mean > dusk.mean && dusk.mean > night.mean, "{day:?} {dusk:?} {night:?}");
    assert!(night.p10 < 0.05, "{night:?}");
}

/// Candles in the dark are not a badly exposed room: the frame stays dark, and as warm as it was shot. Where the exposure
/// says it was lit by the sun, or nothing, it is brought up like any other.
#[test]
fn flames_in_the_dark_stay_warm_and_dark() {
    let (mut s, id) = photo(0.02, [1.0, 0.55, 0.2], 0.0);
    s.execute("develop.set", &json!({"control": "wb.temp", "value": 2850.0})).unwrap();
    let mut run = |light| {
        let settings = Input { light, ..Input::new(&mut s, id).unwrap() }.run().unwrap();
        let img = Input::new(&mut s, id).unwrap().render(&settings).unwrap();
        (settings.wb.temp, Measure::of(&img).mean)
    };
    let (flames, sun, unknown) = (run(Some(8.0)), run(Some(13.0)), run(None));
    assert!(flames.1 < sun.1 - 0.1 && flames.1 < unknown.1 - 0.1, "{flames:?} {sun:?} {unknown:?}");
    assert!((flames.0 - 5200.0).abs() < 50.0 && unknown.0 < flames.0, "{flames:?} {unknown:?}");
}

/// White lamps leave white cloth white as shot: cooling it, as warm lamps need, would turn the whole picture blue.
#[test]
fn white_lamps_are_not_cooled() {
    let (mut s, id) = photo(0.5, [1.0, 1.0, 1.0], 0.0);
    let settings = Input { light: Some(4.0), ..Input::new(&mut s, id).unwrap() }.run().unwrap();
    assert!((settings.wb.temp - 5200.0).abs() < 50.0, "{:?}", settings.wb);
}

#[test]
fn a_balanced_photo_is_left_alone() {
    let (mut s, id) = photo(0.3, [0.9, 1.0, 1.1], 0.0);
    balance(&mut s);
    let (once, commits) = (s.develop_of(id).unwrap(), s.commits());
    balance(&mut s);
    assert_eq!((s.develop_of(id).unwrap(), s.commits()), (once, commits));
}

#[test]
fn each_photo_is_its_own_undo_step() {
    let mut s = Session::with_demo();
    let ids: Vec<u64> = s.visible_cloned().iter().take(3).map(|i| i.0).collect();
    s.execute("develop.set", &json!({"control": "light.exposure", "value": -2.0, "ids": ids})).unwrap();
    let r = s.execute("develop.balance", &json!({"ids": ids})).unwrap();
    assert_eq!(r["changed"], 3);
    let dark = |s: &Session| ids.iter().filter(|i| s.develop_of(PhotoId(**i)).unwrap().light.exposure == -2.0).count();
    assert_eq!(dark(&s), 0);
    for left in 1..=3 {
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(dark(&s), left);
    }
}

/// Pale rows over darker ones: a frame lit well overall whose light part is nearly white.
#[test]
fn glare_is_pulled_back() {
    let (mut s, id) = photo(0.3, [1.0; 3], 0.0);
    let mut img = lightcraft_raster::Rgb32f::new(96, 64);
    for (i, px) in img.data.iter_mut().enumerate() {
        *px = [if i / 96 < 10 { 0.75 } else { 0.05 + 0.1 * (i % 96) as f32 / 96.0 }; 3];
    }
    s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), s.source_info(id));
    balance(&mut s);
    let l = s.develop_of(id).unwrap().light;
    assert!(l.highlights < 0.0 && l.whites < 0.0, "{l:?}");
}

/// A cream wall beside white cloth: judged under the balance being tried, the wall turns "white" as the picture cools
/// and draws it cooler still. Two such frames that differ in how much wall they show get about the same balance.
#[test]
fn a_cream_wall_does_not_drag_the_white_balance_along() {
    let mut temps = [0.0; 2];
    for (temp, wall) in temps.iter_mut().zip([10, 40]) {
        let (mut s, id) = photo(0.3, [1.0; 3], 0.0);
        let mut img = lightcraft_raster::Rgb32f::new(96, 64);
        for (i, px) in img.data.iter_mut().enumerate() {
            *px = match i / 96 {
                y if y < wall => [0.6, 0.54, 0.42],
                y if y < wall + 8 => [0.5; 3],
                _ => [0.06; 3],
            };
        }
        s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), s.source_info(id));
        balance(&mut s);
        *temp = s.develop_of(id).unwrap().wb.temp;
    }
    let apart = (1e6 / temps[0] - 1e6 / temps[1]).abs();
    assert!(apart < 20.0, "{temps:?}");
}

#[test]
fn a_preset_can_balance_in_the_same_undo_step() {
    let mut s = Session::with_demo();
    let ids: Vec<u64> = s.visible_cloned().iter().take(2).map(|i| i.0).collect();
    s.execute("develop.set", &json!({"control": "light.exposure", "value": -2.0, "ids": ids})).unwrap();
    let steps = s.undo.len();
    let r = s.execute("preset.apply", &json!({"id": "lc.bw-high-contrast", "ids": ids, "balance": true})).unwrap();
    assert_eq!((&r["balanced"], s.undo.len()), (&json!(2), steps + 2));
    let exposure = |s: &Session, i: usize| s.develop_of(PhotoId(ids[i])).unwrap().light.exposure;
    assert!(exposure(&s, 0) > -2.0 && exposure(&s, 1) > -2.0);
    s.execute("edit.undo", &json!({})).unwrap();
    s.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((exposure(&s, 0), exposure(&s, 1)), (-2.0, -2.0));
    assert!(s.execute("preset.apply", &json!({"id": "lc.bw-high-contrast", "balance": 1})).is_err());
}

/// Two rooms, one dimmer than the other: both come up, and the dimmer one still looks dimmer.
#[test]
fn a_dimmer_scene_stays_dimmer() {
    let after = [0.12, 0.3].map(|top| {
        let (mut s, id) = photo(top, [1.0; 3], 0.0);
        let before = look(&mut s, id).mean;
        balance(&mut s);
        (before, look(&mut s, id).mean)
    });
    let [(dim, dim_after), (lit, lit_after)] = after;
    assert!(dim < lit && dim_after < lit_after, "{after:?}");
    assert!(dim_after > dim && lit_after - dim_after < lit - dim, "far too dark is still brought up: {after:?}");
}

/// A photo made of `px` (column, row of 96 × 64, scene linear), balanced: its settings and look, the face at `face`.
fn balanced(px: impl Fn(usize, usize) -> [f32; 3], preset: &serde_json::Value, face: Option<[f32; 4]>) -> (DevelopSettings, Measure, f64) {
    let (mut s, id) = photo(0.3, [1.0; 3], 0.0);
    let mut img = lightcraft_raster::Rgb32f::new(96, 64);
    for (i, p) in img.data.iter_mut().enumerate() {
        *p = px(i % 96, i / 96);
    }
    s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), s.source_info(id));
    for (control, value) in preset.as_object().unwrap() {
        s.execute("develop.set", &json!({"control": control, "value": value})).unwrap();
    }
    let input = |s: &mut Session| Input { face, ..Input::new(s, id).unwrap() };
    let settings = input(&mut s).run().unwrap();
    let img = input(&mut s).render(&settings).unwrap();
    (settings, Measure::of(&img), face.and_then(|f| face_brightness(&img, f)).unwrap_or_default())
}

/// A person in the shade against a bright wall: the face comes up, though the wall has little to spare.
#[test]
fn a_dark_face_before_a_white_wall_is_lifted() {
    let scene = |x: usize, y: usize| if (30..66).contains(&x) && y >= 12 { [0.05, 0.035, 0.025] } else { [0.45; 3] };
    let face = [0.4, 0.3, 0.6, 0.7];
    let (_, frame, _) = balanced(scene, &json!({}), None);
    let (_, lifted, light) = balanced(scene, &json!({}), Some(face));
    assert!(lifted.mean > frame.mean, "{frame:?} → {lifted:?}");
    assert!(light < FACE, "the face still says it is dark, so it is not overdone: {light}");
}

/// White cloth ends brighter than gold: white is to look white, gold is not to be washed out.
#[test]
fn a_white_scene_ends_brighter_than_a_golden_one() {
    let shade = |x: usize| 0.1 + 0.25 * x as f32 / 96.0;
    let (_, white, _) = balanced(|x, _| [shade(x); 3], &json!({}), None);
    let (_, gold, _) = balanced(|x, _| [1.1, 0.75, 0.2].map(|c| c * shade(x)), &json!({}), None);
    assert!(white.mean > gold.mean, "{white:?} {gold:?}");
}

/// Highlights go down where there is glare, and nowhere else does the balance touch what a preset set.
#[test]
fn only_glare_changes_a_presets_highlights() {
    let preset = json!({"light.highlights": -30.0, "light.whites": -10.0});
    let shade = |x: usize| 0.05 + 0.1 * x as f32 / 96.0;
    let (calm, _, _) = balanced(|x, _| [shade(x); 3], &preset, None);
    let (glare, _, _) = balanced(|x, y| [if y < 10 { 0.75 } else { shade(x) }; 3], &preset, None);
    assert_eq!((calm.light.highlights, calm.light.whites), (-30.0, -10.0));
    assert!(glare.light.highlights < -30.0 && glare.light.whites < -10.0, "{:?}", glare.light);
}

/// Warm light on white cloth: the picture cools, but not all the way to a clinical white.
#[test]
fn warm_light_keeps_some_of_its_warmth() {
    let (d, after, _) = balanced(|x, _| [1.06, 1.0, 0.9].map(|c| c * (0.1 + 0.4 * x as f32 / 96.0)), &json!({}), None);
    assert!(d.wb.temp < 5200.0 && after.red_blue > NEUTRAL.0, "{:?} {after:?}", d.wb);
}

/// The same picture ends brighter as a portrait than when the face in it is one of a crowd's.
#[test]
fn a_portrait_ends_brighter_than_a_crowd() {
    let scene = |x: usize, _: usize| [0.1 + 0.2 * x as f32 / 96.0; 3];
    let [(_, crowd, _), (_, portrait, _)] = [0.05, 0.25].map(|w| balanced(scene, &json!({}), Some([0.5 - w / 2.0, 0.4, 0.5 + w / 2.0, 0.6])));
    assert!(portrait.mean > crowd.mean + MEAN_TOLERANCE, "{crowd:?} → {portrait:?}");
}

/// Someone in black before a light wall: the shirt stays black, and the picture ends no darker for it.
#[test]
fn black_clothes_do_not_make_a_night_scene() {
    let person = |cloth: f32| move |x: usize, y: usize| if (30..60).contains(&x) && y >= 28 { [cloth; 3] } else { [0.2 + 0.2 * x as f32 / 96.0; 3] };
    let (black, after, _) = balanced(person(0.0006), &json!({}), None);
    assert!(after.black > 0.0 && black.light.shadows == 0.0 && black.light.blacks == 0.0, "{:?} {after:?}", black.light);
    let (_, grey, _) = balanced(person(0.05), &json!({}), None);
    assert!(after.mean > grey.mean - 0.08, "{grey:?} → {after:?}");
}

/// A white with green level with red and blue looks clean, but turns the skin beside it yellow.
#[test]
fn white_ends_with_a_trace_of_pink() {
    for cast in [[1.0, 1.06, 1.0], [1.0, 1.0, 1.0]] {
        let (d, after, _) = balanced(|x, _| cast.map(|c| c * (0.1 + 0.4 * x as f32 / 96.0)), &json!({}), None);
        assert!(after.green < -TOLERANCE / 2.0, "{cast:?}: {:?} {after:?}", d.wb);
    }
}

/// A face in deep shade may turn some of the wall behind it white, not the whole wall.
#[test]
fn a_dark_face_does_not_cost_the_whole_wall() {
    let wall = 26;
    let scene = |x: usize, y: usize| [if y < wall { 0.35 + 0.4 * x as f32 / 96.0 } else { 0.01 }; 3];
    let (_, frame, _) = balanced(scene, &json!({}), None);
    let (_, lifted, _) = balanced(scene, &json!({}), Some([0.4, 0.5, 0.6, 0.9]));
    assert!(lifted.mean > frame.mean && lifted.blown < 0.8 * wall as f64 / 64.0, "{frame:?} → {lifted:?}");
}

/// White cloth in a hall of gold, its shade yellow-green from the gold: the picture is not turned green to match.
#[test]
fn gold_does_not_tint_the_light() {
    let scene = |_: usize, y: usize| if y < 14 { [0.5, 0.53, 0.45] } else { [0.3, 0.17, 0.03] };
    let (settings, ..) = balanced(scene, &json!({}), None);
    assert!(settings.wb.tint.abs() < 10.0, "{:?}", settings.wb);
}

/// Pale petals are bright and nearly grey, but not white: they say nothing about the light.
#[test]
fn pale_petals_are_not_white_cloth() {
    let scene = |_: usize, y: usize| if y < 20 { [0.5, 0.44, 0.4] } else { [0.12, 0.15, 0.06] };
    let (settings, ..) = balanced(scene, &json!({}), None);
    assert_eq!(settings.wb, DevelopSettings::default().wb);
}

/// Balances a scene of saffron from bright to `folds` beside a face, in the look given, with these faces found.
fn robed_scene(folds: [f32; 3]) -> impl FnMut(&DevelopSettings, Option<Vec<[f32; 4]>>) -> DevelopSettings {
    let (mut s, id) = photo(0.3, [1.0; 3], 0.0);
    let mut img = lightcraft_raster::Rgb32f::new(96, 64);
    for (i, p) in img.data.iter_mut().enumerate() {
        *p = match i % 96 {
            x @ 0..48 => std::array::from_fn(|c| [0.5, 0.26, 0.12][c] + (folds[c] - [0.5, 0.26, 0.12][c]) * x as f32 / 47.0),
            _ => [0.3, 0.22, 0.18],
        };
    }
    s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), s.source_info(id));
    move |look, faces| {
        let input = Input { faces, ..Input::with(&mut s, id, Arc::new(look.clone())).unwrap() };
        input.run().unwrap()
    }
}

fn warm_rich() -> DevelopSettings {
    let mut look = DevelopSettings::default();
    look.profile.id = "lc.warm-rich".into();
    look
}

/// A robe gets its full colour, unless that would show on a face, and a second balance doesn't add to it.
#[test]
fn robes_get_their_colour_where_faces_allow_it() {
    let (mut run, look) = (robed_scene([0.4, 0.16, 0.02]), warm_rich());
    let (robe, face) = ([0.0, 0.2, 0.3, 0.8], [0.6, 0.2, 0.9, 0.8]);
    let robed = run(&look, Some(vec![face]));
    assert_eq!(robed.point_colors.len(), 1);
    assert_eq!(run(&robed, Some(vec![face])).point_colors, robed.point_colors);
    assert!(run(&robed, Some(vec![face, robe])).point_colors.is_empty(), "a face as orange as a robe");
    assert!(run(&look, None).point_colors.is_empty(), "nobody looked for faces");
    let alone = run(&look, Some(Vec::new()));
    assert!(alone.point_colors[0].sat_shift > robed.point_colors[0].sat_shift, "more of it with no skin to spare");
    assert_eq!(run(&alone, Some(Vec::new())).point_colors, alone.point_colors);
}

/// White lamps take the colour out of robes: there they get it back by a sample of their own, and a second
/// balance adds no more.
#[test]
fn robes_by_white_lamps_get_their_depth() {
    let (mut s, id) = photo(0.5, [1.0; 3], 0.0);
    let mut img = lightcraft_raster::Rgb32f::new(96, 64);
    for (i, p) in img.data.iter_mut().enumerate() {
        *p = match i % 96 {
            0..32 => [0.3, 0.09, 0.03],
            _ => [0.6; 3],
        };
    }
    s.media.insert_with_info(id, SourceLevel::Thumb, Arc::new(img), s.source_info(id));
    let mut run = |look: &DevelopSettings| {
        let input = Input { light: Some(4.0), faces: Some(vec![]), face: Some([0.4, 0.2, 0.6, 0.5]), ..Input::with(&mut s, id, Arc::new(look.clone())).unwrap() };
        input.run().unwrap()
    };
    let lamps = run(&warm_rich());
    assert!(lamps.point_colors.last().is_some_and(|p| p.sat_shift > 0.0), "{:?}", lamps.point_colors);
    assert_eq!(run(&lamps).point_colors, lamps.point_colors, "a second balance changes nothing");
}

/// Orange on the neck below a face is a stain; a robe there that gets deeper is not.
#[test]
fn orange_on_a_neck_is_a_stain_and_a_robe_is_not() {
    let img = |below: [u8; 4]| {
        let data = (0..1600).map(|i| if i / 40 >= 22 { below } else { [220, 170, 140, 255] }).collect();
        Rgba8 { width: 40, height: 40, data }
    };
    let face = [0.3, 0.1, 0.7, 0.5];
    assert!(stains_neck(&img([200, 150, 120, 255]), &img([220, 130, 60, 255]), face));
    assert!(!stains_neck(&img([220, 110, 40, 255]), &img([240, 90, 10, 255]), face));
}

/// Hands in warm light have the colour of a bright robe, but nothing as deep as its folds goes with them.
#[test]
fn hands_are_no_robe() {
    let mut run = robed_scene([0.06; 3]);
    assert!(run(&warm_rich(), Some(Vec::new())).point_colors.is_empty());
}

/// A camera leaves warm lamps much of their warmth and sun next to none: the same yellowed cloth ends warmer when the exposure says
/// it was lit by the sun. The sun also fades robes: there the look for ceremonies gives way to its sunlight one.
#[test]
fn a_photo_in_the_sun_keeps_its_warmth_and_gets_the_sunlight_look() {
    let (mut s, id) = photo(0.5, [1.1, 1.0, 0.84], 0.0);
    let calm = warm_rich();
    let mut run = |look: &DevelopSettings, light| Input { light, ..Input::with(&mut s, id, Arc::new(look.clone())).unwrap() }.run().unwrap();
    let (sun, lamps) = (run(&calm, Some(13.0)), run(&calm, Some(4.0)));
    assert!(sun.wb.temp > lamps.wb.temp, "{:?} {:?}", sun.wb, lamps.wb);
    assert!(profiles::is_sunlight(&sun) && lamps.profile == calm.profile);
    assert_eq!(run(&sun, Some(13.0)), sun, "a second balance changes nothing");
    let plain = DevelopSettings::default();
    let kept = run(&plain, Some(13.0));
    assert_eq!((kept.mixer, kept.profile), (plain.mixer, plain.profile), "other looks stay");
}

/// The black behind people in the sun is a hall, not a night sky: it stays black. Balancing twice changes nothing.
#[test]
fn a_dark_hall_behind_people_in_the_sun_stays_black() {
    let (mut s, id) = photo(0.5, [1.0; 3], 0.4);
    let mut run = |look: DevelopSettings, light| Input { light, ..Input::with(&mut s, id, Arc::new(look)).unwrap() }.run().unwrap();
    let (night, hall) = (run(warm_rich(), Some(4.0)), run(warm_rich(), Some(13.0)));
    assert!(hall.light.blacks <= 0.0, "{:?}", hall.light);
    assert!(hall.light.highlights < night.light.highlights, "what the sun is on keeps its colour");
    let again = run(hall.clone(), Some(13.0));
    assert_eq!((again.light.blacks, again.light.highlights, again.mixer), (hall.light.blacks, hall.light.highlights, hall.mixer));
}

/// Haze in the sun lifts the darkest tones: there the shade is pulled down, as much by a second balance, and a photo that
/// has real black keeps its own.
#[test]
fn shade_that_floats_in_the_sun_is_pulled_down() {
    let run = |dark: f32| {
        let (mut s, id) = photo(0.5, [1.0; 3], dark);
        let mut run = |look: DevelopSettings| Input { light: Some(13.0), ..Input::with(&mut s, id, Arc::new(look)).unwrap() }.run().unwrap();
        let once = run(warm_rich());
        assert_eq!(run(once.clone()), once, "a second balance changes nothing");
        once.light
    };
    let (hazy, clear) = (run(0.0), run(0.05));
    assert!(hazy.shadows < clear.shadows, "{hazy:?} {clear:?}");
}

/// Sun or not, white that is blue as shot is the camera's error, and is put right.
#[test]
fn a_blue_cast_in_the_sun_gets_warmer() {
    let (mut s, id) = photo(0.7, [0.9, 1.0, 1.12], 0.0);
    let settings = Input { light: Some(13.0), ..Input::new(&mut s, id).unwrap() }.run().unwrap();
    assert!(settings.wb.temp > 5200.0, "{:?}", settings.wb);
}

/// Flash by day lights the people before a bright sky: the photo keeps the light the camera saw, and the sky may blow.
#[test]
fn flash_by_day_keeps_its_light_and_lets_the_sky_go() {
    let (mut s, id) = photo(0.15, [1.0, 0.96, 0.88], 0.8);
    let mut run = |fill| Input { fill, white_light: f64::from(u8::from(fill)), light: None, ..Input::new(&mut s, id).unwrap() }.run().unwrap();
    let (flash, unknown) = (run(true), run(false));
    assert!(flash.wb.temp > unknown.wb.temp, "{:?} {:?}", flash.wb, unknown.wb);
    assert!(flash.light.exposure > unknown.light.exposure, "{:?} {:?}", flash.light, unknown.light);
}

/// White lamps take the red out of robes, warm ones don't; a second balance adds no more.
#[test]
fn orange_is_redder_by_white_lamps() {
    let run = |cast| {
        let (mut s, id) = photo(0.5, cast, 0.0);
        let mut run = |look: DevelopSettings| Input { light: Some(4.0), ..Input::with(&mut s, id, Arc::new(look)).unwrap() }.run().unwrap();
        let once = run(warm_rich());
        assert_eq!(run(once.clone()).mixer, once.mixer, "a second balance changes nothing");
        once.mixer.orange
    };
    let (white, warm) = (run([1.0; 3]), run([1.0, 0.9, 0.75]));
    assert!(white.hue < warm.hue && white.sat > warm.sat, "{white:?} {warm:?}");
}

/// A flash is a light of its own: the exposure then says nothing about the scene's.
#[test]
fn the_exposure_tells_how_bright_the_light_was() {
    let shot = |shutter: &str, iso| lightcraft_catalog::Meta { aperture: Some(2.8), shutter: shutter.into(), iso: Some(iso), ..Default::default() };
    assert!(light_value(&shot("1/1000", 100)) > light_value(&shot("1/100", 1600)));
    assert_eq!(light_value(&lightcraft_catalog::Meta { flash: Some(true), ..shot("1/200", 400) }), None);
    assert_eq!(light_value(&shot("", 100)), None);
}

/// The sun on one cheek: orange there is a patch, though the rest of the face stays as it is.
#[test]
fn orange_on_one_cheek_is_a_stain() {
    let img = |cheek: [u8; 4]| {
        let data = (0..1600).map(|i| if i % 40 >= 32 { cheek } else { [220, 170, 140, 255] }).collect();
        Rgba8 { width: 40, height: 40, data }
    };
    let (plain, face) = (img([240, 190, 150, 255]), [0.0, 0.0, 1.0, 1.0]);
    assert!(stains_face(&plain, &img([250, 170, 60, 255]), face));
    assert!(!stains_face(&plain, &plain, face));
}
