//! Headless tests of Essentials mode (`view.essentials`, [`crate::essentials`]).

use std::time::Duration;

use serde_json::json;

use crate::headless::Headless;
use crate::menubar::{MenuNode, menu_bar};
use crate::{LightcraftApp, Services};

const T: Duration = Duration::from_secs(20);

fn edit_panel() -> Headless {
    let mut app = LightcraftApp::new(lightcraft_engine::Session::with_demo(), Services::default());
    app.ui.settings.gpu = false;
    // (tall: every section header is on screen)
    let mut h = Headless::new(app, [1400.0, 2400.0], 1.0);
    h.request("ui.set", json!({"view": "detail", "right": "edit"}), T);
    h.settle(Duration::from_secs(120));
    h
}

fn run(h: &mut Headless, command: &str, params: serde_json::Value) -> serde_json::Value {
    let r = h.request("engine.execute", json!({"command": command, "params": params}), T);
    h.step();
    h.step();
    r
}

fn shown(h: &mut Headless, widget: &str) -> bool {
    h.step();
    h.app.widgets.iter().any(|(id, _)| id == widget)
}

fn menu_ids(nodes: &[MenuNode], out: &mut Vec<String>) {
    for n in nodes {
        match n {
            MenuNode::Item { id, .. } => out.push(id.clone()),
            MenuNode::Submenu { children, .. } => menu_ids(children, out),
            MenuNode::Separator => {}
        }
    }
}

fn menus(h: &Headless) -> Vec<String> {
    let mut ids = vec![];
    for (_, nodes) in menu_bar(&h.app) {
        menu_ids(&nodes, &mut ids);
    }
    ids
}

#[test]
fn it_hides_the_specialist_tools_and_brings_them_back() {
    let mut h = edit_panel();
    let everything = menus(&h);
    for id in crate::essentials::HIDDEN {
        assert!(crate::menus::menu_entries(&h.app).iter().any(|e| e.id == *id), "{id} is no menu command");
    }
    assert!(shown(&mut h, "icon:redeye") && shown(&mut h, "icon:people"));

    assert_eq!(run(&mut h, "view.essentials", json!({}))["result"]["on"], true);
    let essentials = menus(&h);
    assert!(crate::essentials::HIDDEN.iter().all(|id| !essentials.iter().any(|m| m == id)), "{essentials:?}");
    for id in ["file.addPhotos", "dialog.export", "edit.undo", "panel.masking", "view.essentials"] {
        assert!(essentials.iter().any(|m| m == id), "{id} is essential");
    }
    for id in ["icon:redeye", "icon:versions", "icon:people", "icon:survey", "icon:discord"] {
        assert!(!shown(&mut h, id), "{id}");
    }
    for id in ["icon:edit", "icon:crop", "icon:remove", "icon:masking", "icon:detail", "icon:import", "button:balance"] {
        assert!(shown(&mut h, id), "{id}");
    }

    run(&mut h, "view.essentials", json!({"on": false}));
    assert_eq!(menus(&h), everything);
    assert!(shown(&mut h, "icon:redeye"));
}

#[test]
fn a_section_the_photo_has_edits_in_stays() {
    let mut h = edit_panel();
    run(&mut h, "view.essentials", json!({"on": true}));
    assert!(shown(&mut h, "section:optics"));
    h.app.ui.open_sections = vec!["detail".into()];
    assert!(shown(&mut h, "denoise:enabled"), "AI Denoise is an everyday tool");
    assert!(!shown(&mut h, "section:calibration") && !shown(&mut h, "section:lensBlur"));
    run(&mut h, "develop.set", json!({"control": "calibration.redHue", "value": 20.0}));
    assert!(shown(&mut h, "section:calibration"), "its edits can be seen and undone");
    assert!(!shown(&mut h, "section:lensBlur"));
}

#[test]
fn an_open_view_keeps_its_button_and_hidden_commands_still_run() {
    let mut h = edit_panel();
    run(&mut h, "view.essentials", json!({"on": true}));
    assert_eq!(run(&mut h, "view.survey", json!({}))["ok"], true);
    assert!(shown(&mut h, "icon:survey"));
    run(&mut h, "view.detail", json!({}));
    assert!(!shown(&mut h, "icon:survey"));
}

#[test]
fn it_lightens_background_work_without_touching_the_saved_settings() {
    let mut h = edit_panel();
    let saved = h.app.ui.settings.background_prep;
    run(&mut h, "view.essentials", json!({"on": true}));
    assert!(!h.app.session.prep_settings().library.previews);
    assert_eq!(h.app.ui.settings.background_prep, saved);
    run(&mut h, "view.essentials", json!({"on": false}));
    assert_eq!(h.app.session.prep_settings(), saved);
}

#[test]
fn a_wrong_parameter_is_refused() {
    let mut h = edit_panel();
    assert_eq!(run(&mut h, "view.essentials", json!({"on": "yes"}))["ok"], false);
    assert!(!h.app.ui.settings.essentials_on());
}
