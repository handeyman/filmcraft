//! Plugins (prototype): programs in the plugins folder that FilmCraft starts on request and talks to over their
//! standard input and output, one JSON object per line. A plugin describes its panel as a list of controls and
//! FilmCraft draws them, so a plugin has no window, no web view and no code inside FilmCraft. It reads and edits the
//! project through the engine commands its manifest names and the person agreed to. See `docs/plugins.md`.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel, sync_channel};

use serde::Deserialize;
use serde_json::{Value, json};

/// The version of the messages below, sent to a plugin when it starts.
pub const API: u32 = 1;
/// The manifest in a plugin's folder.
const MANIFEST: &str = "plugin.json";
/// Longest line a plugin may send.
const MAX_LINE: u64 = 32 * 1024 * 1024;
/// Most messages handled per frame, so a chatty plugin cannot hold the window up.
const PER_FRAME: usize = 64;
const MAX_CONTROLS: usize = 200;

/// `plugin.json`.
#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub api: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The program and its arguments, started in the plugin's folder.
    pub command: Vec<String>,
    /// The commands the plugin may run.
    #[serde(default)]
    pub permissions: Vec<String>,
}

/// The commands a plugin can ask for.
const ALLOWED: &[&str] = &["timeline.read", "timeline.applyCameraCuts"];

impl Manifest {
    fn load(dir: &Path) -> Result<Manifest, String> {
        let mut text = String::new();
        let file = std::fs::File::open(dir.join(MANIFEST)).map_err(|e| e.to_string())?;
        file.take(64 * 1024).read_to_string(&mut text).map_err(|e| e.to_string())?;
        let manifest: Manifest = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if manifest.api != API {
            return Err(format!("needs plugin API {}; this FilmCraft has {API}", manifest.api));
        }
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if manifest.id.is_empty() || !manifest.id.chars().all(plain) {
            return Err("the id may hold only letters, digits, dots, dashes and underscores".into());
        }
        if manifest.name.trim().is_empty() || manifest.command.first().is_none_or(String::is_empty) {
            return Err("name and command must be set".into());
        }
        if let Some(unknown) = manifest.permissions.iter().find(|p| !ALLOWED.contains(&p.as_str())) {
            return Err(format!("unknown permission {unknown}"));
        }
        Ok(manifest)
    }
}

/// One folder in the plugins folder.
#[derive(Clone, Debug)]
pub struct Installed {
    pub dir: PathBuf,
    pub manifest: Result<Manifest, String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// One control of a plugin's panel.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Control {
    Heading {
        text: String,
    },
    Text {
        text: String,
        #[serde(default)]
        tone: Tone,
    },
    Button {
        id: String,
        label: String,
        #[serde(default = "yes")]
        enabled: bool,
    },
    Select {
        id: String,
        label: String,
        value: String,
        options: Vec<Choice>,
    },
    Checkbox {
        id: String,
        label: String,
        value: bool,
    },
    Progress {
        value: f32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    #[default]
    Normal,
    Muted,
    Good,
    Bad,
}

fn yes() -> bool {
    true
}

/// What a plugin sends.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Message {
    Panel {
        panel: Vec<Control>,
    },
    Call {
        id: u64,
        method: String,
        #[serde(default)]
        params: Value,
    },
}

enum Incoming {
    Line(String),
    Closed(String),
}

/// A started plugin. Dropping it stops the program.
pub struct Running {
    pub manifest: Manifest,
    pub panel: Vec<Control>,
    /// What the person chose, by control id; sent with every action.
    pub values: BTreeMap<String, Value>,
    child: Child,
    to_plugin: Sender<Value>,
    from_plugin: Receiver<Incoming>,
}

impl Drop for Running {
    fn drop(&mut self) {
        // Already gone is fine; waiting takes the finished process off the system's list.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The program to start: a path within the plugin's folder, or a name looked up on PATH and in the usual places
/// a desktop app's PATH leaves out on macOS.
fn program(dir: &Path, name: &str) -> PathBuf {
    if name.contains(['/', '\\']) {
        return dir.join(name);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let extra = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from);
    let names = if cfg!(windows) { vec![format!("{name}.exe"), name.to_owned()] } else { vec![name.to_owned()] };
    std::env::split_paths(&path)
        .chain(extra)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| names.iter().map(move |n| folder.join(n)).collect::<Vec<_>>())
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

impl Running {
    fn start(dir: &Path, manifest: &Manifest, wake: impl Fn() + Send + 'static) -> Result<Running, String> {
        let (name, args) = manifest.command.split_first().ok_or("the plugin names no command")?;
        let mut child = Command::new(program(dir, name))
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{name} did not start: {e}"))?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the plugin's input and output are not available".into());
        };
        let (to_plugin, outgoing) = channel::<Value>();
        // Bounded: a plugin that sends faster than frames are drawn waits, instead of filling memory.
        let (incoming, from_plugin) = sync_channel(PER_FRAME * 4);
        std::thread::spawn(move || {
            for message in outgoing {
                if writeln!(stdin, "{message}").and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let why = loop {
                let mut line = Vec::new();
                match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                    Ok(0) => break "the plugin stopped".to_owned(),
                    Ok(_) if line.last() != Some(&b'\n') => break "the plugin stopped in the middle of a message".to_owned(),
                    Ok(_) => {}
                    Err(e) => break e.to_string(),
                }
                if incoming.send(Incoming::Line(String::from_utf8_lossy(&line).into_owned())).is_err() {
                    return;
                }
                wake();
            };
            if incoming.send(Incoming::Closed(why)).is_ok() {
                wake();
            }
        });
        let running = Running { manifest: manifest.clone(), panel: Vec::new(), values: BTreeMap::new(), child, to_plugin, from_plugin };
        running.send(json!({"event": "start", "api": API, "app": "FilmCraft", "version": env!("CARGO_PKG_VERSION")}));
        Ok(running)
    }

    fn send(&self, message: Value) {
        // A plugin that has stopped is reported by its closed output.
        let _ = self.to_plugin.send(message);
    }

    /// Tells the plugin a control was used, with every value of the panel.
    pub fn action(&self, id: &str) {
        self.send(json!({"event": "action", "id": id, "values": self.values}));
    }

    fn set_panel(&mut self, panel: Vec<Control>) -> Result<(), String> {
        if panel.len() > MAX_CONTROLS {
            return Err(format!("the plugin's panel has more than {MAX_CONTROLS} controls"));
        }
        self.values = panel
            .iter()
            .filter_map(|control| match control {
                Control::Select { id, value, .. } => Some((id.clone(), json!(value))),
                Control::Checkbox { id, value, .. } => Some((id.clone(), json!(value))),
                _ => None,
            })
            .collect();
        self.panel = panel;
        Ok(())
    }
}

/// The plugins of this app: what is installed, the one that runs, and the one waiting for the person's yes.
#[derive(Default)]
pub struct Plugins {
    pub installed: Option<Vec<Installed>>,
    pub running: Option<Running>,
    pub asking: Option<Installed>,
    pub error: Option<String>,
    /// Overrides the folder (tests).
    pub folder: Option<PathBuf>,
}

impl Plugins {
    pub fn folder(&self) -> Option<PathBuf> {
        self.folder.clone().or_else(|| filmcraft_engine::autosave::default_data_dir().map(|d| d.join("plugins")))
    }

    /// Reads the plugins folder again.
    pub fn refresh(&mut self) {
        let entries = self.folder().and_then(|folder| std::fs::read_dir(folder).ok());
        let mut found: Vec<Installed> = entries
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|dir| dir.join(MANIFEST).is_file())
            .map(|dir| Installed { manifest: Manifest::load(&dir), dir })
            .collect();
        found.sort_by(|a, b| a.dir.cmp(&b.dir));
        self.installed = Some(found);
    }

    pub fn start(&mut self, plugin: &Installed, wake: impl Fn() + Send + 'static) {
        self.running = None;
        self.asking = None;
        let started = plugin.manifest.clone().and_then(|manifest| Running::start(&plugin.dir, &manifest, wake));
        match started {
            Ok(running) => (self.running, self.error) = (Some(running), None),
            Err(error) => self.error = Some(error),
        }
    }

    pub fn stop(&mut self) {
        self.running = None;
        self.error = None;
    }
}

/// Handles what the running plugin sent since the last frame.
pub fn tick(app: &mut crate::FilmcraftApp, ctx: &egui::Context) {
    let Some(mut running) = app.plugins.running.take() else { return };
    let mut failed = None;
    for n in 0.. {
        if n == PER_FRAME {
            ctx.request_repaint();
            break;
        }
        let line = match running.from_plugin.try_recv() {
            Ok(Incoming::Line(line)) => line,
            Ok(Incoming::Closed(why)) => {
                failed = Some(why);
                break;
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                failed = Some("the plugin stopped".to_owned());
                break;
            }
        };
        let handled = match serde_json::from_str::<Message>(&line) {
            Ok(Message::Panel { panel }) => running.set_panel(panel),
            Ok(Message::Call { id, method, params }) => {
                let result = if running.manifest.permissions.contains(&method) && ALLOWED.contains(&method.as_str()) {
                    app.session.execute(&method, params).map_err(|e| e.to_string())
                } else {
                    Err(format!("the plugin has no permission for {method}"))
                };
                running.send(match result {
                    Ok(result) => json!({"id": id, "ok": true, "result": result}),
                    Err(error) => json!({"id": id, "ok": false, "error": error}),
                });
                Ok(())
            }
            Err(error) => Err(format!("the plugin sent a message FilmCraft does not understand: {error}")),
        };
        if let Err(error) = handled {
            failed = Some(error);
            break;
        }
    }
    match failed {
        // Dropping `running` stops the program.
        Some(error) => app.plugins.error = Some(format!("{}: {error}", running.manifest.name)),
        None => app.plugins.running = Some(running),
    }
}
