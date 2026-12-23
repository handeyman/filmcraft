//! What a plugin reads and edits: the active timeline with its media and audio routing, and camera switching that
//! only ever touches video tracks. The commands are ordinary commands, so they also run headless.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use filmcraft_edit::split_track_at;
use filmcraft_project::{MediaRef, Project, Sequence, Track, TrackId, TrackKind};
use filmcraft_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, has_seq};
use crate::{EngineError, Result, Session};

/// The most camera segments one call takes: far above any episode, below what would stall the app.
const MAX_SEGMENTS: usize = 100_000;

/// One stretch of the timeline that shows one camera track.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Segment {
    start: Tick,
    end: Tick,
    track: TrackId,
}

/// A value that changes whenever the sequence does, so an edit worked out from an older timeline is refused.
fn revision(seq: &Sequence, id: u64) -> Result<String> {
    let text = serde_json::to_string(seq).map_err(|e| EngineError::Other(e.to_string()))?;
    let mut hash = DefaultHasher::new();
    id.hash(&mut hash);
    text.hash(&mut hash);
    Ok(format!("{:016x}", hash.finish()))
}

fn track_json(project: &Project, track: &Track, number: usize) -> Value {
    let audio = track.kind == TrackKind::Audio;
    let clips: Vec<Value> = track
        .items
        .iter()
        .map(|clip| {
            let media = project.resolve_media(clip.item).map(|(_, media, _)| media);
            let path = media.and_then(|m| match &m.media {
                MediaRef::File { path } => Some(path.clone()),
                MediaRef::Generator(_) => None,
            });
            json!({
                "id": clip.id.0,
                "name": clip.name,
                "path": path,
                "offline": media.is_some_and(|m| m.offline),
                "start": clip.start.seconds(),
                "duration": clip.duration.seconds(),
                "sourceIn": clip.source_in.seconds(),
                "speed": clip.speed,
                "reverse": clip.reverse,
                "enabled": clip.enabled,
                "gainDb": clip.gain_db,
                "sourceChannels": clip.source_channels,
                "audioStream": clip.audio_stream,
            })
        })
        .collect();
    json!({
        "id": track.id.0,
        "number": number,
        "label": format!("{}{number}", if audio { "A" } else { "V" }),
        "name": track.name,
        "locked": track.locked,
        "enabled": track.enabled,
        "muted": track.muted,
        "clips": clips,
    })
}

/// `timeline.read`: the active sequence as a plugin sees it. Times are seconds.
fn read(s: &mut Session, _: &Value) -> Result<Value> {
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?.0;
    let rate = s.sequence_rate();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let tracks = |list: &[Track]| -> Vec<Value> { list.iter().enumerate().map(|(i, t)| track_json(&s.project, t, i + 1)).collect() };
    let end = seq.video_tracks.iter().chain(&seq.audio_tracks).map(Track::end).max().unwrap_or(Tick::ZERO);
    Ok(json!({
        "sequence": id,
        "revision": revision(seq, id)?,
        "frameDuration": rate.frame_duration().seconds(),
        "duration": end.seconds(),
        "videoTracks": tracks(&seq.video_tracks),
        "audioTracks": tracks(&seq.audio_tracks),
    }))
}

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::Other(message.into())
}

/// The checked segments: in order, without gaps or overlaps, on whole frames; those shorter than a frame drop out.
fn segments(s: &Session, p: &Value) -> Result<Vec<Segment>> {
    let list = p.get("segments").and_then(Value::as_array).ok_or_else(|| bad("segments must be a list"))?;
    if list.is_empty() || list.len() > MAX_SEGMENTS {
        return Err(bad(format!("segments must hold 1 to {MAX_SEGMENTS} entries")));
    }
    let rate = s.sequence_rate();
    let tolerance = rate.frame_duration().seconds() / 2.0;
    let mut out: Vec<Segment> = Vec::with_capacity(list.len());
    let mut last_end: Option<f64> = None;
    for (n, entry) in list.iter().enumerate() {
        let number = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && (0.0..=1.0e6).contains(v))
                .ok_or_else(|| bad(format!("segment {n}: {key} must be a time in seconds")))
        };
        let (start, end) = (number("start")?, number("end")?);
        let track = entry.get("track").and_then(Value::as_u64).ok_or_else(|| bad(format!("segment {n}: track must be a track id")))?;
        if end <= start {
            return Err(bad(format!("segment {n} ends before it starts")));
        }
        if last_end.is_some_and(|last| (start - last).abs() > tolerance) {
            return Err(bad(format!("segment {n} does not start where the one before it ends")));
        }
        last_end = Some(end);
        let snap = |t: f64| rate.snap_nearest(Tick::from_seconds_f64(t));
        let start = out.last().map_or_else(|| snap(start), |prev| prev.end);
        let segment = Segment { start, end: snap(end), track: TrackId(track) };
        if segment.end <= segment.start {
            continue;
        }
        match out.last_mut() {
            Some(prev) if prev.track == segment.track => prev.end = segment.end,
            _ => out.push(segment),
        }
    }
    if out.is_empty() { Err(bad("the segments are all shorter than a frame")) } else { Ok(out) }
}

/// `timeline.applyCameraCuts`: over the stretch the segments cover, each camera track shows only where a segment names
/// it. The tracks are cut where their picture turns on or off and the pieces are enabled or disabled; nothing moves or
/// is deleted, and audio tracks are never looked at. One undo step.
fn apply_camera_cuts(s: &mut Session, p: &Value) -> Result<Value> {
    let segments = segments(s, p)?;
    let tracks: HashSet<TrackId> = p
        .get("tracks")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("tracks must be a list of video track ids"))?
        .iter()
        .filter_map(Value::as_u64)
        .map(TrackId)
        .collect();
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?.0;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if let Some(expected) = p.get("revision").and_then(Value::as_str)
        && expected != revision(seq, id)?
    {
        return Err(bad("the timeline changed since the plugin read it; analyze again"));
    }
    for id in &tracks {
        let track = seq.video_tracks.iter().find(|t| t.id == *id).ok_or_else(|| bad(format!("track {} is not a video track of this sequence", id.0)))?;
        if track.locked {
            return Err(bad(format!("video track {} is locked", track.name)));
        }
    }
    if let Some(segment) = segments.iter().find(|segment| !tracks.contains(&segment.track)) {
        return Err(bad(format!("segment track {} is not in tracks", segment.track.0)));
    }
    let (Some(first), Some(last)) = (segments.first(), segments.last()) else { return Err(bad("no segments")) };
    let (from, to) = (first.start, last.end);
    let switches = segments.len() - 1;
    let cuts = s.edit_sequence("Switch Cameras", |seq, ctx, _| {
        let mut cuts = 0;
        for track in seq.video_tracks.iter_mut().filter(|t| tracks.contains(&t.id)) {
            // Where this track's picture turns on or off, and the ends of the stretch being switched.
            let mut points = vec![from];
            for pair in segments.windows(2) {
                if let [a, b] = pair
                    && (a.track == track.id) != (b.track == track.id)
                {
                    points.push(b.start);
                }
            }
            points.push(to);
            let mut links = HashMap::new();
            for t in points {
                links.clear();
                cuts += usize::from(split_track_at(track, t, ctx, &mut links).is_some());
            }
            for clip in &mut track.items {
                let end = clip.start + clip.duration;
                if clip.start < from || end > to {
                    continue;
                }
                let at = segments.partition_point(|segment| segment.end <= clip.start);
                clip.enabled = segments.get(at).is_some_and(|segment| segment.track == track.id);
            }
        }
        Ok(cuts)
    })?;
    Ok(json!({"switches": switches, "cuts": cuts}))
}

/// The plugin commands.
pub fn commands() -> Vec<CommandSpec> {
    let spec =
        |id, label, params, run, journal| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal, named: NamedKeys::NONE };
    vec![
        spec("timeline.read", "Read Timeline", "{}", read as fn(&mut Session, &Value) -> Result<Value>, false),
        spec(
            "timeline.applyCameraCuts",
            "Switch Cameras",
            r#"{"tracks":[trackId],"segments":[{"start":seconds,"end":seconds,"track":trackId}],"revision":str?}"#,
            apply_camera_cuts,
            true,
        ),
    ]
}
