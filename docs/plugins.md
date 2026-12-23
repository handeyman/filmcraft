# Plugins (prototype)

Status: a prototype in a fork, to try a real plugin against FilmCraft. It is not the shared Craft plugin system; that
design is in [craft-extensions](https://github.com/storytold/craft-extensions/blob/main/docs/ARCHITECTURE.md), and what
is here should give way to it.

A plugin is a folder in the plugins folder (`plugins` in FilmCraft's data directory; on macOS
`~/Library/Application Support/FilmCraft/plugins`) with a `plugin.json`:

```json
{"api": 1, "id": "com.example.tool", "name": "Tool", "version": "1.0", "description": "What it does.",
 "command": ["node", "main.js"], "permissions": ["timeline.read", "timeline.applyCameraCuts"]}
```

Window ▸ Plugins lists the plugins. FilmCraft asks before it starts one, because a plugin is an ordinary program with
the person's own rights: `permissions` limits what it can ask FilmCraft to do, not what it can do to the computer. One
plugin runs at a time, and closing it stops the program.

## Messages

One JSON object per line. FilmCraft writes to the plugin's standard input and reads its standard output. Standard error
is dropped.

| From | Message | |
|---|---|---|
| FilmCraft | `{"event":"start","api":1,…}` | first message |
| FilmCraft | `{"event":"action","id":"go","values":{…}}` | a control was used; `values` holds every select and checkbox |
| plugin | `{"panel":[…controls]}` | replaces the panel |
| plugin | `{"id":1,"method":"timeline.read","params":{}}` | runs a command from `permissions` |
| FilmCraft | `{"id":1,"ok":true,"result":…}` or `{"id":1,"ok":false,"error":"…"}` | its answer |

Controls: `heading {text}`, `text {text, tone: normal|muted|good|bad}`, `button {id, label, enabled}`,
`select {id, label, value, options: [{value, label}]}`, `checkbox {id, label, value}`, `progress {value: 0–1}`.
FilmCraft draws them with its own widgets, so themes and automation ids (`plugin.<id>`) work.

## Commands

- `timeline.read`: the active sequence, times in seconds: `revision`, `frameDuration`, `duration`, `videoTracks` and
  `audioTracks`, each clip with its media `path`, `start`, `duration`, `sourceIn`, `speed`, `gainDb`, `sourceChannels`,
  `audioStream` and `enabled`.
- `timeline.applyCameraCuts {tracks, segments: [{start, end, track}], revision?}`: shows one camera track at a time.
  It cuts the named video tracks where their picture turns on or off and enables or disables the pieces. Nothing moves,
  audio is never touched, and the whole edit is one undo step. With `revision` it refuses a timeline that has changed
  since it was read.
