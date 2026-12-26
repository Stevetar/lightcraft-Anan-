//! Balance Photo renders a selection off the UI thread and commits one undo step for each photo. After a preset (when
//! the setting is on) the photos are balanced the same way: the preset shows at once, and its undo step becomes one for
//! each photo, preset and balance together, when the balance is ready.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use lightcraft_catalog::PhotoId;
use lightcraft_develop::DevelopSettings;
use lightcraft_engine::activity::TaskHandle;
use lightcraft_engine::balance::{self, Input, LABEL};
use serde_json::{Value, json};

use crate::LightcraftApp;

/// The task that balances after a preset; it may run beside [`LABEL`], and once for each preset applied.
const AFTER_PRESET: &str = "Balance after Preset";
/// Photos worked on at once: decoding a raw takes hundreds of MB, and one render already uses several cores.
const WORKERS: usize = 3;

struct Prepared {
    library: u64,
    inputs: Vec<Input>,
    /// Photos left out because they could not be read.
    skipped: usize,
}

struct Completed {
    library: u64,
    /// Each photo's settings as they were read, and balanced.
    settings: Vec<(PhotoId, Arc<DevelopSettings>, DevelopSettings)>,
    skipped: usize,
}

fn prepare(app: &mut LightcraftApp, params: &Value) -> Result<Prepared, String> {
    let ids = app.session.targets(params).map_err(|e| e.to_string())?;
    let (mut inputs, mut skipped) = (Vec::with_capacity(ids.len()), 0);
    for id in ids {
        app.session.catalog.photo(id).ok_or("Balance Photo: no such photo")?;
        match Input::new(&mut app.session, id) {
            Some(input) => inputs.push(input),
            None => skipped += 1,
        }
    }
    Ok(Prepared { library: app.session.library_generation(), inputs, skipped })
}

impl Prepared {
    fn run(self, progress: Option<&TaskHandle>) -> Result<Completed, String> {
        let cancelled = || progress.is_some_and(|p| p.is_cancelled());
        let total = self.inputs.len();
        let queue = Mutex::new(self.inputs.into_iter().enumerate());
        let (results, finished) = (Mutex::new(Vec::with_capacity(total)), AtomicUsize::new(0));
        let work = || {
            while !cancelled() {
                let Some((i, input)) = queue.lock().unwrap_or_else(PoisonError::into_inner).next() else { break };
                let (id, before) = (input.id, input.settings.clone());
                // (a decoder's panic costs its own photo, as an unreadable file does)
                let r = lightcraft_engine::guard::catch("Balance Photo", || input.run()).and_then(|r| r);
                results.lock().unwrap_or_else(PoisonError::into_inner).push((i, id, before, r));
                let n = finished.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(p) = progress {
                    p.progress(n as u64, total as u64);
                }
            }
        };
        if cfg!(target_arch = "wasm32") {
            work();
        } else {
            std::thread::scope(|s| {
                for _ in 1..WORKERS.min(total) {
                    s.spawn(work);
                }
                work();
            });
        }
        if cancelled() {
            return Err("Balance Photo cancelled".into());
        }
        let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
        results.sort_by_key(|r| r.0);
        let mut done = Completed { library: self.library, settings: Vec::with_capacity(total), skipped: self.skipped };
        let mut failed = None;
        for (_, id, before, r) in results {
            // a photo that can't be read (offline, no decoder) is left out, not the whole selection
            match r {
                Ok(d) => done.settings.push((id, before, d)),
                Err(e) => {
                    failed.get_or_insert(e);
                    done.skipped += 1;
                }
            }
        }
        match failed {
            Some(e) if done.settings.is_empty() => Err(e),
            _ => Ok(done),
        }
    }
}

/// What the toast says.
fn apply(app: &mut LightcraftApp, done: Completed) -> Result<String, String> {
    if app.session.library_generation() != done.library {
        return Err("Balance Photo was not applied because the library changed; try again".into());
    }
    // a photo edited meanwhile keeps that edit; the others don't lose their work for it
    let total = done.settings.len();
    let fresh: Vec<_> = done
        .settings
        .into_iter()
        .filter(|(id, before, _)| app.session.develop_of(*id).is_some_and(|now| now == *before))
        .map(|(id, _, d)| (id, d))
        .collect();
    let edited = total - fresh.len();
    // through the command wrapper, so sidecars and the durable save follow as for any edit
    let changed = app.session.execute_fn("develop.balance", |s| Ok(json!(balance::commit(s, fresh)?))).map_err(|e| e.to_string())?;
    let mut said = match changed.as_u64() {
        Some(0) => crate::i18n::tr("Already balanced").to_owned(),
        _ => crate::i18n::tr_format!("Balanced {n} photo(s)", n = changed),
    };
    if edited > 0 {
        said += &format!("; {}", crate::i18n::tr_format!("{n} edited meanwhile, left as they are", n = edited));
    }
    if done.skipped > 0 {
        said += &format!("; {}", crate::i18n::tr_format!("{n} could not be read", n = done.skipped));
    }
    Ok(said)
}

pub(crate) fn command(app: &mut LightcraftApp, params: &Value) -> Result<Value, String> {
    if app.tasks.is_running(LABEL) {
        return Err("Balance Photo is already running".into());
    }
    let prepared = prepare(app, params)?;
    let count = prepared.inputs.len();
    if count == 0 {
        return Err("Balance Photo: no photo that can be balanced".into());
    }
    crate::tasks::spawn_tracked(
        app,
        LABEL,
        "balance",
        Arc::new(AtomicBool::new(false)),
        move |progress| prepared.run(Some(&progress)),
        |app, ctx, result| {
            let said = result.and_then(|done| apply(app, done)).unwrap_or_else(|e| e);
            app.toast(ctx, said);
        },
    )?;
    Ok(json!({"pending": true, "photos": count}))
}

/// `preset.apply` in the app: with `balance`, or the setting when it is left out, the photos are balanced after it.
/// `None`: plainly the engine's.
pub(crate) fn preset(app: &mut LightcraftApp, params: &Value) -> Option<Result<Value, String>> {
    let on = match params.get("balance").filter(|v| !v.is_null()) {
        None => app.ui.settings.balance_presets_on(),
        Some(v) => v.as_bool()?,
    };
    if !on || params.get("amount").and_then(Value::as_f64).is_some_and(|a| a <= 0.0) {
        return None;
    }
    let mut plain = params.clone();
    plain["balance"] = json!(false);
    Some(app.session.execute("preset.apply", &plain).map_err(|e| e.to_string()).and_then(|_| {
        let ids = app.session.targets(&json!({"ids": params.get("ids")})).map_err(|e| e.to_string())?;
        let preset = params.get("id").and_then(Value::as_str).unwrap_or_default();
        Ok(json!({"balancing": after_preset(app, preset, ids)?}))
    }))
}

/// Balances `ids`, which were just given `preset` by the last undo step, in the background. How many there are.
pub(crate) fn after_preset(app: &mut LightcraftApp, preset: &str, ids: Vec<PhotoId>) -> Result<usize, String> {
    let Some(label) = app.session.presets.iter().find(|p| p.id == preset).map(|p| format!("Preset: {}", p.name)) else { return Ok(0) };
    // another preset on the same photos: what an earlier run finds no longer matters
    app.preset_balances.retain(|(photos, stop)| {
        if photos.iter().all(|p| ids.contains(p)) {
            stop.store(true, Ordering::Relaxed);
        }
        !stop.load(Ordering::Relaxed)
    });
    let prepared = prepare(app, &json!({"ids": ids.iter().map(|i| i.0).collect::<Vec<_>>()}))?;
    let count = prepared.inputs.len();
    if count == 0 {
        return Ok(0);
    }
    let stop = Arc::new(AtomicBool::new(false));
    app.preset_balances.push((ids.clone(), stop.clone()));
    let (commits, preset) = (app.session.commits(), preset.to_owned());
    crate::tasks::spawn_tracked(
        app,
        AFTER_PRESET,
        "balance",
        stop.clone(),
        move |progress| prepared.run(Some(&progress)),
        move |app, ctx, result| {
            app.preset_balances.retain(|(_, s)| !Arc::ptr_eq(s, &stop));
            // (stopped, by the user or by the next preset: the preset stays as it is)
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let said = result.and_then(|done| apply_after_preset(app, ctx, &preset, &label, &ids, commits, done)).unwrap_or_else(Some);
            if let Some(said) = said {
                app.toast(ctx, said);
            }
        },
    )?;
    Ok(count)
}

/// What the toast says, if anything: a preset undone or edited meanwhile needs no word.
fn apply_after_preset(
    app: &mut LightcraftApp,
    ctx: &egui::Context,
    preset: &str,
    label: &str,
    ids: &[PhotoId],
    commits: u64,
    done: Completed,
) -> Result<Option<String>, String> {
    let s = &app.session;
    if s.library_generation() != done.library {
        return Ok(None);
    }
    let all_fresh = done.settings.iter().all(|(id, before, _)| s.develop_of(*id).is_some_and(|now| now == *before));
    let last = s.commits() == commits && s.redo.is_empty() && s.interaction.is_none() && s.undo.last().is_some_and(|e| e.label == label);
    if !(all_fresh && last) {
        // ponytail: with another edit on top the balance is a step of its own; folding it into a step further down
        // would take rewriting the undo stack
        return if done.settings.iter().any(|(id, before, _)| s.develop_of(*id).is_some_and(|now| now == *before)) {
            apply(app, done).map(Some)
        } else {
            Ok(None)
        };
    }
    let (n, skipped) = (done.settings.len(), done.skipped);
    let mut balanced: std::collections::HashMap<_, _> = done.settings.into_iter().map(|(id, _, d)| (id, d)).collect();
    let photos: Vec<_> =
        ids.iter().filter_map(|id| Some((*id, balanced.remove(id).or_else(|| s.develop_of(*id).map(|d| (*d).clone()))?))).collect();
    // through the command wrapper, so sidecars and the durable save follow as for any edit
    app.session
        .execute_fn("preset.apply", |s| {
            balance::recommit_preset(s, label, photos)?;
            Ok(Value::Null)
        })
        .map_err(|e| e.to_string())?;
    crate::panels::presets::rebased(ctx, &app.session, preset, ids, commits);
    let mut said = crate::i18n::tr_format!("Balanced {n} photo(s)", n = n);
    if skipped > 0 {
        said += &format!("; {}", crate::i18n::tr_format!("{n} could not be read", n = skipped));
    }
    Ok(Some(said))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn app() -> LightcraftApp {
        let mut app = LightcraftApp::new(lightcraft_engine::Session::with_demo(), crate::Services::default());
        let ids: Vec<u64> = app.session.catalog.photos().filter(|p| !p.is_video()).take(3).map(|p| p.id.0).collect();
        app.session.execute("library.select", &json!({"ids": ids})).unwrap();
        app.session.execute("develop.set", &json!({"control": "light.exposure", "value": -2.0, "ids": ids})).unwrap();
        app
    }

    fn exposures(app: &LightcraftApp) -> Vec<f64> {
        app.session.selected().iter().map(|id| app.session.develop_of(*id).unwrap().light.exposure).collect()
    }

    #[test]
    fn a_selection_is_balanced_in_the_background_with_an_undo_step_per_photo() {
        let mut app = app();
        let before = app.session.commits();
        let reply = app.run("develop.balance", json!({})).unwrap();
        assert_eq!((&reply["pending"], &reply["photos"]), (&json!(true), &json!(3)));
        assert_eq!(app.session.commits(), before, "rendering cannot mutate the UI session");
        assert!(crate::tasks::wait_for(&mut app, &egui::Context::default(), LABEL, std::time::Duration::from_secs(60)));
        assert_eq!(app.session.commits(), before + 3);
        assert!(exposures(&app).iter().all(|e| *e > -2.0), "{:?}", exposures(&app));
    }

    fn wait(app: &mut LightcraftApp) {
        assert!(crate::tasks::wait_for(app, &egui::Context::default(), AFTER_PRESET, std::time::Duration::from_secs(60)));
    }

    #[test]
    fn a_preset_and_its_balance_are_one_undo_step_for_each_photo() {
        let mut app = app();
        let steps = app.session.undo.len();
        app.ui.settings.balance_presets = Some(true);
        let reply = app.run("preset.apply", json!({"id": "lc.golden-hour"})).unwrap();
        assert_eq!(reply["balancing"], 3);
        let plain = exposures(&app);
        wait(&mut app);
        let balanced = exposures(&app);
        assert!(balanced.iter().zip(&plain).all(|(b, p)| b > p), "{plain:?} → {balanced:?}");
        assert_eq!(app.session.undo.len(), steps + 3);
        for left in (0..3).rev() {
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(app.session.catalog.photos().filter(|p| p.develop.light.exposure == balanced[0]).count(), usize::from(left > 0));
        }
        assert_eq!(app.session.catalog.photos().filter(|p| p.develop.light.exposure == -2.0).count(), 3, "back to before the preset");
    }

    #[test]
    fn the_setting_goes_with_essentials_mode_and_balance_overrides_it() {
        let mut app = app();
        assert_eq!(app.run("preset.apply", json!({"id": "lc.golden-hour"})).unwrap().get("balancing"), None);
        app.ui.settings.essentials = Some(true);
        assert_eq!(app.run("preset.apply", json!({"id": "lc.golden-hour", "balance": false})).unwrap().get("balancing"), None);
        assert_eq!(app.run("preset.apply", json!({"id": "lc.golden-hour"})).unwrap()["balancing"], 3);
        wait(&mut app);
    }

    #[test]
    fn a_preset_undone_or_replaced_meanwhile_is_not_brought_back() {
        let mut app = app();
        app.ui.settings.balance_presets = Some(true);
        app.run("preset.apply", json!({"id": "lc.golden-hour"})).unwrap();
        app.run("edit.undo", json!({})).unwrap();
        wait(&mut app);
        assert!(exposures(&app).iter().all(|e| *e == -2.0), "{:?}", exposures(&app));
        app.run("preset.apply", json!({"id": "lc.golden-hour"})).unwrap();
        app.run("preset.apply", json!({"id": "lc.bright-airy"})).unwrap();
        wait(&mut app);
        let label = app.session.undo.last().unwrap().label.clone();
        let name = app.session.presets.iter().find(|p| p.id == "lc.bright-airy").unwrap().name.clone();
        assert_eq!(label, format!("Preset: {name}"));
    }

    #[test]
    fn a_photo_edited_meanwhile_keeps_its_edit_and_another_library_is_left_alone() {
        let mut app = app();
        let done = prepare(&mut app, &json!({})).unwrap().run(None).unwrap();
        let first = app.session.selected()[0].0;
        app.session.execute("develop.set", &json!({"control": "light.exposure", "value": 1.25, "ids": [first]})).unwrap();
        apply(&mut app, done).unwrap();
        let e = exposures(&app);
        assert!(e[0] == 1.25 && e[1..].iter().all(|e| *e > -2.0), "{e:?}");
        let done = prepare(&mut app, &json!({})).unwrap().run(None).unwrap();
        app.session = lightcraft_engine::Session::with_demo();
        assert!(apply(&mut app, done).is_err());
    }
}
