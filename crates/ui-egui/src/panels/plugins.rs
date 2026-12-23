//! The Plugins panel: the installed plugins, the question before one starts, and the running plugin's own controls.

use craft::theme::TypeRole;
use craft::theme::variant::Tone as TextTone;
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::display::{Progress, Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::pickers::Select;
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::plugins::{Control, Installed, Running, Tone};

/// Shows the panel.
pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let rect = ui.max_rect();
    let mut child = super::padded_body(ui, rect);
    egui::ScrollArea::vertical().id_salt("plugins.scroll").auto_shrink(false).show(&mut child, |ui| {
        Stack::new().fill_width().show(ui, |ui, _| {
            if let Some(error) = &app.plugins.error {
                Text::new(error.clone()).tone(TextTone::Bad).automation_key("plugins.error").show(ui);
            }
            if app.plugins.running.is_some() {
                running(app, ui);
            } else if let Some(plugin) = app.plugins.asking.clone() {
                ask(app, ui, &plugin);
            } else {
                list(app, ui);
            }
        });
    });
}

fn list(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    if app.plugins.installed.is_none() {
        app.plugins.refresh();
    }
    let installed = app.plugins.installed.clone().unwrap_or_default();
    if installed.is_empty() {
        Text::new(tl!("No plugins are installed.")).shade(Shade::Muted).show(ui);
        if let Some(folder) = app.plugins.folder() {
            Text::new(tlf!("Plugins folder: {folder}", folder = folder.display())).shade(Shade::Muted).show(ui);
        }
    }
    for plugin in &installed {
        match &plugin.manifest {
            Ok(manifest) => {
                Text::new(manifest.name.clone()).role(TypeRole::Heading).show(ui);
                if !manifest.description.is_empty() {
                    Text::new(manifest.description.clone()).shade(Shade::Muted).show(ui);
                }
                if Button::new(tlf!("Open {name}", name = manifest.name)).automation_key(format!("plugins.open.{}", manifest.id)).show(ui).clicked() {
                    app.plugins.error = None;
                    app.plugins.asking = Some(plugin.clone());
                }
            }
            Err(error) => {
                let folder = plugin.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
                Text::new(format!("{folder}: {error}")).tone(TextTone::Bad).show(ui);
            }
        }
    }
    if Button::new(tl!("Refresh")).automation_key("plugins.refresh").show(ui).clicked() {
        app.plugins.refresh();
    }
}

/// A plugin is a program with the person's own rights, so it starts only after they say so.
fn ask(app: &mut FilmcraftApp, ui: &mut egui::Ui, plugin: &Installed) {
    let Ok(manifest) = &plugin.manifest else {
        app.plugins.asking = None;
        return;
    };
    Text::new(tlf!("Start {name}?", name = manifest.name)).role(TypeRole::Heading).show(ui);
    Text::new(tl!("This plugin is a program with full access to your computer. Start it only if you trust where it came from.")).show(ui);
    if manifest.permissions.iter().any(|p| p == "timeline.read") {
        Text::new(tl!("It can read your timeline and where its media files are.")).shade(Shade::Muted).show(ui);
    }
    if manifest.permissions.iter().any(|p| p == "timeline.applyCameraCuts") {
        Text::new(tl!("It can cut video tracks and turn video clips on and off. It cannot change audio.")).shade(Shade::Muted).show(ui);
    }
    Row::new().show(ui, |ui, _| {
        if Button::new(tl!("Start")).automation_key("plugins.start").show(ui).clicked() {
            let ctx = ui.ctx().clone();
            app.plugins.start(plugin, move || ctx.request_repaint());
        }
        if Button::new(tl!("Cancel")).automation_key("plugins.cancel").show(ui).clicked() {
            app.plugins.asking = None;
        }
    });
}

fn running(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let mut stop = false;
    if let Some(plugin) = &mut app.plugins.running {
        Row::new().fill_width().show(ui, |ui, _| {
            Text::new(plugin.manifest.name.clone()).role(TypeRole::Heading).show(ui);
            stop = Button::new(tl!("Close plugin")).automation_key("plugins.stop").show(ui).clicked();
        });
        controls(plugin, ui);
    }
    if stop {
        app.plugins.stop();
    }
}

fn controls(plugin: &mut Running, ui: &mut egui::Ui) {
    if plugin.panel.is_empty() {
        Text::new(tl!("Starting…")).shade(Shade::Muted).show(ui);
    }
    let mut used: Option<String> = None;
    for control in &plugin.panel {
        match control {
            Control::Heading { text } => {
                Text::new(text.clone()).role(TypeRole::Heading).show(ui);
            }
            Control::Text { text, tone } => {
                let line = Text::new(text.clone());
                match tone {
                    Tone::Normal => line.show(ui),
                    Tone::Muted => line.shade(Shade::Muted).show(ui),
                    Tone::Good => line.tone(TextTone::Good).show(ui),
                    Tone::Bad => line.tone(TextTone::Bad).show(ui),
                };
            }
            Control::Button { id, label, enabled } => {
                if Button::new(label.clone()).enabled(*enabled).automation_key(format!("plugin.{id}")).show(ui).clicked() {
                    used = Some(id.clone());
                }
            }
            Control::Select { id, label, value, options } => {
                Text::new(label.clone()).shade(Shade::Muted).show(ui);
                let entries: Vec<_> = options.iter().map(|o| Entry::new(o.value.clone(), o.label.clone()).key(o.value.clone())).collect();
                let current = plugin.values.get(id).and_then(Value::as_str).unwrap_or(value).to_owned();
                let picked = Select::new(label.clone(), Bind::given(current), &entries)
                    .sizing(Sizing::FillWidth)
                    .automation_key(format!("plugin.{id}"))
                    .show(ui)
                    .value()
                    .cloned();
                if let Some(picked) = picked {
                    plugin.values.insert(id.clone(), json!(picked));
                    used = Some(id.clone());
                }
            }
            Control::Checkbox { id, label, value } => {
                let mut on = plugin.values.get(id).and_then(Value::as_bool).unwrap_or(*value);
                if Checkbox::new(Bind::bound(&mut on)).label(label.clone()).automation_key(format!("plugin.{id}")).show(ui).value().is_some() {
                    plugin.values.insert(id.clone(), json!(on));
                    used = Some(id.clone());
                }
            }
            Control::Progress { value } => {
                Progress::new(*value).automation_key("plugin.progress").show(ui);
            }
        }
    }
    if let Some(id) = used {
        plugin.action(&id);
    }
}
