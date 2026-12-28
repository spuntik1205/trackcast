<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo.png" />
    <img src="assets/logo-dark.png" alt="Trackcast Logo" width="88" />
  </picture>
</p>

<h1 align="center">Trackcast</h1>

<p align="center">
  Make dubs, alone or with friends. A desktop app for Linux, macOS and Windows,
  written in Rust with <a href="https://gpui.rs">GPUI</a>.
</p>

## Features

- **Home**: your projects and dubbings
- **Editor**: turn a video into a dub pack
- **Studio**: choose a character, record its lines over the film while you see how
  well your timing follows the original, and export the dubbed video
  or only its sound. Friends with the same pack can join you live by typing in a
  short code. There is nothing to set up, and no port to open. They can leave
  when they are finished, and only the host has to stay.
- **Settings**: profile, language (English or Czech), a black, white or
  custom color theme, sound, preview, keyboard shortcuts, export and more

## Screenshots

| Home | Home (White) |
| --- | --- |
| ![Home](assets/home.png) | ![Home in white](assets/home-white.png) |

| Editor | Editor (White) |
| --- | --- |
| ![Editor](assets/editor.png) | ![Editor in white](assets/editor-white.png) |

| Studio | Settings | Own Colors |
| --- | --- | --- |
| ![Studio](assets/studio.png) | ![Settings](assets/settings.png) | ![Settings with own colors](assets/settings-colors.png) |

## Install

**Linux and macOS.** This installs the newest release for your user account.

```sh
curl -fsSL https://raw.githubusercontent.com/spuntik1205/trackcast/main/install.sh | bash
```

On Linux it needs an x86-64 system with glibc 2.35 or newer, such as Ubuntu 22.04 or
Debian 12. It checks for [FFmpeg](https://ffmpeg.org), which Trackcast uses for videos,
and offers to install it.

On macOS the command builds Trackcast on your Mac, which takes several minutes and needs
[Rust](https://rustup.rs) and Apple's command line tools (`xcode-select --install`).
macOS blocks the ready-made app from the release page, because it has no certificate from
Apple. To open that one anyway, try it once, then choose **Open Anyway** under **System
Settings → Privacy & Security**.

To update Trackcast, or to remove it:

```sh
curl -fsSL https://raw.githubusercontent.com/spuntik1205/trackcast/main/update.sh | bash
curl -fsSL https://raw.githubusercontent.com/spuntik1205/trackcast/main/uninstall.sh | bash
```

Removing keeps your projects and settings. To delete them too, end the second command with
`bash -s -- --purge`.

**Windows 10 and 11.** Run `Trackcast-windows-x64-setup.exe` from the
[latest release](https://github.com/spuntik1205/trackcast/releases/latest). It brings
FFmpeg along and needs no administrator rights. The setup is not signed, so Windows
may ask first: choose **More info → Run anyway**. To update, run the newer setup. To
remove it, use **Settings → Apps**.

## Building

You need a current stable Rust toolchain, and FFmpeg with `libx264`, `libtheora` and
`libvorbis`. `ffmpeg` and `ffprobe` are looked for next to the Trackcast program
first, then on `PATH`. On macOS, use Homebrew's `ffmpeg-full`; the plain `ffmpeg`
has no Theora.

On Linux you also need the development packages for ALSA, fontconfig, Wayland, X11,
xkbcommon and Vulkan. `.github/workflows/build.yml` has their names on Ubuntu.

```sh
cargo run --release
cargo run --release -- video.mkv    # or a .tcast, .zip or pack folder
```

## Editor shortcuts

They work when no text field is focused. Change them in the settings; the keyboard button
above the timeline lists the current ones.

| Key                   | Action                          |
| --------------------- | ------------------------------- |
| Space                 | Play or pause                   |
| Enter                 | Play the selected line          |
| N                     | Add a line at the playhead      |
| Delete                | Delete the selected line        |
| Up, Down              | Previous or next line           |
| Left, Right           | Back or forward one second      |
| Ctrl+Z, Ctrl+Shift+Z  | Undo, redo                      |
| Plus, Minus           | Zoom the timeline               |
| 0                     | Show the whole timeline         |
| Ctrl+S                | Save now                        |
| Ctrl+scroll, or scroll over the times | Zoom at the mouse |
| Shift+scroll          | Move along the timeline         |

On macOS, use Cmd instead of Ctrl.

## Code

- `crates/core`: pack formats, project model, subtitles, FFmpeg, recordings and
  sessions. No user interface.
- `crates/app`: the GPUI app.
- `crates/core/src/i18n.rs`: the Czech texts. A test fails if one is missing.
- `assets/logo.png`: the logo, and `logo-dark.png` for light backgrounds.
- `assets/icon.png`: the logo on a black tile, for the installed app and the Windows
  setup. `icon-macos.png` has the margin that macOS expects.
- `packaging/`: what the installers are made from.
- `docs/FORMAT.md`: both pack formats.
- `docs/PROTOCOL.md`: how sessions work, for other apps such as one for Android.

```sh
cargo test
TRACKCAST_SAMPLE=/path/to/pack cargo test -p trackcast-core -- --ignored
cargo run -p trackcast-core --example convert -- old-pack.zip new.tcast
```

Your data is in the system's app data folder (`~/.local/share/trackcast` on
Linux). Set `TRACKCAST_DATA` to use another one.

## Releasing

1. Set the new version in `Cargo.toml` and run `cargo check` so `Cargo.lock` follows.
2. Commit, then push a matching tag such as `v0.1.0`.
3. GitHub Actions builds everything into a draft release. Check it, then publish it.
   `install.sh` offers it from then on.

The repository has to be public for `install.sh` to work.

## Credits

The look follows [Tuner](https://github.com/spuntik1205/tuner-music), and so does the
Windows setup. The icons are Material Symbols (Apache 2.0). The fonts are Noto Sans and
JetBrains Mono (both SIL OFL 1.1). The film in the screenshots is
[Sintel](https://durian.blender.org), © Blender Foundation, CC BY 3.0.

## License

Trackcast is free software under the [GNU General Public License](LICENSE), version 3 or
later (GPL-3.0-or-later).
