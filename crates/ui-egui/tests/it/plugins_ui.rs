//! Headless UI tests of the Plugins panel: a plugin starts only after the question, draws its controls, runs only the
//! commands it was given, and leaves the app standing when it stops or misbehaves.
#![cfg(unix)]

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::support::{Drive, Launch, builder, demo_session, driver};

driver!(Driver);

const MANIFEST: &str = r#"{"api":1,"id":"test.plugin","name":"Test Plugin","command":["sh","main.sh"],"permissions":["timeline.read"]}"#;

/// Asks for a command it may run and one it may not, reports both, then answers its button.
const SCRIPT: &str = r#"
read start
echo '{"id":1,"method":"timeline.read"}'
read reply
case "$reply" in *'"ok":true'*'"videoTracks"'*) one=read;; *) one=failed;; esac
echo '{"id":2,"method":"timeline.applyCameraCuts","params":{}}'
read reply
case "$reply" in *permission*'"ok":false'*|*'"ok":false'*permission*) two=refused;; *) two=allowed;; esac
echo '{"panel":[{"type":"text","text":"'$one' '$two'"},{"type":"checkbox","id":"box","label":"Box","value":false},{"type":"button","id":"go","label":"Go"}]}'
while read action; do
  case "$action" in *'"id":"go"'*'"box":true'*) echo '{"panel":[{"type":"text","text":"went"}]}';; esac
done
"#;

fn install(folder: &Path, manifest: &str, script: &str) {
    let dir = folder.join("test");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.json"), manifest).unwrap();
    std::fs::write(dir.join("main.sh"), script).unwrap();
}

fn open(folder: &Path) -> Driver {
    let mut d = Driver::open(demo_session(), builder());
    d.app().plugins.folder = Some(folder.to_path_buf());
    d.ok("ui.panel.show", json!({"panel": "Plugins"}));
    d.frames(3);
    d
}

/// Runs frames until `done`, for as long as a slow machine may need.
fn until(d: &mut Driver, what: &str, done: impl Fn(&mut Driver) -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done(d) {
        assert!(Instant::now() < limit, "{what}; error: {:?}", d.app().plugins.error);
        std::thread::sleep(Duration::from_millis(10));
        d.frames(1);
    }
}

fn says(d: &mut Driver, text: &str) -> bool {
    let shown = d.app().plugins.running.as_ref().map(|p| format!("{:?}", p.panel)).unwrap_or_default();
    shown.contains(text)
}

#[test]
fn a_plugin_starts_after_the_question_and_runs_only_what_it_may() {
    let folder = tempfile::tempdir().unwrap();
    install(folder.path(), MANIFEST, SCRIPT);
    let mut d = open(folder.path());
    d.click("plugins.open.test.plugin");
    d.frames(2);
    assert!(d.app().plugins.running.is_none(), "nothing starts before the answer");
    d.click("plugins.start");
    until(&mut d, "the panel appears", |d| says(d, "read refused"));
    d.frames(2);
    d.click("plugin.box");
    d.click("plugin.go");
    until(&mut d, "the button reaches the plugin with the box's value", |d| says(d, "went"));
    d.click("plugins.stop");
    assert!(d.app().plugins.running.is_none() && d.app().plugins.error.is_none());
}

#[test]
fn a_plugin_that_stops_or_sends_nonsense_is_reported() {
    for (script, want) in [("read start\nexit 0\n", "stopped"), ("read start\necho hello\nsleep 60\n", "does not understand")] {
        let folder = tempfile::tempdir().unwrap();
        install(folder.path(), MANIFEST, script);
        let mut d = open(folder.path());
        d.click("plugins.open.test.plugin");
        d.frames(2);
        d.click("plugins.start");
        until(&mut d, "the error shows", |d| d.app().plugins.error.as_deref().is_some_and(|e| e.contains(want)));
        assert!(d.app().plugins.running.is_none());
    }
}

#[test]
fn a_manifest_that_asks_for_too_much_is_not_offered() {
    let folder = tempfile::tempdir().unwrap();
    install(folder.path(), &MANIFEST.replace("timeline.read", "file.save"), SCRIPT);
    let mut d = open(folder.path());
    assert!(!d.has("plugins.open.test.plugin"));
    assert!(d.app().plugins.installed.as_ref().unwrap()[0].manifest.as_ref().is_err_and(|e| e.contains("file.save")));
}
