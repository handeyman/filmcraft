use serde_json::{Value, json};

use crate::Session;

/// A 25 fps sequence with 4 s of bars (picture and tone) on V1/A1 and the same on V2/A2.
fn two_cameras() -> (Session, Value) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"fps": 25, "width": 320, "height": 180})).unwrap();
    let bars = s.execute("file.newBarsAndTone", json!({"seconds": 4})).unwrap()["item"].clone();
    for (video, audio) in [("V1", "A1"), ("V2", "A2")] {
        s.execute("timeline.place", json!({"item": bars, "time": 0, "track": video, "audioTrack": audio})).unwrap();
    }
    let read = s.execute("timeline.read", json!({})).unwrap();
    (s, read)
}

fn id(read: &Value, n: usize) -> u64 {
    read["videoTracks"][n]["id"].as_u64().unwrap()
}

fn shown(read: &Value, n: usize) -> Vec<(f64, f64, bool)> {
    let clips = read["videoTracks"][n]["clips"].as_array().unwrap();
    clips.iter().map(|c| (c["start"].as_f64().unwrap(), c["duration"].as_f64().unwrap(), c["enabled"].as_bool().unwrap())).collect()
}

#[test]
fn cameras_switch_and_audio_is_left_alone() {
    let (mut s, before) = two_cameras();
    let audio = s.active_sequence().unwrap().audio_tracks.clone();
    assert!(audio.iter().any(|t| !t.items.is_empty()), "there is audio to leave alone");
    let (a, b) = (id(&before, 0), id(&before, 1));
    let params = json!({"tracks": [a, b], "revision": before["revision"], "segments": [
        {"start": 0.0, "end": 1.0, "track": a}, {"start": 1.0, "end": 2.6, "track": b}, {"start": 2.6, "end": 4.0, "track": a}]});
    let done = s.execute("timeline.applyCameraCuts", params).unwrap();
    assert_eq!(done, json!({"switches": 2, "cuts": 4}));
    let after = s.execute("timeline.read", json!({})).unwrap();
    let near = |got: Vec<(f64, f64, bool)>, want: [(f64, f64, bool); 3]| {
        assert_eq!(got.len(), 3, "{got:?}");
        for (g, w) in got.iter().zip(want) {
            assert!((g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6 && g.2 == w.2, "{g:?} is not {w:?}");
        }
    };
    near(shown(&after, 0), [(0.0, 1.0, true), (1.0, 1.6, false), (2.6, 1.4, true)]);
    near(shown(&after, 1), [(0.0, 1.0, false), (1.0, 1.6, true), (2.6, 1.4, false)]);
    assert_eq!(s.active_sequence().unwrap().audio_tracks, audio, "no audio clip is cut, linked anew or switched");
    // one undo takes all of it back
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.execute("timeline.read", json!({})).unwrap()["revision"], before["revision"]);
}

#[test]
fn switching_again_replaces_the_switches() {
    let (mut s, read) = two_cameras();
    let (a, b) = (id(&read, 0), id(&read, 1));
    for segments in [json!([{"start": 0, "end": 2, "track": a}, {"start": 2, "end": 4, "track": b}]), json!([{"start": 0, "end": 4, "track": b}])] {
        s.execute("timeline.applyCameraCuts", json!({"tracks": [a, b], "segments": segments})).unwrap();
    }
    let after = s.execute("timeline.read", json!({})).unwrap();
    assert!(shown(&after, 0).iter().all(|c| !c.2));
    assert!(shown(&after, 1).iter().all(|c| c.2));
}

#[test]
fn bad_requests_change_nothing() {
    let (mut s, read) = two_cameras();
    let (a, b) = (id(&read, 0), id(&read, 1));
    let audio = read["audioTracks"][0]["id"].as_u64().unwrap();
    let good = json!([{"start": 0, "end": 4, "track": a}]);
    for params in [
        json!({}),
        json!({"tracks": [a], "segments": []}),
        json!({"tracks": [a], "segments": [{"start": 2, "end": 1, "track": a}]}),
        json!({"tracks": [a], "segments": [{"start": 0, "end": 1e300, "track": a}]}),
        json!({"tracks": [a, b], "segments": [{"start": 0, "end": 1, "track": a}, {"start": 2, "end": 3, "track": b}]}),
        json!({"tracks": [b], "segments": good}),
        json!({"tracks": [a, audio], "segments": good}),
        json!({"tracks": [a], "segments": good, "revision": "stale"}),
    ] {
        assert!(s.execute("timeline.applyCameraCuts", params.clone()).is_err(), "{params}");
    }
    assert_eq!(s.execute("timeline.read", json!({})).unwrap()["revision"], read["revision"]);
}
