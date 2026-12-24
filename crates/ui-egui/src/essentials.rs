//! Essentials mode (`view.essentials`, Settings ▸ Interface): the window shows the everyday photo
//! tools only (import, cull, develop, crop, remove, mask, presets, export) and the session does
//! little work ahead of time ([`lightcraft_engine::prep::PrepSettings::light`]), so a modest
//! computer keeps its processor and memory for the photo on screen.
//!
//! It only hides. Every command still runs from its key, the control channel and MCP, and edits
//! made with a hidden tool still render and export; the Edit panel shows a section again for a
//! photo that uses it.

use crate::LightcraftApp;
use crate::state::{RightPanel, ViewMode};

/// The commands Essentials mode leaves out of the menus, the tool strip and the bars.
pub(crate) const HIDDEN: &[&str] = &[
    // views and output beyond grid, detail and compare
    "view.survey",
    "view.people",
    "view.reference",
    "view.secondWindow",
    "view.slideshow",
    "view.slideshowOptions",
    "dialog.slideshowExport",
    "dialog.print",
    "dialog.contactSheet",
    "view.visualizeHdr",
    "view.softProof",
    "view.faceBoxes",
    // merges, analysis and conversions: the heaviest jobs there are
    "dialog.mergeHdr",
    "dialog.mergePanorama",
    "dialog.mergeHdrPanorama",
    "merge.hdrLast",
    "merge.panoramaLast",
    "merge.hdrPanoramaLast",
    "photo.convertToDng",
    "dialog.cull",
    "library.findSimilar",
    "dialog.autoStack",
    "faces.detect",
    // specialist panels and sections
    "panel.redeye",
    "panel.versions",
    "panel.bursts",
    "version.create",
    "section.lensBlur",
    "tool.enablePainting",
    "file.importKeywords",
    "file.exportKeywords",
    // places
    "photo.tagFromTracklog",
    "metadata.reverseGeocode",
    "metadata.downloadPlaceNames",
    // links that are not help
    "app.discord",
    "app.artcraft",
];

/// Whether Essentials mode leaves `id` out now. What is open already stays, so the button that
/// shows where the user is, and closes it, never disappears.
pub(crate) fn hides_command(app: &LightcraftApp, id: &str) -> bool {
    app.ui.settings.essentials_on() && HIDDEN.contains(&id) && !in_use(app, id)
}

fn in_use(app: &LightcraftApp, id: &str) -> bool {
    match id {
        "view.survey" => app.ui.view == ViewMode::Survey,
        "view.people" => app.ui.view == ViewMode::People,
        "view.reference" => app.ui.view == ViewMode::Reference,
        "view.secondWindow" => app.ui.second_window,
        "view.visualizeHdr" => app.ui.hdr_visualize,
        "view.softProof" => app.ui.soft_proof,
        "panel.redeye" => app.ui.right == RightPanel::RedEye,
        "panel.versions" => app.ui.right == RightPanel::Versions,
        "panel.bursts" => app.ui.right == RightPanel::Bursts,
        _ => false,
    }
}
