# Pack formats

Trackcast reads and writes two kinds of dub pack.

|                          | Trackcast `.tcast`          | Choicer Voicer `.zip`                  |
| ------------------------ | --------------------------- | -------------------------------------- |
| Video                    | H.264 + AAC in MP4          | Theora + Vorbis in Ogg                 |
| Each line                | One entry in the manifest   | A `.txt`, a `.wav` and a `.jpg`        |
| Works in Choicer Voicer  | No                          | Yes                                    |

The WAV and JPEG of a Choicer Voicer line are copies of what is already in the
video: its sound from start to end, and the frame in the middle. A `.tcast`
stores only the times.

## `.tcast`, version 1

A ZIP archive with these files at its root:

- `manifest.json`: UTF-8, may be compressed
- `video.mp4`: H.264 (`yuv420p`) and stereo AAC, with the index at the front.
  There is no audio track when the source video has no sound
- `cover.jpg`: optional

Media is stored uncompressed, so a player can read the video from inside the
archive at its offset. On Android, `MediaExtractor.setDataSource(fd, offset, length)`
does this.

```json
{
  "format": "trackcast-pack",
  "version": 1,
  "title": "Horimiya E1",
  "authors": ["MK Dubbing"],
  "duration_ms": 1425091,
  "video": "video.mp4",
  "cover": "cover.jpg",
  "characters": [{ "id": 0, "name": "Kyouko Hori", "color": "#7D9FE0" }],
  "clips": [
    { "id": 187, "character": 0, "start_ms": 674098, "end_ms": 677686, "text": "A ona tě viděla?" }
  ]
}
```

Every field shown is required, except `cover`.

Rules for readers:

- Reject a `format` you do not know and a `version` above the one you support.
  Ignore unknown fields.
- `video` and `cover` are plain file names. Reject anything containing a path.
- Clips are sorted by `start_ms`. They may overlap. `end_ms` is exclusive and
  always greater than `start_ms`. It may be greater than `duration_ms`.
- Every `clip.character` is the `id` of a character. Ids are unique but need not
  be consecutive.
- Trackcast's editor limits `text` to 500 characters, but imported lines can be
  longer, so accept any length.

When Trackcast opens a pack of either kind, it measures the video itself instead
of trusting `duration_ms`. It moves lines that end more than a minute after the
video, and cuts lines longer than an hour, titles and author names over 200
characters, character names over 60, `text` over 2000 and lists of over 50
authors. It refuses packs with more than 20,000 lines, or with a video or cover
that unpacks to over 20 times its size in the archive (or over 20 MB, if that is
more). A cover that is not a JPEG, PNG or WebP picture is ignored.

## Choicer Voicer pack

Its text files use the syntax of Godot's `ConfigFile`. There is no official
description of the format; this follows existing packs. All keys are in the
section `[data]`. Trackcast ignores section names when it reads, so check your
files for it yourself.

- `_pack_info.ini`: `title`, `authors` (list), `icon` (file name, optional)
- `dub_video.ogv`
- For each line, `NNN_Name.txt` with `caption`, `image`, `dub_timestamps`
  (list of seconds) and `dub_characters` (list), next to `NNN_Name.wav`
  (mono, 48 kHz, 16-bit) and `NNN_Name.jpg` (1280 pixels wide)

`_pack_info.ini`:

```ini
[data]

title="Horimiya E1"
icon="_cover.jpg"
authors=["MK Dubbing"]
```

`001_Kyouko_Hori.txt`:

```ini
[data]

caption="A ona řekla: \"Ne.\""
image="001_Kyouko_Hori.jpg"
dub_timestamps=[674.098]
dub_characters=["Kyouko Hori"]
```

In strings, write `\` as `\\` and `"` as `\"`. Line breaks may stay as they are.

A line's length is not written down. It is the length of its WAV.

With several `dub_timestamps`, the line is repeated at each of them. The first
name in `dub_characters` belongs to the first time, and so on; if there are fewer
names than times, Trackcast uses the last name for the rest.
