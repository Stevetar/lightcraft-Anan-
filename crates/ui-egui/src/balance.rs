//! Balance Photo renders a selection off the UI thread and commits one undo step for each photo.
use std::sync::{Arc, atomic::AtomicBool};

use lightcraft_catalog::PhotoId;
use lightcraft_develop::DevelopSettings;
use lightcraft_engine::activity::TaskHandle;
use lightcraft_engine::balance::{self, Input, LABEL};
use serde_json::{Value, json};

use crate::LightcraftApp;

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
        let total = self.inputs.len() as u64;
        let mut done = Completed { library: self.library, settings: Vec::with_capacity(self.inputs.len()), skipped: self.skipped };
        let mut failed = None;
        for (i, input) in self.inputs.into_iter().enumerate() {
            if cancelled() {
                break;
            }
            let (id, before) = (input.id, input.settings.clone());
            // a photo that can't be read (offline, no decoder) is left out, not the whole selection
            match input.run() {
                Ok(d) => done.settings.push((id, before, d)),
                Err(e) => {
                    failed.get_or_insert(e);
                    done.skipped += 1;
                }
            }
            if let Some(p) = progress {
                p.progress(i as u64 + 1, total);
            }
        }
        if cancelled() {
            return Err("Balance Photo cancelled".into());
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
