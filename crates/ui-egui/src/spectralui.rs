//! Spectral analysis: rasters chosen from the map compared at points clicked on it. Each point is
//! read on every raster chosen, shown as a table of their bands' values (as an identify tool lists
//! them) and charted against wavelength when every raster gives one for every band, band number
//! otherwise; the chosen bands' histograms are drawn over one another. Rasters stored in other
//! ranges (reflectance as 0–1, 0–10000, 0–2¹⁴) are compared by dividing each by a maximum of its
//! own. A cloud-optimised GeoTIFF read in place is read at its full resolution, its pixel's tile
//! fetched. It is the Workflows pane's Spectral Analysis section, and Identify's pop-up on a pixel
//! of two or more bands adds that pixel to it. After GeoLibre's spectral profile
//! (opengeos/geolibre#1818, MIT): its TypeScript (`cog-spectral-profile.ts` and the NetCDF
//! profile chart) was read for what it does, and this Rust was written anew, no code copied.

use std::sync::{Arc, Weak};

use egui::{Color32, Pos2, Sense, Stroke, Ui, pos2, vec2};
use rustgis_engine::data::raster::Raster;
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::{Tokens, regular, semibold};

/// The most points compared (as the Time Series pane keeps).
pub const MAX_POINTS: usize = 6;

/// The most rasters compared, a colour each.
pub const MAX_LAYERS: usize = 6;

/// The Workflows pane's section it is.
pub const SECTION: &str = "spectral";

/// What map clicks are for while the section picks points: each adds one.
pub const PURPOSE: &str = "spectral";

/// The maxima offered to divide a raster's values by: reflectance stored as 0–1, bytes, 11, 12,
/// 14, 15 and 16-bit counts, and the common 0–10000.
pub const MAXIMA: [(f64, &str); 8] = [
    (1.0, "1"),
    (255.0, "255"),
    (2048.0, "2¹¹ (2,048)"),
    (4096.0, "2¹² (4,096)"),
    (10000.0, "10,000"),
    (16384.0, "2¹⁴ (16,384)"),
    (32768.0, "2¹⁵ (32,768)"),
    (65536.0, "2¹⁶ (65,536)"),
];

/// The share of each end of a histogram left out of its range when tails are trimmed.
const TAIL: f64 = 0.005;

/// How a point's values on a raster were read.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadState {
    /// The file's own pixel.
    Full,
    /// The overview held stands in: the file's pixel couldn't be read.
    Overview,
    /// The overview's value stands in while the file's pixel is fetched.
    Pending,
    /// Nothing was read, and why (outside the raster, say).
    Failed(String),
}

/// A point's values on one raster.
#[derive(Clone, Debug)]
pub struct Read {
    /// The raster's layer.
    pub layer: u32,
    /// The pixels it was read from: a raster edited since is read again.
    read_on: Weak<Raster>,
    pub pixel: Option<(i64, i64)>,
    /// Every band's value (`None` where it has no data).
    pub values: Vec<Option<f64>>,
    pub state: ReadState,
}

/// A point clicked: where, and its values on each raster read.
#[derive(Clone, Debug)]
pub struct Sample {
    /// Its number, from 1: it keeps its colour and marker when an older point goes.
    pub n: u32,
    /// Its colour's place in [`colour`]'s list: the first no other point kept has.
    pub slot: usize,
    pub lon: f64,
    pub lat: f64,
    pub reads: Vec<Read>,
}

impl Sample {
    /// Its values on the raster `layer`, once read.
    pub fn read(&self, layer: u32) -> Option<&Read> {
        self.reads.iter().find(|r| r.layer == layer)
    }
}

/// A raster chosen: its bands, the maximum its values are divided by, and the band whose
/// histogram is drawn.
#[derive(Clone, Debug)]
pub struct Chosen {
    pub id: u32,
    /// Its name now (commands find it by its name).
    pub name: String,
    pub bands: Vec<String>,
    /// Each band's wavelength in nanometres.
    pub wavelengths: Vec<Option<f64>>,
    /// The pixels its bands were taken from.
    read_on: Weak<Raster>,
    /// What its values are divided by to compare them, from its pixel type until changed.
    pub max: f64,
    /// The bands (0-based, in order) whose histograms are drawn.
    pub hist_bands: Vec<usize>,
    /// Its colour's place in [`colour`]'s list.
    pub slot: usize,
}

impl Chosen {
    /// The bands' places along the chart's x axis: their wavelengths when `by_wavelength`, else
    /// their numbers.
    fn xs(&self, by_wavelength: bool) -> Vec<Option<f64>> {
        if by_wavelength { self.wavelengths.clone() } else { (1..=self.bands.len()).map(|b| Some(b as f64)).collect() }
    }

    /// Whether every band has a wavelength.
    fn has_wavelengths(&self) -> bool {
        !self.bands.is_empty() && self.wavelengths.len() == self.bands.len() && self.wavelengths.iter().all(Option::is_some)
    }
}

/// A band's histogram as `raster.histogram` gave it, kept until its raster or band changes.
#[derive(Clone, Debug)]
struct Hist {
    layer: u32,
    band: usize,
    read_on: Weak<Raster>,
    min: f64,
    max: f64,
    counts: Vec<u64>,
    /// The pixels are whole numbers: a bin then stands for the whole values in it, not its width.
    integer: bool,
    overview: bool,
    error: Option<String>,
}

/// The section's state: the rasters chosen, the points read on them, and how they are shown.
#[derive(Default)]
pub struct Spectral {
    pub layers: Vec<Chosen>,
    /// Oldest first.
    pub samples: Vec<Sample>,
    /// The point the table, and the chart of several rasters, show.
    pub selected: Option<u32>,
    /// Each raster's values divided by its maximum.
    pub scale: bool,
    /// The histograms' outer half percent at each end left out of their range.
    pub trim: bool,
    /// The map (its place in the project) the rasters were chosen on.
    map: Option<usize>,
    hists: Vec<Hist>,
    /// The last point's number.
    last: u32,
    /// What the last action said (an error when true).
    pub message: Option<(String, bool)>,
}

impl Spectral {
    /// Empties it: another project, say.
    pub fn clear(&mut self) {
        let (scale, trim) = (self.scale, self.trim);
        *self = Spectral { scale, trim, ..Spectral::default() };
    }

    /// Takes every point off.
    pub fn clear_points(&mut self) {
        self.samples.clear();
        self.selected = None;
        self.message = None;
    }

    /// The point the table shows: the one chosen, else the last.
    pub fn shown(&self) -> Option<&Sample> {
        self.selected.and_then(|n| self.samples.iter().find(|s| s.n == n)).or_else(|| self.samples.last())
    }

    /// Whether the chart is against wavelength: every raster chosen gives one for every band.
    pub fn by_wavelength(&self) -> bool {
        !self.layers.is_empty() && self.layers.iter().all(Chosen::has_wavelengths)
    }

    /// A value as shown: divided by its raster's maximum when scaling.
    fn shown_value(&self, layer: &Chosen, v: f64) -> f64 {
        if self.scale && layer.max > 0.0 { v / layer.max } else { v }
    }
}

/// A colour by slot: a point's (on the map and with one raster) or a raster's (with several).
pub fn colour(t: &Tokens, slot: usize) -> Color32 {
    let colours = [
        t.accent,
        Color32::from_rgb(214, 96, 77),
        Color32::from_rgb(77, 146, 33),
        Color32::from_rgb(118, 42, 131),
        Color32::from_rgb(230, 171, 2),
        Color32::from_rgb(27, 158, 119),
    ];
    colours.get(slot % colours.len()).copied().unwrap_or(t.accent)
}

/// The maximum a raster's values are divided by until changed, from its pixel type: bytes 255,
/// 16-bit integers 2¹⁵ or 2¹⁶, anything else (reflectance stored as floats) 1.
pub fn default_max(data_type: &str) -> f64 {
    match data_type.to_ascii_lowercase().as_str() {
        "byte" | "uint8" => 255.0,
        "int8" => 128.0,
        "uint16" => 65536.0,
        "int16" => 32768.0,
        _ => 1.0,
    }
}

/// The pixels of the layer `id` on the active map (none when it has none).
fn data_of(app: &RustGisApp, id: u32) -> Option<Arc<Raster>> {
    app.session.map().layer(id).and_then(|l| l.raster.as_ref()?.data.clone())
}

/// The rasters of the active map, and the ones left out of them.
pub struct Rasters {
    /// Their layers' ids and names.
    pub list: Vec<(u32, String)>,
    /// Left out because an earlier layer has their name (commands find a layer by its name, so
    /// they would read that one).
    pub shadowed: usize,
    /// Left out because their pixels couldn't be read (their bands aren't known).
    pub unread: usize,
}

/// The rasters of the active map that can be read (see [`Rasters`]).
pub fn rasters(app: &RustGisApp) -> Rasters {
    let map = app.session.map();
    let mut out = Rasters { list: Vec::new(), shadowed: 0, unread: 0 };
    for l in &map.layers {
        let Some(r) = l.raster.as_ref() else { continue };
        match r.data.as_ref() {
            Some(data) if data.band_count() >= 1 => {
                if map.layer_by_name(&l.name).map(|f| f.id) == Some(l.id) {
                    out.list.push((l.id, l.name.clone()));
                } else {
                    out.shadowed += 1;
                }
            }
            Some(_) => {}
            None => out.unread += usize::from(r.error.is_some()),
        }
    }
    out
}

/// Whether Identify's result `info` is a pixel of a raster of two bands or more: its layer's id.
pub fn offered(app: &RustGisApp, info: &Value) -> Option<u32> {
    if info["raster"].as_bool() != Some(true) {
        return None;
    }
    let id = info["layerId"].as_u64().and_then(|id| u32::try_from(id).ok())?;
    let layer = app.session.map().layer(id)?;
    layer.raster.as_ref().and_then(|r| r.data.as_ref()).filter(|r| r.band_count() >= 2).map(|_| id)
}

/// Identify's Spectral Profile button: opens the section with the layer `id` chosen and the point
/// added.
pub fn from_identify(app: &mut RustGisApp, id: u32, at: rustgis_engine::geom::Coord) {
    let Some(name) = app.session.map().layer(id).map(|l| l.name.clone()) else { return };
    // Commands find a raster by its name: an earlier layer sharing it would be read instead.
    if app.session.map().layer_by_name(&name).map(|l| l.id) != Some(id) {
        let text = crate::i18n::fmt(
            "{name}: another layer has this name, so its profile would be read from that one: rename one of them",
            &[("name", &name)],
        );
        app.session.notify(text, true);
        return;
    }
    // Opening the section ends a map pick; with it already shown, Pick Points stays as it is.
    let shown = app.ui.right == Some(crate::RightPane::Workflows) && app.workflow.section == SECTION;
    if !shown && let Err(e) = app.run("ui.pane.workflows", json!({"section": SECTION})) {
        app.session.notify(e, true);
        return;
    }
    choose(app, id);
    add_point(app, at);
}

/// Adds the raster `id` to those compared, unless it is one already or [`MAX_LAYERS`] are.
pub fn choose(app: &mut RustGisApp, id: u32) {
    sync(app);
    if app.workflow.spectral.layers.iter().any(|l| l.id == id) {
        return;
    }
    if app.workflow.spectral.layers.len() >= MAX_LAYERS {
        let n = MAX_LAYERS.to_string();
        app.workflow.spectral.message = Some((crate::i18n::fmt("Up to {n} rasters are compared: take one off first.", &[("n", &n)]), true));
        return;
    }
    let Some(data) = data_of(app, id) else { return };
    let Some(name) = app.session.map().layer(id).map(|l| l.name.clone()) else { return };
    let sp = &mut app.workflow.spectral;
    let slot = (0..MAX_LAYERS).find(|k| sp.layers.iter().all(|l| l.slot != *k)).unwrap_or(0);
    sp.layers.push(Chosen {
        id,
        name,
        bands: data.bands.iter().map(|b| b.name.clone()).collect(),
        wavelengths: data.bands.iter().map(|b| b.wavelength).collect(),
        read_on: Arc::downgrade(&data),
        // Reflectance on a known scale (a Maxar image's sidecar, fractions) is divided by it.
        max: rustgis_engine::map::raster::reflectance_max(&data).unwrap_or_else(|| default_max(&data.data_type)),
        hist_bands: vec![0],
        slot,
    });
}

/// Takes the raster `id` off those compared, with its values at the points.
pub fn unchoose(app: &mut RustGisApp, id: u32) {
    let sp = &mut app.workflow.spectral;
    sp.layers.retain(|l| l.id != id);
    sp.hists.retain(|h| h.layer != id);
    for s in &mut sp.samples {
        s.reads.retain(|r| r.layer != id);
    }
}

/// Adds a point, the oldest going past [`MAX_POINTS`], and reads it on every raster chosen.
pub fn add_point(app: &mut RustGisApp, at: rustgis_engine::geom::Coord) {
    sync(app);
    let sp = &mut app.workflow.spectral;
    sp.last += 1;
    // The oldest goes first, so the new point may take its colour.
    let excess = (sp.samples.len() + 1).saturating_sub(MAX_POINTS);
    sp.samples.drain(..excess.min(sp.samples.len()));
    let slot = (0..MAX_POINTS).find(|k| sp.samples.iter().all(|s| s.slot != *k)).unwrap_or(0);
    sp.samples.push(Sample { n: sp.last, slot, lon: at.x, lat: at.y, reads: Vec::new() });
    sp.selected = Some(sp.last);
    sp.message = (excess > 0).then(|| {
        let n = MAX_POINTS.to_string();
        (crate::i18n::fmt("Up to {n} points are compared: the oldest one was taken off.", &[("n", &n)]), false)
    });
    read_missing(app);
}

/// Keeps the rasters chosen in step with the map: another map shown starts again; a raster
/// removed (or no longer read) is taken off, and said; one renamed is followed; one whose pixels
/// changed is read again.
pub fn sync(app: &mut RustGisApp) {
    let active = app.session.project.active_map;
    let sp = &app.workflow.spectral;
    if sp.map.is_some_and(|m| m != active) && (!sp.layers.is_empty() || !sp.samples.is_empty()) {
        let n = sp.samples.len().to_string();
        let (scale, trim) = (sp.scale, sp.trim);
        app.workflow.spectral = Spectral { scale, trim, ..Spectral::default() };
        app.workflow.spectral.message = Some((
            crate::i18n::fmt("Another map is shown: the rasters and {n} point(s) read on the one before were taken off.", &[("n", &n)]),
            false,
        ));
    }
    app.workflow.spectral.map = Some(active);
    let mut gone = Vec::new();
    let mut now: Vec<(u32, Option<(String, Arc<Raster>)>)> = Vec::new();
    for l in &app.workflow.spectral.layers {
        let found = app.session.map().layer(l.id).and_then(|layer| Some((layer.name.clone(), layer.raster.as_ref()?.data.clone()?)));
        now.push((l.id, found));
    }
    let sp = &mut app.workflow.spectral;
    for (id, found) in now {
        let Some(chosen) = sp.layers.iter_mut().find(|l| l.id == id) else { continue };
        match found {
            None => gone.push((id, chosen.name.clone())),
            Some((name, data)) => {
                chosen.name = name;
                if !Weak::ptr_eq(&chosen.read_on, &Arc::downgrade(&data)) {
                    chosen.bands = data.bands.iter().map(|b| b.name.clone()).collect();
                    chosen.wavelengths = data.bands.iter().map(|b| b.wavelength).collect();
                    let n = chosen.bands.len();
                    chosen.hist_bands.retain(|b| *b < n);
                    chosen.read_on = Arc::downgrade(&data);
                }
            }
        }
    }
    if !gone.is_empty() {
        let names: Vec<String> = gone.iter().map(|(_, n)| n.clone()).collect();
        for (id, _) in &gone {
            sp.layers.retain(|l| l.id != *id);
            sp.hists.retain(|h| h.layer != *id);
            for s in &mut sp.samples {
                s.reads.retain(|r| r.layer != *id);
            }
        }
        let names = names.join(", ");
        sp.message = Some((crate::i18n::fmt("{names} taken off: removed, or its pixels can't be read.", &[("names", &names)]), false));
    }
    // Values read on pixels since changed are read again.
    let fresh: Vec<(u32, Weak<Raster>)> = sp.layers.iter().map(|l| (l.id, l.read_on.clone())).collect();
    for s in &mut sp.samples {
        s.reads.retain(|r| fresh.iter().any(|(id, on)| *id == r.layer && Weak::ptr_eq(on, &r.read_on)));
    }
}

/// Reads each point on each raster chosen it hasn't been read on, and again those whose
/// full-resolution pixel is on its way. Returns whether any still is.
pub fn read_missing(app: &mut RustGisApp) -> bool {
    let sp = &app.workflow.spectral;
    let mut jobs = Vec::new();
    for (i, s) in sp.samples.iter().enumerate() {
        for l in &sp.layers {
            let due = s.read(l.id).is_none_or(|r| r.state == ReadState::Pending);
            // A raster another layer's name shadows isn't read: commands would read that one.
            let reachable = app.session.map().layer_by_name(&l.name).map(|f| f.id) == Some(l.id);
            if due && reachable {
                jobs.push((i, l.id, l.name.clone(), l.read_on.clone(), s.lon, s.lat));
            }
        }
    }
    let mut pending = false;
    for (i, id, name, read_on, lon, lat) in jobs {
        let read = match app.run("raster.spectral", json!({"layer": name, "lon": lon, "lat": lat})) {
            Ok(v) => {
                let state = if v["pending"].as_bool() == Some(true) {
                    ReadState::Pending
                } else if v["fullResolution"].as_bool() == Some(false) {
                    ReadState::Overview
                } else {
                    ReadState::Full
                };
                let pixel = v["pixel"][0].as_i64().zip(v["pixel"][1].as_i64());
                let values = v["values"].as_array().into_iter().flatten().map(Value::as_f64).collect();
                Read { layer: id, read_on, pixel, values, state }
            }
            Err(e) => Read { layer: id, read_on, pixel: None, values: Vec::new(), state: ReadState::Failed(e) },
        };
        pending |= read.state == ReadState::Pending;
        if let Some(s) = app.workflow.spectral.samples.get_mut(i) {
            s.reads.retain(|r| r.layer != id);
            s.reads.push(read);
        }
    }
    pending
}

/// Every band's histogram of each raster chosen, from `raster.histogram`, asked for once a raster
/// (and again when its pixels change).
fn fetch_hists(app: &mut RustGisApp) {
    let sp = &app.workflow.spectral;
    let jobs: Vec<(u32, String, Weak<Raster>)> = sp
        .layers
        .iter()
        .filter(|l| !sp.hists.iter().any(|h| h.layer == l.id && Weak::ptr_eq(&h.read_on, &l.read_on)))
        .map(|l| (l.id, l.name.clone(), l.read_on.clone()))
        .collect();
    for (id, name, read_on) in jobs {
        let hists: Vec<Hist> = match app.run("raster.histogram", json!({"layer": name})) {
            Ok(v) => {
                let integer = v["dataType"].as_str().is_some_and(|d| !d.to_ascii_lowercase().starts_with("float"));
                let overview = !v["overviewOf"].is_null();
                let bands = v["bands"].as_array().into_iter().flatten().enumerate();
                bands
                    .map(|(band, b)| Hist {
                        layer: id,
                        band,
                        read_on: read_on.clone(),
                        min: b["min"].as_f64().unwrap_or(0.0),
                        max: b["max"].as_f64().unwrap_or(0.0),
                        counts: b["counts"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect(),
                        integer,
                        overview,
                        error: None,
                    })
                    .collect()
            }
            Err(e) => {
                vec![Hist {
                    layer: id,
                    band: 0,
                    read_on,
                    min: 0.0,
                    max: 0.0,
                    counts: Vec::new(),
                    integer: false,
                    overview: false,
                    error: Some(e),
                }]
            }
        };
        let sp = &mut app.workflow.spectral;
        sp.hists.retain(|h| h.layer != id);
        sp.hists.extend(hists);
    }
}

/// The section: the rasters, Pick Points, the table, chart and histograms.
pub fn section(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Spectral analysis")).font(semibold(12.5)));
    ui.add_space(2.0);
    sync(app);
    let Rasters { list, shadowed, unread } = rasters(app);
    if shadowed > 0 {
        let n = shadowed.to_string();
        let text = crate::i18n::fmt("{n} raster(s) left out: another layer has the same name. Rename them to chart them.", &[("n", &n)]);
        ui.label(egui::RichText::new(text).small().color(t.red));
    }
    if unread > 0 {
        let n = unread.to_string();
        let text = crate::i18n::fmt("{n} raster(s) couldn't be read, so they are left out.", &[("n", &n)]);
        ui.label(egui::RichText::new(text).small().color(t.red));
    }
    if list.is_empty() {
        ui.label(egui::RichText::new(tl!("Add a raster first, such as a Landsat or Sentinel-2 scene.")).weak().small());
        if let Some((text, _)) = &app.workflow.spectral.message {
            ui.label(egui::RichText::new(text.as_str()).small().color(t.text_dim));
        }
        // With nothing to read, picking ends: a click would be taken and go nowhere.
        if app.workflow.pick.as_ref().is_some_and(|p| p.purpose == PURPOSE) {
            app.workflow.pick = None;
        }
        return;
    }
    // With none chosen yet, the first is.
    if app.workflow.spectral.layers.is_empty()
        && app.workflow.spectral.samples.is_empty()
        && let Some((id, _)) = list.first()
    {
        choose(app, *id);
    }
    layer_list(app, ui, t, &list);
    // Points clicked on the map while picking: each is read, and picking goes on.
    let clicked = match &mut app.workflow.pick {
        Some(pick) if pick.purpose == PURPOSE => std::mem::take(&mut pick.points),
        _ => Vec::new(),
    };
    for c in clicked {
        add_point(app, c);
    }
    if read_missing(app) {
        // The file's pixel is on its way: asked again shortly.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    fetch_hists(app);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let picking = app.workflow.pick.as_ref().is_some_and(|p| p.purpose == PURPOSE);
        if ui
            .selectable_label(picking, tl!("Pick Points"))
            .on_hover_text(tl!("Each click on the map adds a point, until you click this again."))
            .clicked()
        {
            app.workflow.pick =
                if picking { None } else { Some(crate::analysispane::Pick { purpose: PURPOSE, needed: 1, points: Vec::new() }) };
        }
        if !app.workflow.spectral.samples.is_empty() {
            if ui.button(tl!("Clear")).clicked() {
                app.workflow.spectral.clear_points();
            }
            #[cfg(not(target_arch = "wasm32"))]
            if ui.button(tl!("Export CSV…")).clicked()
                && let Some(path) = crate::dialogs::pick_save("spectral_profile.csv", &["csv"], tl!("Spectral profile"))
            {
                let sp = &mut app.workflow.spectral;
                sp.message = Some(match std::fs::write(&path, csv(sp)) {
                    Ok(()) => (crate::i18n::fmt("Saved {path}", &[("path", &path)]), false),
                    Err(e) => (crate::i18n::fmt("{path}: {error}", &[("path", &path), ("error", &e.to_string())]), true),
                });
            }
        }
    });
    if let Some((text, error)) = &app.workflow.spectral.message {
        let colour = if *error { t.red } else { t.text_dim };
        ui.label(egui::RichText::new(text.as_str()).small().color(colour));
    }
    let sp = &app.workflow.spectral;
    if sp.samples.is_empty() {
        ui.label(
            egui::RichText::new(tl!(
                "Pick points on the map, or click a pixel with Explore and press Spectral Profile in its pop-up, to read every band of each raster there."
            ))
            .weak()
            .small(),
        );
    } else {
        point_list(app, ui, t);
        let sp = &app.workflow.spectral;
        chart(sp, ui, t);
        table(sp, ui, t);
    }
    let sp = &app.workflow.spectral;
    if !sp.layers.is_empty() {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(tl!("Histograms")).font(semibold(11.5)));
        histograms(&app.workflow.spectral, ui, t);
        ui.checkbox(&mut app.workflow.spectral.trim, tl!("Leave out the outer 0.5% at each end"))
            .on_hover_text(tl!("Fill values and saturated pixels far from the rest no longer squeeze the histograms into a corner."));
    }
}

/// The rasters, each with a box to compare it, and for those compared: their colour, the band
/// whose histogram is drawn, and (when scaling) the maximum their values are divided by.
fn layer_list(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, list: &[(u32, String)]) {
    ui.label(egui::RichText::new(tl!("Rasters compared")).small().color(t.text_dim));
    let mut toggled = None;
    for (id, name) in list {
        let chosen = app.workflow.spectral.layers.iter().find(|l| l.id == *id).cloned();
        ui.horizontal(|ui| {
            let mut on = chosen.is_some();
            let text = egui::RichText::new(name.as_str()).small();
            let text = if on { text.strong() } else { text.color(t.text_dim) };
            if ui.checkbox(&mut on, text).on_hover_text(tl!("Compare this raster")).changed() {
                toggled = Some((*id, on));
            }
            if let Some(c) = &chosen {
                let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().rect_filled(rect, 2.0, colour(t, c.slot));
            }
        });
        let Some(c) = chosen else { continue };
        ui.horizontal_wrapped(|ui| {
            ui.add_space(22.0);
            let label = match c.hist_bands.as_slice() {
                [] => tl!("No bands").to_string(),
                [b] => c.bands.get(*b).cloned().unwrap_or_default(),
                all if all.len() == c.bands.len() => tl!("All bands").to_string(),
                some => crate::i18n::fmt("{n} bands", &[("n", &some.len().to_string())]),
            };
            // Stays open as bands are ticked.
            egui::ComboBox::from_id_salt(("sp_hist", c.id))
                .selected_text(egui::RichText::new(label).small())
                .width(110.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    let Some(l) = app.workflow.spectral.layers.iter_mut().find(|l| l.id == c.id) else { return };
                    ui.horizontal(|ui| {
                        if ui.button(tl!("All bands")).clicked() {
                            l.hist_bands = (0..l.bands.len()).collect();
                        }
                        if ui.button(tl!("None")).clicked() {
                            l.hist_bands.clear();
                        }
                    });
                    for (b, n) in c.bands.iter().enumerate() {
                        let mut on = l.hist_bands.contains(&b);
                        if ui.checkbox(&mut on, n.as_str()).changed() {
                            l.hist_bands.retain(|x| *x != b);
                            if on {
                                l.hist_bands.push(b);
                                l.hist_bands.sort_unstable();
                            }
                        }
                    }
                })
                .response
                .on_hover_text(tl!("The bands whose histograms are drawn"));
        });
        if !app.workflow.spectral.scale {
            continue;
        }
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            {
                ui.label(egui::RichText::new(tl!("÷")).small());
                let label =
                    MAXIMA.iter().find(|(v, _)| *v == c.max).map(|(_, l)| (*l).to_string()).unwrap_or_else(|| tl!("Other").to_string());
                egui::ComboBox::from_id_salt(("sp_max", c.id))
                    .selected_text(egui::RichText::new(label).small())
                    .width(90.0)
                    .show_ui(ui, |ui| {
                        for (v, l) in MAXIMA {
                            if ui.selectable_label(c.max == v, l).clicked()
                                && let Some(x) = app.workflow.spectral.layers.iter_mut().find(|x| x.id == c.id)
                            {
                                x.max = v;
                            }
                        }
                    })
                    .response
                    .on_hover_text(tl!("The maximum this raster's values are divided by, so it reads 0 to 1"));
                if let Some(x) = app.workflow.spectral.layers.iter_mut().find(|x| x.id == c.id) {
                    ui.add(egui::DragValue::new(&mut x.max).range(1e-9..=1e12).speed(1.0)).on_hover_text(tl!("Another maximum"));
                }
            }
        });
    }
    match toggled {
        Some((id, true)) => choose(app, id),
        Some((id, false)) => unchoose(app, id),
        None => {}
    }
    if !app.workflow.spectral.layers.is_empty() {
        ui.checkbox(&mut app.workflow.spectral.scale, tl!("Scale each raster to 0–1"))
            .on_hover_text(tl!("Divides each raster's values by a maximum of its own (2¹⁴ for 14-bit counts, 10,000 for reflectance stored ×10,000), so rasters stored in other ranges compare."));
    }
}

/// The points, in their colours: clicking one shows it in the table, × takes it off.
fn point_list(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let (mut remove, mut pick) = (None, None);
    let shown = app.workflow.spectral.shown().map(|s| s.n);
    let one = app.workflow.spectral.layers.len() <= 1;
    ui.add_space(4.0);
    for (i, s) in app.workflow.spectral.samples.iter().enumerate() {
        ui.horizontal(|ui| {
            let c = if one || shown == Some(s.n) { colour(t, s.slot) } else { t.text_dim };
            let (n, lon, lat) = (s.n.to_string(), format!("{:.5}", s.lon), format!("{:.5}", s.lat));
            let text = crate::i18n::fmt("● {n}  {lon}°, {lat}°", &[("n", &n), ("lon", &lon), ("lat", &lat)]);
            if ui
                .selectable_label(shown == Some(s.n), egui::RichText::new(text).small().color(c))
                .on_hover_text(tl!("Show this point"))
                .clicked()
            {
                pick = Some(s.n);
            }
            if ui
                .add(egui::Button::new(egui::RichText::new(tl!("×")).small()).frame(false))
                .on_hover_text(tl!("Take this point off"))
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    let sp = &mut app.workflow.spectral;
    if let Some(n) = pick {
        sp.selected = Some(n);
    }
    if let Some(i) = remove {
        sp.samples.remove(i);
        // What the last point added said is no longer about these points.
        sp.message = None;
    }
}

/// The shown point's values, as an identify tool lists them: a raster's name, its pixel and how it
/// was read, then a row a band with its wavelength, value and (when scaling) the scaled value.
fn table(sp: &Spectral, ui: &mut Ui, t: &Tokens) {
    let Some(s) = sp.shown() else { return };
    ui.add_space(6.0);
    let n = s.n.to_string();
    ui.label(egui::RichText::new(crate::i18n::fmt("Point {n}", &[("n", &n)])).font(semibold(11.5)));
    let fmt = value_text;
    egui::Grid::new("sp_table").striped(true).spacing(vec2(10.0, 2.0)).show(ui, |ui| {
        for h in [tl!("Band"), tl!("nm"), tl!("Value")] {
            ui.label(egui::RichText::new(h).small().strong());
        }
        if sp.scale {
            ui.label(egui::RichText::new(tl!("Scaled")).small().strong());
        }
        ui.end_row();
        for l in &sp.layers {
            let read = s.read(l.id);
            let how = match read.map(|r| &r.state) {
                Some(ReadState::Full) => read.and_then(|r| r.pixel).map(|(c, r)| {
                    let (c, r) = (c.to_string(), r.to_string());
                    crate::i18n::fmt("pixel {col}, {row}", &[("col", &c), ("row", &r)])
                }),
                Some(ReadState::Overview) => Some(tl!("from its overview, not the file's pixel").to_string()),
                Some(ReadState::Pending) => Some(tl!("reading the file's pixel…").to_string()),
                Some(ReadState::Failed(e)) => Some(e.clone()),
                None => Some(tl!("not read").to_string()),
            };
            ui.label(egui::RichText::new(l.name.as_str()).small().strong().color(colour(t, l.slot)));
            ui.label("");
            ui.label(egui::RichText::new(how.unwrap_or_default()).small().color(t.text_dim));
            if sp.scale {
                ui.label(egui::RichText::new(crate::i18n::fmt("÷ {max}", &[("max", &l.max.to_string())])).small().color(t.text_dim));
            }
            ui.end_row();
            let Some(read) = read.filter(|r| !matches!(r.state, ReadState::Failed(_))) else { continue };
            for (b, name) in l.bands.iter().enumerate() {
                ui.label(egui::RichText::new(name.as_str()).small());
                ui.label(
                    egui::RichText::new(l.wavelengths.get(b).copied().flatten().map(fmt).unwrap_or_default()).small().color(t.text_dim),
                );
                let v = read.values.get(b).copied().flatten();
                let approx = if matches!(read.state, ReadState::Full) { "" } else { "≈ " };
                let raw = v.map_or_else(|| tl!("no data").to_string(), |v| format!("{approx}{}", fmt(v)));
                ui.label(egui::RichText::new(raw).small().monospace());
                if sp.scale {
                    ui.label(
                        egui::RichText::new(v.map(|v| format!("{:.4}", sp.shown_value(l, v))).unwrap_or_default()).small().monospace(),
                    );
                }
                ui.end_row();
            }
        }
    });
}

/// A pixel's value as the table writes it: a whole number as it is, a fraction to five places
/// without trailing zeros (reflectance stored as 0–1 would read 0.04 at two).
fn value_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let text = format!("{v:.5}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A line on a chart: its colour and name, and its points (a band each: x, value, the band's
/// name and wavelength).
struct Series {
    colour: Color32,
    name: String,
    pts: Vec<(f64, Option<f64>, String, Option<f64>)>,
}

/// The lines charted: with one raster, a line a point through its bands; with several, a line a
/// raster through the shown point's bands.
fn series(sp: &Spectral, t: &Tokens) -> Vec<Series> {
    let by_wavelength = sp.by_wavelength();
    let line = |l: &Chosen, s: &Sample, colour: Color32, name: String| {
        let xs = l.xs(by_wavelength);
        let read = s.read(l.id).filter(|r| !matches!(r.state, ReadState::Failed(_)));
        let mut pts: Vec<(f64, Option<f64>, String, Option<f64>)> = xs
            .iter()
            .enumerate()
            .filter_map(|(b, x)| {
                let v = read.and_then(|r| r.values.get(b).copied().flatten()).map(|v| sp.shown_value(l, v));
                Some((((*x)?), v, l.bands.get(b).cloned().unwrap_or_default(), l.wavelengths.get(b).copied().flatten()))
            })
            .collect();
        // The bands in the order of the axis: a stack written red, green, blue draws no zigzag.
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        Series { colour, name, pts }
    };
    match sp.layers.as_slice() {
        [l] => sp.samples.iter().map(|s| line(l, s, colour(t, s.slot), crate::i18n::fmt("● {n}", &[("n", &s.n.to_string())]))).collect(),
        layers => match sp.shown() {
            Some(s) => layers.iter().map(|l| line(l, s, colour(t, l.slot), l.name.clone())).collect(),
            None => Vec::new(),
        },
    }
}

/// The range a chart axis is drawn over: `lo` to `hi`, or one either side of a single value, so a
/// flat profile is drawn across the middle.
fn scale(lo: f64, hi: f64) -> (f64, f64) {
    if hi > lo { (lo, hi) } else { (lo - 1.0, hi + 1.0) }
}

/// The values written beside the chart: the highest and lowest read, or the one value when every
/// point gives the same.
fn value_labels(lo: f64, hi: f64) -> Vec<f64> {
    if hi > lo { vec![hi, lo] } else { vec![lo] }
}

/// The x axis' title: the wavelengths the bands span (one when they share it), or their numbers.
fn axis_label(x0: f64, x1: f64, by_wavelength: bool) -> String {
    let fmt = |v: f64| rustgis_engine::map::symbology::fmt_num(v);
    if !by_wavelength {
        crate::i18n::fmt("Bands {from}–{to}", &[("from", &fmt(x0)), ("to", &fmt(x1))])
    } else if x1 > x0 {
        crate::i18n::fmt("Wavelength {from}–{to} nm", &[("from", &fmt(x0)), ("to", &fmt(x1))])
    } else {
        crate::i18n::fmt("Wavelength {nm} nm", &[("nm", &fmt(x0))])
    }
}

/// The profile chart: [`series`]' lines, gaps where a band has no data; hovering shows the band
/// nearest the pointer and each line's value there.
fn chart(sp: &Spectral, ui: &mut Ui, t: &Tokens) {
    let lines = series(sp, t);
    let all = lines.iter().flat_map(|s| s.pts.iter());
    let (x0, x1) = all.clone().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
    let (lo, hi) = all.filter_map(|p| p.1).fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(v), b.max(v)));
    if !(x0.is_finite() && lo.is_finite()) {
        ui.label(egui::RichText::new(tl!("No data at the points picked yet.")).weak().small());
        return;
    }
    let labels = value_labels(lo, hi);
    let axis = axis_label(x0, x1, sp.by_wavelength());
    let ((x0, x1), (lo, hi)) = (scale(x0, x1), scale(lo, hi));
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 190.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, t.canvas);
    let fmt = |v: f64| if sp.scale { format!("{v:.3}") } else { rustgis_engine::map::symbology::fmt_num(v) };
    // A gutter on the left for the values at the top and bottom, clear of the lines, and room for
    // the axis' range under it.
    let gutter = labels.iter().map(|v| crate::widgets::text_w(ui, &fmt(*v), regular(10.0))).fold(0.0_f32, f32::max) + 12.0;
    let plot = egui::Rect::from_min_max(rect.min + vec2(gutter, 12.0), rect.max - vec2(12.0, 30.0));
    let to = |x: f64, v: f64| {
        pos2(plot.min.x + ((x - x0) / (x1 - x0)) as f32 * plot.width(), plot.max.y - ((v - lo) / (hi - lo)) as f32 * plot.height())
    };
    let mut ticks: Vec<f64> = lines.iter().flat_map(|s| s.pts.iter().map(|p| p.0)).collect();
    ticks.sort_by(f64::total_cmp);
    ticks.dedup();
    for x in &ticks {
        let px = to(*x, lo).x;
        painter.line_segment([pos2(px, plot.max.y + 2.0), pos2(px, plot.max.y + 6.0)], Stroke::new(1.0, t.text_dim));
    }
    painter.line_segment([pos2(plot.min.x, plot.max.y + 2.0), pos2(plot.max.x, plot.max.y + 2.0)], Stroke::new(1.0, t.border_strong));
    for s in &lines {
        // Runs between bands with no data, so a gap shows as one.
        let mut runs: Vec<Vec<Pos2>> = vec![Vec::new()];
        for (x, v, _, _) in &s.pts {
            match v {
                Some(v) => runs.last_mut().into_iter().for_each(|r| r.push(to(*x, *v))),
                None if runs.last().is_some_and(|r| !r.is_empty()) => runs.push(Vec::new()),
                None => {}
            }
        }
        for run in runs.into_iter().filter(|r| !r.is_empty()) {
            for p in &run {
                painter.circle_filled(*p, 2.5, s.colour);
            }
            if run.len() > 1 {
                painter.add(egui::Shape::line(run, Stroke::new(1.6, s.colour)));
            }
        }
    }
    for v in &labels {
        painter.text(pos2(plot.min.x - 6.0, to(x0, *v).y), egui::Align2::RIGHT_CENTER, fmt(*v), regular(10.0), t.text_dim);
    }
    painter.text(rect.center_bottom() + vec2(0.0, -4.0), egui::Align2::CENTER_BOTTOM, axis, regular(10.0), t.text_dim);
    // Hovering: the place nearest the pointer, marked, and each line's band and value there.
    let near = resp
        .hover_pos()
        .and_then(|pos| ticks.iter().copied().min_by(|a, b| (to(*a, lo).x - pos.x).abs().total_cmp(&(to(*b, lo).x - pos.x).abs())));
    if let Some(x) = near {
        let px = to(x, lo).x;
        painter.line_segment([pos2(px, plot.min.y), pos2(px, plot.max.y)], Stroke::new(1.0, t.text_dim));
        resp.on_hover_ui_at_pointer(|ui| {
            for s in &lines {
                for (_, v, band, nm) in s.pts.iter().filter(|p| p.0 == x) {
                    let v = v.map_or_else(|| tl!("no data").to_string(), fmt);
                    let text = match nm {
                        Some(nm) => crate::i18n::fmt(
                            "{line}  {band} ({nm} nm): {v}",
                            &[("line", &s.name), ("band", band), ("nm", &fmt(*nm)), ("v", &v)],
                        ),
                        None => crate::i18n::fmt("{line}  {band}: {v}", &[("line", &s.name), ("band", band), ("v", &v)]),
                    };
                    ui.label(egui::RichText::new(text).small().color(s.colour));
                }
            }
        });
    }
}

/// The range of a histogram's counts, as values: from `min` to `max`, or, trimming, without the
/// outer [`TAIL`] of its pixels at each end.
fn hist_range(h: &Hist, trim: bool) -> (f64, f64) {
    let n = h.counts.len();
    let total: u64 = h.counts.iter().sum();
    if !trim || n == 0 || total == 0 || h.max <= h.min {
        return (h.min, h.max);
    }
    let cut = (total as f64 * TAIL) as u64;
    let (mut lo, mut hi) = (0usize, n - 1);
    let mut seen = 0u64;
    for (i, c) in h.counts.iter().enumerate() {
        seen += c;
        if seen > cut {
            lo = i;
            break;
        }
    }
    seen = 0;
    for (i, c) in h.counts.iter().enumerate().rev() {
        seen += c;
        if seen > cut {
            hi = i;
            break;
        }
    }
    (bin_edges(h, lo).0, bin_edges(h, hi.max(lo)).1)
}

/// The values bin `i` of a histogram counts, from and up to: the statistics count a value in the
/// bin whose centre is nearest, the centres evenly from `min` to `max`, so the first and last bins
/// are half as wide.
fn bin_edges(h: &Hist, i: usize) -> (f64, f64) {
    let step = (h.max - h.min) / (h.counts.len().max(2) - 1) as f64;
    let centre = h.min + i as f64 * step;
    ((centre - step / 2.0).max(h.min), (centre + step / 2.0).min(h.max))
}

/// What bin `i` of a histogram stands for, in values: its width, or for whole-number pixels the
/// count of whole values in it. Bins narrower than two then hold one whole value or two by turns,
/// and drawn by their width would rise and fall like a comb.
fn bin_span(h: &Hist, i: usize) -> f64 {
    let (a, b) = bin_edges(h, i);
    if !h.integer {
        return b - a;
    }
    // The last bin holds the maximum too.
    let last = i + 1 == h.counts.len();
    let whole = if last { (b + 1e-9).floor() - (a - 1e-9).ceil() + 1.0 } else { (b - 1e-9).ceil() - (a - 1e-9).ceil() };
    if whole >= 1.0 { whole } else { b - a }
}

/// A histogram drawn: its raster and band, what its values are multiplied by, and how its line
/// is told from the others.
struct Curve<'a> {
    layer: &'a Chosen,
    hist: &'a Hist,
    k: f64,
    colour: Color32,
    /// Its dashes' and gaps' lengths; a whole line when `None`.
    dash: Option<(f32, f32)>,
}

impl Curve<'_> {
    fn band(&self) -> &str {
        self.layer.bands.get(self.hist.band).map_or("", String::as_str)
    }
}

/// The dashes that tell a raster's bands apart when rasters have the colours: the first band
/// drawn whole.
const DASHES: [Option<(f32, f32)>; 5] = [None, Some((6.0, 3.0)), Some((2.0, 3.0)), Some((11.0, 3.0)), Some((4.0, 7.0))];

/// The colour a band of light of `nm` nanometres is drawn in, where one raster's bands have the
/// colours: its own in the visible range, a dark red in the near infrared and a brown past it.
fn wavelength_colour(nm: f64) -> Color32 {
    match nm {
        n if n < 450.0 => Color32::from_rgb(118, 42, 131),
        n if n < 500.0 => Color32::from_rgb(33, 102, 172),
        n if n < 580.0 => Color32::from_rgb(77, 146, 33),
        n if n < 620.0 => Color32::from_rgb(230, 171, 2),
        n if n < 750.0 => Color32::from_rgb(214, 47, 39),
        n if n < 1400.0 => Color32::from_rgb(128, 0, 38),
        _ => Color32::from_rgb(140, 81, 10),
    }
}

/// The histograms drawn: each raster chosen's bands chosen that have pixels. With one raster a
/// band has a colour of its own (its wavelength's when the file gives every band one, bands that
/// share a colour differing by their dashes); with several a raster has the colour, and its bands
/// differ by their dashes.
fn curves<'a>(sp: &'a Spectral, t: &Tokens) -> Vec<Curve<'a>> {
    let by_band = sp.layers.len() <= 1;
    let mut out: Vec<Curve<'a>> = Vec::new();
    for l in &sp.layers {
        let k = if sp.scale && l.max > 0.0 { 1.0 / l.max } else { 1.0 };
        for (place, b) in l.hist_bands.iter().enumerate() {
            let Some(h) = sp.hists.iter().find(|h| h.layer == l.id && h.band == *b && h.error.is_none()) else { continue };
            if h.counts.iter().all(|c| *c == 0) {
                continue;
            }
            let (colour, dash) = if !by_band {
                (colour(t, l.slot), DASHES.get(place % DASHES.len()).copied().flatten())
            } else if l.has_wavelengths() {
                let c = l.wavelengths.get(*b).copied().flatten().map_or(t.accent, wavelength_colour);
                let same = out.iter().filter(|o| o.colour == c).count();
                (c, DASHES.get(same % DASHES.len()).copied().flatten())
            } else {
                (colour(t, *b), None)
            };
            out.push(Curve { layer: l, hist: h, k, colour, dash });
        }
    }
    out
}

/// The histograms of the bands chosen of the rasters chosen, a step line each, over one another:
/// each as a density (its share of its pixels per unit of value), so rasters of other sizes and
/// bins compare. Hovering shows the value under the pointer and each line's share of its pixels
/// in the bin there; a legend names the lines when there are several.
fn histograms(sp: &Spectral, ui: &mut Ui, t: &Tokens) {
    for l in &sp.layers {
        if let Some(e) = sp.hists.iter().find(|h| h.layer == l.id).and_then(|h| h.error.as_ref()) {
            ui.label(egui::RichText::new(crate::i18n::fmt("{name}: {error}", &[("name", &l.name), ("error", e)])).small().color(t.red));
        }
    }
    let drawn = curves(sp, t);
    if drawn.is_empty() {
        let none = sp.layers.iter().all(|l| l.hist_bands.is_empty());
        let text = if none { tl!("Choose a band beside a raster to draw its histogram.") } else { tl!("No pixels to count.") };
        ui.label(egui::RichText::new(text).weak().small());
        return;
    }
    let (x0, x1) = drawn.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), c| {
        let (lo, hi) = hist_range(c.hist, sp.trim);
        (a.min(lo * c.k), b.max(hi * c.k))
    });
    let (x0, x1) = scale(x0, x1);
    // Each bin's density, and the highest of those in range.
    let density = |h: &Hist, k: f64, i: usize| -> f64 {
        let total: u64 = h.counts.iter().sum();
        let w = (bin_span(h, i) * k).max(f64::MIN_POSITIVE);
        h.counts.get(i).map_or(0.0, |c| *c as f64 / total.max(1) as f64 / w)
    };
    let bin = |h: &Hist, k: f64, i: usize| {
        let (a, b) = bin_edges(h, i);
        (a * k, b * k)
    };
    let mut top = 0.0_f64;
    for c in &drawn {
        for i in 0..c.hist.counts.len() {
            let (a, b) = bin(c.hist, c.k, i);
            if b >= x0 && a <= x1 {
                top = top.max(density(c.hist, c.k, i));
            }
        }
    }
    if top <= 0.0 {
        top = 1.0;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 160.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, t.canvas);
    let plot = egui::Rect::from_min_max(rect.min + vec2(10.0, 10.0), rect.max - vec2(10.0, 26.0));
    let px = |x: f64| plot.min.x + ((x - x0) / (x1 - x0)) as f32 * plot.width();
    let py = |d: f64| plot.max.y - (d / top).min(1.0) as f32 * plot.height();
    painter.line_segment([pos2(plot.min.x, plot.max.y + 1.0), pos2(plot.max.x, plot.max.y + 1.0)], Stroke::new(1.0, t.border_strong));
    let clip = painter.with_clip_rect(plot.expand(1.0));
    for c in &drawn {
        let (h, k) = (c.hist, c.k);
        let stroke = Stroke::new(1.4, c.colour);
        let line = if h.max <= h.min {
            // One value: a spike at it.
            let x = px(h.min * k);
            vec![pos2(x, plot.max.y), pos2(x, plot.min.y)]
        } else {
            let mut line = Vec::with_capacity(h.counts.len() * 2 + 2);
            line.push(pos2(px(bin(h, k, 0).0), plot.max.y));
            for i in 0..h.counts.len() {
                let (a, b) = bin(h, k, i);
                let y = py(density(h, k, i));
                line.push(pos2(px(a), y));
                line.push(pos2(px(b), y));
            }
            line.push(pos2(px(bin(h, k, h.counts.len().saturating_sub(1)).1), plot.max.y));
            line
        };
        match c.dash {
            Some((dash, gap)) => clip.extend(egui::Shape::dashed_line(&line, stroke, dash, gap)),
            None => {
                clip.add(egui::Shape::line(line, stroke));
            }
        }
    }
    let fmt = |v: f64| if sp.scale { format!("{v:.3}") } else { rustgis_engine::map::symbology::fmt_num(v) };
    painter.text(pos2(plot.min.x, rect.max.y - 4.0), egui::Align2::LEFT_BOTTOM, fmt(x0), regular(10.0), t.text_dim);
    painter.text(pos2(plot.max.x, rect.max.y - 4.0), egui::Align2::RIGHT_BOTTOM, fmt(x1), regular(10.0), t.text_dim);
    let what = if sp.scale { tl!("Scaled value") } else { tl!("Value") };
    painter.text(rect.center_bottom() + vec2(0.0, -4.0), egui::Align2::CENTER_BOTTOM, what, regular(10.0), t.text_dim);
    if let Some(pos) = resp.hover_pos().filter(|p| plot.contains(*p)) {
        let x = x0 + f64::from((pos.x - plot.min.x) / plot.width()) * (x1 - x0);
        painter.line_segment([pos2(pos.x, plot.min.y), pos2(pos.x, plot.max.y)], Stroke::new(1.0, t.text_dim));
        resp.on_hover_ui_at_pointer(|ui| {
            ui.label(egui::RichText::new(fmt(x)).small().strong());
            for c in &drawn {
                let h = c.hist;
                let total: u64 = h.counts.iter().sum();
                let i = (0..h.counts.len()).find(|i| {
                    let (a, b) = bin(h, c.k, *i);
                    x >= a && x < b
                });
                let share = i.and_then(|i| h.counts.get(i)).map_or(0.0, |n| *n as f64 / total.max(1) as f64 * 100.0);
                let text = crate::i18n::fmt(
                    "{name} ({band}): {share}% of its pixels",
                    &[("name", &c.layer.name), ("band", c.band()), ("share", &format!("{share:.2}"))],
                );
                ui.label(egui::RichText::new(text).small().color(c.colour));
            }
        });
    }
    // The lines' names, each beside a piece of its line.
    if drawn.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // A line's sample and name are one piece: they go to the next row together.
            for c in &drawn {
                let text = if sp.layers.len() <= 1 { c.band().to_string() } else { format!("{} · {}", c.layer.name, c.band()) };
                let width = 22.0 + 4.0 + crate::widgets::text_w(ui, &text, regular(10.5)) + 8.0;
                let (rect, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
                let ends = [rect.left_center(), rect.left_center() + vec2(22.0, 0.0)];
                let stroke = Stroke::new(1.6, c.colour);
                match c.dash {
                    Some((dash, gap)) => ui.painter().extend(egui::Shape::dashed_line(&ends, stroke, dash, gap)),
                    None => {
                        ui.painter().line_segment(ends, stroke);
                    }
                }
                ui.painter().text(rect.left_center() + vec2(26.0, 0.0), egui::Align2::LEFT_CENTER, text, regular(10.5), t.text_dim);
            }
        });
    }
    // Rasters stored in other ranges squeeze one another: scaling compares them.
    let spans: Vec<f64> = drawn.iter().map(|c| (c.hist.max - c.hist.min).abs() * c.k).filter(|s| *s > 0.0).collect();
    let (small, large) = spans.iter().fold((f64::INFINITY, 0.0_f64), |(a, b), s| (a.min(*s), b.max(*s)));
    if !sp.scale && sp.layers.len() > 1 && large > small * 10.0 {
        ui.label(
            egui::RichText::new(tl!("These rasters' values span very different ranges: turn on Scale each raster to 0–1 to compare them."))
                .small()
                .color(t.text_dim),
        );
    }
    if drawn.iter().any(|c| c.hist.overview) {
        ui.label(
            egui::RichText::new(tl!(
                "Counted on the overview held for rasters read from one (cloud-optimised GeoTIFFs read in place, large files)."
            ))
            .small()
            .color(t.text_dim),
        );
    }
}

/// The values as CSV: a row a raster's band (the raster, the band's number, name and wavelength
/// in nanometres, and when scaling the maximum its values are divided by), a column a point,
/// headed with its number and place. Values read from an overview are marked `~`. A text a
/// spreadsheet would run as a formula is written with a leading `'`, as the table's export writes it.
#[cfg(not(target_arch = "wasm32"))]
pub fn csv(sp: &Spectral) -> String {
    let text = |s: &str| {
        let guarded = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
        format!("\"{}\"", guarded.replace('"', "\"\""))
    };
    let mut out = String::from("layer,band,name,wavelength_nm");
    if sp.scale {
        out.push_str(",divided_by");
    }
    for s in &sp.samples {
        out.push(',');
        out.push_str(&text(&format!("point {} ({}, {})", s.n, s.lon, s.lat)));
    }
    out.push('\n');
    for l in &sp.layers {
        for (b, name) in l.bands.iter().enumerate() {
            let w = l.wavelengths.get(b).copied().flatten().map(|w| w.to_string()).unwrap_or_default();
            out.push_str(&format!("{},{},{},{w}", text(&l.name), b + 1, text(name)));
            if sp.scale {
                out.push_str(&format!(",{}", l.max));
            }
            for s in &sp.samples {
                out.push(',');
                let read = s.read(l.id).filter(|r| !matches!(r.state, ReadState::Failed(_)));
                if let Some((r, v)) = read.and_then(|r| Some((r, r.values.get(b).copied().flatten()?))) {
                    let mark = if r.state == ReadState::Full { "" } else { "~" };
                    out.push_str(&format!("{mark}{v}"));
                }
            }
            out.push('\n');
        }
    }
    out
}

/// The points' numbered markers on the map while the section shows: in their colours with one
/// raster; with several, the shown point in the accent colour, the others grey.
pub fn paint(app: &RustGisApp, p: &egui::Painter, t: &Tokens, to_screen: impl Fn(rustgis_engine::geom::Coord) -> Option<Pos2>) {
    let sp = &app.workflow.spectral;
    if app.ui.right != Some(crate::RightPane::Workflows)
        || app.workflow.section != SECTION
        || sp.map != Some(app.session.project.active_map)
    {
        return;
    }
    let shown = sp.shown().map(|s| s.n);
    let one = sp.layers.len() <= 1;
    for s in &sp.samples {
        let Some(at) = to_screen(rustgis_engine::geom::Coord::new(s.lon, s.lat)) else { continue };
        let c = if one {
            colour(t, s.slot)
        } else if shown == Some(s.n) {
            t.accent
        } else {
            Color32::from_gray(120)
        };
        p.circle_filled(at, 7.0, c);
        p.circle_stroke(at, 7.0, Stroke::new(1.5, Color32::WHITE));
        p.text(at, egui::Align2::CENTER_CENTER, s.n.to_string(), semibold(10.0), Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GeoTIFF of three bands (blue, green, red, written red first), 4 × 4 pixels near 10°E
    /// 45°N, as base64: band b of pixel i is `(30 − 10 b + i) × k`, its wavelengths given or not.
    fn tiff_b64(name: &str, wavelengths: bool, k: f32, data_type: &str) -> String {
        use base64::Engine;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let gt = GeoTransform { origin_x: 10.0, origin_y: 45.0, pixel_width: 0.01, pixel_height: -0.01 };
        let bands = (0..3).map(|b| (0..16).map(|i| (30 - b * 10 + i) as f32 * k).collect()).collect();
        let mut r = Raster::new(name, 4, 4, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, data_type).unwrap();
        if wavelengths {
            for (band, nm) in r.bands.iter_mut().zip([665.0, 560.0, 490.0]) {
                band.wavelength = Some(nm);
            }
        }
        base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap())
    }

    fn add(app: &mut RustGisApp, name: &str, wavelengths: bool, k: f32, data_type: &str) -> u32 {
        app.run("layer.addDataBytes", json!({"fileName": format!("{name}.tif"), "data": tiff_b64(name, wavelengths, k, data_type)}))
            .unwrap();
        app.session.map().layer_by_name(name).map(|l| l.id).unwrap()
    }

    fn harness(app: RustGisApp, size: (f32, f32)) -> egui_kittest::Harness<'static, RustGisApp> {
        egui_kittest::Harness::builder().allow_missing_glyphs().with_size(egui::vec2(size.0, size.1)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = crate::theme::Tokens::get(ui.ctx());
                egui::ScrollArea::vertical().show(ui, |ui| section(app, ui, &t));
            },
            app,
        )
    }

    fn at(x: f64, y: f64) -> rustgis_engine::geom::Coord {
        rustgis_engine::geom::Coord::new(x, y)
    }

    /// Pick Points with one raster: each click is read and charted a line a point, against
    /// wavelength when the file gives it; a point is taken off; the CSV has a row a band; Clear
    /// empties it.
    #[test]
    fn one_raster_charts_each_point_picked() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = add(&mut app, "scene", true, 1.0, "UInt8");
        app.run("ui.pane.workflows", json!({"section": SECTION})).unwrap();
        app.workflow.pick = Some(crate::analysispane::Pick { purpose: PURPOSE, needed: 1, points: vec![at(10.005, 44.995)] });
        let mut h = harness(app, (420.0, 900.0));
        h.run_steps(2);
        let sp = &h.state().workflow.spectral;
        assert_eq!(sp.layers.iter().map(|l| l.id).collect::<Vec<_>>(), [id], "the only raster is chosen");
        assert_eq!(sp.samples.len(), 1);
        assert!(h.state().workflow.pick.as_ref().is_some_and(|p| p.purpose == PURPOSE), "picking goes on");
        if let Some(pick) = &mut h.state_mut().workflow.pick {
            pick.points.push(at(10.015, 44.985));
        }
        h.run_steps(2);
        let sp = &h.state().workflow.spectral;
        assert_eq!(sp.samples.len(), 2);
        let read = sp.samples[1].read(id).unwrap();
        assert_eq!((read.pixel, &read.values, &read.state), (Some((1, 1)), &vec![Some(35.0), Some(25.0), Some(15.0)], &ReadState::Full));
        assert!(sp.by_wavelength());
        let t = crate::theme::Tokens::get(&h.ctx);
        let lines = series(sp, &t);
        assert_eq!(lines.len(), 2, "a line a point");
        assert_eq!(
            lines[1].pts.iter().map(|p| (p.0, p.1)).collect::<Vec<_>>(),
            [(490.0, Some(15.0)), (560.0, Some(25.0)), (665.0, Some(35.0))]
        );
        let text = csv(sp);
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows.len(), 4, "{text}");
        assert!(rows[0].starts_with("layer,band,name,wavelength_nm,\"point 1 (10.005, 44.995)\""), "{text}");
        assert!(rows[3].starts_with("\"scene\",3,\"Band 3\",490") && rows[3].ends_with(",10,15"), "{text}");
        h.get_all_by_label("×").next().unwrap().click();
        h.run_steps(2);
        assert_eq!(h.state().workflow.spectral.samples.iter().map(|s| s.n).collect::<Vec<_>>(), [2]);
        h.get_by_label("Clear").click();
        h.run_steps(2);
        assert!(h.state().workflow.spectral.samples.is_empty());
    }

    /// Several rasters stored in other ranges: each point is read on each, the chart draws a line
    /// a raster through the shown point, and scaled by their own maxima they read alike.
    #[test]
    fn several_rasters_are_read_at_each_point_and_scale_alike() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "reflectance", true, 0.001, "Float32");
        let b = add(&mut app, "counts", true, 10.0, "Float32");
        choose(&mut app, a);
        choose(&mut app, b);
        // Both read back as 32-bit floats (the writer keeps bytes or floats), so each starts at 1.
        assert_eq!((app.workflow.spectral.layers[0].max, app.workflow.spectral.layers[1].max), (1.0, 1.0), "from the pixel type");
        add_point(&mut app, at(10.015, 44.985));
        add_point(&mut app, at(10.005, 44.995));
        let sp = &app.workflow.spectral;
        assert_eq!(sp.shown().map(|s| s.n), Some(2), "the last point is shown");
        // Red at each point, in ten-thousandths (the reflectance is stored as 32-bit floats).
        let red = |s: &Sample, id: u32| s.read(id).and_then(|r| r.values.first().copied().flatten()).map(|v| (v * 1e4).round());
        assert_eq!(
            sp.samples.iter().map(|s| (red(s, a), red(s, b))).collect::<Vec<_>>(),
            [(Some(350.0), Some(3.5e6)), (Some(300.0), Some(3e6))]
        );
        let t = crate::theme::Tokens::get(&egui::Context::default());
        let lines = series(sp, &t);
        assert_eq!(lines.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["reflectance", "counts"], "a line a raster");
        // Scaled: reflectance by 1, counts by 10,000, they read alike.
        app.workflow.spectral.scale = true;
        app.workflow.spectral.layers[1].max = 10000.0;
        let sp = &app.workflow.spectral;
        let lines = series(sp, &t);
        let ys = |i: usize| lines[i].pts.iter().map(|p| p.1.map(|v| (v * 1e4).round())).collect::<Vec<_>>();
        assert_eq!(ys(0), ys(1));
        // Another point shown.
        app.workflow.spectral.selected = Some(1);
        assert_eq!(app.workflow.spectral.shown().map(|s| s.n), Some(1));
        // The CSV: a row a raster's band, with what it is divided by.
        let text = csv(&app.workflow.spectral);
        let rows: Vec<&str> = text.lines().collect();
        assert_eq!(rows.len(), 7, "{text}");
        assert!(rows[0].starts_with("layer,band,name,wavelength_nm,divided_by,"), "{text}");
        assert!(rows[4].starts_with("\"counts\",1,\"Band 1\",665,10000,350,300"), "{text}");
        // Taken off: its values go with it.
        unchoose(&mut app, b);
        assert!(app.workflow.spectral.samples.iter().all(|s| s.read(b).is_none()));
        assert_eq!(series(&app.workflow.spectral, &t).len(), 2, "one raster again: a line a point");
    }

    /// A raster chosen after points were picked is read at them; one with no wavelengths puts the
    /// chart against band numbers; a point off a raster is said in the table, not charted.
    #[test]
    fn a_raster_chosen_later_is_read_at_the_points_picked() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "scene", true, 1.0, "UInt8");
        choose(&mut app, a);
        add_point(&mut app, at(10.005, 44.995));
        add_point(&mut app, at(20.0, 10.0));
        let b = add(&mut app, "plain", false, 1.0, "UInt8");
        choose(&mut app, b);
        assert!(!read_missing(&mut app));
        let sp = &app.workflow.spectral;
        assert!(sp.samples.iter().all(|s| s.read(b).is_some()), "read at both points");
        assert!(!sp.by_wavelength(), "plain has no wavelengths");
        assert!(matches!(&sp.samples[1].read(a).unwrap().state, ReadState::Failed(e) if e.contains("outside")));
    }

    /// The histograms: every band of a raster is fetched once from `raster.histogram`; the bands
    /// chosen are drawn, a colour each with one raster, and with several a colour a raster and a
    /// dash a band; trimming leaves the far tails out of the range.
    #[test]
    fn histograms_are_fetched_once_a_raster_and_drawn_for_the_bands_chosen() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "scene", true, 1.0, "UInt8");
        choose(&mut app, a);
        fetch_hists(&mut app);
        let sp = &app.workflow.spectral;
        assert_eq!(
            sp.hists.iter().map(|h| (h.band, h.min, h.max, h.counts.iter().sum::<u64>())).collect::<Vec<_>>(),
            [(0, 30.0, 45.0, 16), (1, 20.0, 35.0, 16), (2, 10.0, 25.0, 16)]
        );
        let t = crate::theme::Tokens::get(&egui::Context::default());
        let drawn = |sp: &Spectral| curves(sp, &t).iter().map(|c| (c.layer.id, c.hist.band, c.dash.is_some())).collect::<Vec<_>>();
        assert_eq!(drawn(sp), [(a, 0, false)], "the first band until others are chosen");
        // Every band: a colour each.
        app.workflow.spectral.layers[0].hist_bands = vec![0, 1, 2];
        let sp = &app.workflow.spectral;
        assert_eq!(drawn(sp), [(a, 0, false), (a, 1, false), (a, 2, false)]);
        // The scene's bands are 665, 560 and 490 nm: red, green and blue.
        let colours: Vec<Color32> = curves(sp, &t).iter().map(|c| c.colour).collect();
        assert_eq!(colours, [wavelength_colour(665.0), wavelength_colour(560.0), wavelength_colour(490.0)]);
        assert!(colours[0] != colours[1] && colours[1] != colours[2]);
        // Two bands of one colour (both near infrared) are told apart by a dash.
        app.workflow.spectral.layers[0].wavelengths = vec![Some(842.0), Some(865.0), Some(490.0)];
        assert_eq!(drawn(&app.workflow.spectral), [(a, 0, false), (a, 1, true), (a, 2, false)]);
        app.workflow.spectral.layers[0].wavelengths = vec![Some(665.0), Some(560.0), Some(490.0)];
        // A second raster: a colour a raster, its later bands dashed.
        let b = add(&mut app, "other", true, 2.0, "UInt8");
        choose(&mut app, b);
        app.workflow.spectral.layers[1].hist_bands = vec![1, 2];
        fetch_hists(&mut app);
        let sp = &app.workflow.spectral;
        assert_eq!(sp.hists.len(), 6, "asked for once a raster");
        assert_eq!(drawn(sp), [(a, 0, false), (a, 1, true), (a, 2, true), (b, 1, false), (b, 2, true)]);
        let colours: Vec<Color32> = curves(sp, &t).iter().map(|c| c.colour).collect();
        assert!(colours[0] == colours[1] && colours[3] == colours[4] && colours[0] != colours[3]);
        // None chosen: nothing drawn.
        app.workflow.spectral.layers[0].hist_bands.clear();
        app.workflow.spectral.layers[1].hist_bands.clear();
        assert!(curves(&app.workflow.spectral, &t).is_empty());
        // A tail of one far value out of 1,000 is left out.
        let mut counts = vec![0u64; 256];
        counts[0] = 999;
        counts[255] = 1;
        let far =
            Hist { layer: 0, band: 0, read_on: Weak::new(), min: 0.0, max: 510.0, counts, integer: false, overview: false, error: None };
        assert_eq!(hist_range(&far, false), (0.0, 510.0));
        // Bin 0 is the values nearest 0 of centres 2 apart: up to 1.
        assert_eq!(hist_range(&far, true), (0.0, 1.0));
        // Centres 1.5 apart from 0 (0, 1.5, 3, …): bin 0 is the values under 0.75 (0), bin 1 those
        // from 0.75 to 2.25 (1 and 2), bin 2 from 2.25 to 3.75 (3). For whole numbers a bin stands
        // for the one or two whole values in it; for fractions, for its width.
        let whole = Hist { max: 382.5, integer: true, ..far.clone() };
        assert_eq!([bin_span(&whole, 0), bin_span(&whole, 1), bin_span(&whole, 2), bin_span(&whole, 3)], [1.0, 2.0, 1.0, 2.0]);
        let fractions = Hist { integer: false, ..whole };
        assert_eq!([bin_span(&fractions, 0), bin_span(&fractions, 1)], [0.75, 1.5]);
    }

    /// The section drawn with two rasters, scaled, with points: nothing panics, and both
    /// rasters' histograms are kept.
    #[test]
    fn the_section_draws_several_rasters() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "reflectance", true, 0.001, "Float32");
        let b = add(&mut app, "counts", true, 10.0, "Float32");
        app.run("ui.pane.workflows", json!({"section": SECTION})).unwrap();
        choose(&mut app, a);
        choose(&mut app, b);
        add_point(&mut app, at(10.005, 44.995));
        app.workflow.spectral.scale = true;
        let mut h = harness(app, (420.0, 1200.0));
        h.run_steps(2);
        assert_eq!(h.state().workflow.spectral.hists.len(), 6, "three bands of each");
    }

    /// Without wavelengths the axis is band numbers; past six points the oldest goes, and that is
    /// said.
    #[test]
    fn six_points_are_kept_and_the_oldest_going_is_said() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "scene", false, 1.0, "UInt8");
        choose(&mut app, a);
        for i in 0..7 {
            add_point(&mut app, at(10.005 + 0.001 * f64::from(i), 44.995));
        }
        let sp = &app.workflow.spectral;
        assert_eq!(sp.samples.len(), MAX_POINTS);
        assert_eq!(sp.samples.first().map(|s| s.n), Some(2));
        assert!(sp.message.as_ref().is_some_and(|(m, error)| !error && m.contains("oldest")), "{:?}", sp.message);
        assert!(!sp.by_wavelength());
        assert_eq!(axis_label(1.0, 3.0, false), "Bands 1–3");
    }

    /// A raster removed is taken off, and that is said; one renamed is followed; one edited in
    /// place is read again.
    #[test]
    fn the_rasters_follow_the_map() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "scene", false, 1.0, "UInt8");
        let b = add(&mut app, "other", false, 1.0, "UInt8");
        choose(&mut app, a);
        choose(&mut app, b);
        // Pixel (2, 0), inside the polygon edited below.
        add_point(&mut app, at(10.025, 44.995));
        app.run("layer.rename", json!({"layer": "scene", "name": "renamed"})).unwrap();
        sync(&mut app);
        assert_eq!(app.workflow.spectral.layers[0].name, "renamed");
        assert!(app.workflow.spectral.samples[0].read(a).is_some(), "its values stay");
        let ring = json!([[10.0, 45.0], [10.04, 45.0], [10.04, 44.96]]);
        app.run("raster.editPixels", json!({"layer": "renamed", "polygon": ring, "value": 99})).unwrap();
        sync(&mut app);
        assert!(app.workflow.spectral.samples[0].read(a).is_none(), "read on the pixels before the edit");
        read_missing(&mut app);
        assert_eq!(app.workflow.spectral.samples[0].read(a).and_then(|r| r.values.first().copied().flatten()), Some(99.0));
        app.run("layer.remove", json!({"layer": "other"})).unwrap();
        sync(&mut app);
        let sp = &app.workflow.spectral;
        assert_eq!(sp.layers.len(), 1);
        assert_eq!(sp.message, Some(("other taken off: removed, or its pixels can't be read.".to_string(), false)));
    }

    /// Another map shown: the rasters and points read on the one before are taken off, and that
    /// is said.
    #[test]
    fn another_map_starts_again_and_says_so() {
        let mut app = RustGisApp::with_sample();
        let a = add(&mut app, "scene", false, 1.0, "UInt8");
        choose(&mut app, a);
        add_point(&mut app, at(10.005, 44.995));
        app.run("map.new", json!({"name": "Second"})).unwrap();
        sync(&mut app);
        let sp = &app.workflow.spectral;
        assert!(sp.samples.is_empty() && sp.layers.is_empty());
        assert_eq!(
            sp.message,
            Some(("Another map is shown: the rasters and 1 point(s) read on the one before were taken off.".to_string(), false))
        );
    }

    /// Identify's pop-up offers the profile on a pixel of two bands or more, and its button opens
    /// the section with that raster chosen and the point read; a shadowed raster is said.
    #[test]
    fn identify_offers_the_profile_on_multiband_pixels() {
        let mut app = RustGisApp::with_sample();
        let id = add(&mut app, "scene", true, 1.0, "UInt8");
        let info = rustgis_engine::cmd::raster::identify(&app.session, 10.005, 44.995).unwrap();
        assert_eq!(offered(&app, &info), Some(id));
        from_identify(&mut app, id, at(10.005, 44.995));
        assert_eq!(app.ui.right, Some(crate::RightPane::Workflows));
        assert_eq!(app.workflow.section, SECTION);
        assert_eq!(app.workflow.spectral.samples.len(), 1);
        assert!(app.workflow.spectral.samples[0].read(id).is_some());
        assert_eq!(offered(&app, &json!({"layer": "Cities", "layerId": id, "attributes": {}})), None);
        let copy = add(&mut app, "copy", true, 1.0, "UInt8");
        app.run("layer.rename", json!({"layer": "copy", "name": "Scene"})).unwrap();
        let found = app.session.map().layer_by_name("Scene").map(|l| l.id).unwrap();
        let (shadowed, name) = if found == copy { (id, "scene") } else { (copy, "Scene") };
        let mark = app.session.notice_mark();
        from_identify(&mut app, shadowed, at(10.005, 44.995));
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, [format!("{name}: another layer has this name, so its profile would be read from that one: rename one of them")]);
        let r = rasters(&app);
        assert_eq!((r.list.len(), r.shadowed, r.unread), (1, 1, 0));
    }

    /// With no raster, the section says so and ends a pick left on.
    #[test]
    fn the_section_ends_its_pick_when_no_raster_is_left() {
        let mut app = RustGisApp::with_sample();
        app.workflow.pick = Some(crate::analysispane::Pick { purpose: PURPOSE, needed: 1, points: Vec::new() });
        let mut h = harness(app, (420.0, 320.0));
        h.run_steps(1);
        assert!(h.state().workflow.pick.is_none());
    }

    /// A raster whose reflectance scale came with its file is divided by that scale.
    #[test]
    fn a_known_reflectance_scale_is_the_maximum() {
        let mut app = RustGisApp::with_sample();
        let id = add(&mut app, "scene", true, 1.0, "UInt8");
        let layer = app.session.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).unwrap();
        let mut data = layer.data.as_deref().cloned().unwrap();
        data.reflectance_max = Some(16384.0);
        layer.data = Some(Arc::new(data));
        choose(&mut app, id);
        assert_eq!(app.workflow.spectral.layers[0].max, 16384.0);
    }

    /// The defaults a pixel type gives, and the labels of a flat profile.
    #[test]
    fn defaults_and_labels() {
        assert_eq!(
            [default_max("Byte"), default_max("UInt16"), default_max("Int16"), default_max("Float32")],
            [255.0, 65536.0, 32768.0, 1.0]
        );
        assert_eq!(
            [value_text(841.0), value_text(0.0412), value_text(0.123456789), value_text(-2.5)],
            ["841", "0.0412", "0.12346", "-2.5"]
        );
        assert_eq!(value_labels(0.0, 0.0), [0.0]);
        assert_eq!(value_labels(10.0, 35.0), [35.0, 10.0]);
        assert_eq!(scale(0.0, 0.0), (-1.0, 1.0));
        assert_eq!(axis_label(500.0, 500.0, true), "Wavelength 500 nm");
        assert_eq!(axis_label(490.0, 665.0, true), "Wavelength 490–665 nm");
    }
}
