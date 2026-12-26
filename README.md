<div align="center">

<img src="docs/logo.png" width="96" alt="TinyNotch logo">

# TinyNotch

**A Mac-style notch for Windows, in one 580 KB exe.**

[![Build](https://github.com/Dszae/TinyNotch/actions/workflows/build.yml/badge.svg)](https://github.com/Dszae/TinyNotch/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/Dszae/TinyNotch)](https://github.com/Dszae/TinyNotch/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[**Download TinyNotch.exe**](https://github.com/Dszae/TinyNotch/releases/latest/download/TinyNotch.exe)

<img src="docs/demo.gif" width="820" alt="TinyNotch playing music, changing volume and brightness, holding files, catching a screenshot, running a timer, showing a Claude Code message and render progress, then shrinking over a maximized browser">

</div>

TinyNotch puts a small black notch at the top of your screen. It stays out of the way until you play something, take a screenshot, change the volume, drop a file on it or hover over it.

There's no installer and no account, and it never connects to the internet. It's written in Rust and needs nothing else installed.

## What it does

<img src="docs/expanded.png" width="600" alt="The open notch with a song, a caught screenshot and three other files on the shelf, a running timer, and volume and brightness sliders">

- **Controls whatever is playing.** Spotify, a YouTube tab, VLC: if Windows can see it, you get the cover art, seek bar and play, pause and skip.
- **Holds files for you.** Drag files onto the notch, switch windows, then drag them out one by one or all together. The shelf only remembers where files are, so taking one off never deletes it.
- **Catches new files.** New screenshots and finished downloads land on the shelf by themselves, newest first, with a small preview for images. It keeps the last five. To turn it off, right-click the tray icon and untick **Put new screenshots and downloads on the shelf**.
- **Runs a timer.** Pick 1 to 180 minutes. The countdown stays visible while the notch is closed.
- **Shows messages and progress from your scripts.** One command puts a render, a build or Claude Code in the notch. [How to use it](#show-your-own-messages).
- **Stays off your browser tabs.** Over a maximized window it shrinks to a thin line, or a small countdown if a timer is running, and clicks go through to the window below. Hold the pointer at the top edge for a moment to open it.
- **Changes volume and brightness.** Open the notch and drag the sliders.
- **Shows volume, brightness and battery.** The notch stretches for a moment when one of them changes.

| | |
|---|---|
| Music, files and a timer, closed | <img src="docs/compact.png" width="420" alt="Closed notch with cover art, file count, countdown and sound bars"> |
| Over a maximized window, with a timer | <img src="docs/tucked.png" width="420" alt="Small countdown over the tabs of a maximized browser"> |
| Message from Claude Code | <img src="docs/message.png" width="420" alt="Bell icon and the text Claude needs your answer"> |
| Progress from a script | <img src="docs/progress.png" width="420" alt="Closed notch showing Rendering at 60%, next to the music, files and timer"> |
| Volume | <img src="docs/volume.png" width="420" alt="Volume at 60%"> |
| Brightness | <img src="docs/brightness.png" width="420" alt="Brightness at 80%"> |
| Charger plugged in | <img src="docs/battery.png" width="420" alt="Battery charging at 76%"> |

It also hides behind fullscreen games and videos, never takes keyboard focus, and lets clicks through everywhere around it.

## Install

1. [Download `TinyNotch.exe`](https://github.com/Dszae/TinyNotch/releases/latest/download/TinyNotch.exe) and put it somewhere permanent.
2. Open it. The exe isn't code-signed, so Windows SmartScreen may warn you. Choose **More info**, then **Run anyway**, or build it yourself with the steps below.

It starts with Windows from then on. To change that, right-click the tray icon and untick **Start with Windows**. The same menu moves it to another display, stops it catching new files and quits it.

To update, quit it from the tray icon and replace the exe with the new one. It doesn't check for updates by itself.

To remove it, turn off **Start with Windows**, quit, and delete the exe.

**Requirements:** 64-bit Windows 11. Windows 10 should work too, but nobody has tested it yet. If you try it, [tell me how it went](https://github.com/Dszae/TinyNotch/issues).

## Show your own messages

While TinyNotch is running, any script can post to it:

```powershell
.\TinyNotch.exe --show "Backup finished"             # drops down for a few seconds
.\TinyNotch.exe --show "Rendering" --progress 60     # stays, run it again to update it
.\TinyNotch.exe --show "Rendering" --progress 100    # shows a tick and goes away
.\TinyNotch.exe --clear                              # removes it early
```

There's one progress item at a time, and the newest one wins. If a script stops halfway, open the notch and press the × next to it. The exit code is 0 when the message was delivered, 1 when TinyNotch isn't running and 2 when the command is wrong. Messages stay on your PC.

### Claude Code

To see when Claude Code needs you or has finished, add this to `~/.claude/settings.json`, with the path to your own copy:

```json
{
  "hooks": {
    "Notification": [
      { "matcher": "permission_prompt", "hooks": [{ "type": "command", "command": "C:/TinyNotch/TinyNotch.exe", "args": ["--show", "Claude needs your answer"] }] }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "C:/TinyNotch/TinyNotch.exe", "args": ["--show", "Claude is done"] }] }
    ]
  }
}
```

Claude Code may show a harmless hook error if TinyNotch isn't running.

## Build it yourself

You need [Rust](https://rustup.rs). You don't need Visual Studio: the build script uses Rust's GNU toolchain, which has its own linker, and downloads it if it's missing.

```powershell
git clone https://github.com/Dszae/TinyNotch
cd TinyNotch
powershell -ExecutionPolicy Bypass -File build.ps1
```

The first build takes about a minute. To run the self-test, which drives the real window and saves a picture of each state:

```powershell
.\TinyNotch.exe --selftest shots
```

## How it works

About 2,700 lines of Rust, tests included. The only direct dependencies are Microsoft's [`windows`](https://crates.io/crates/windows) and `windows-core` crates, which give Rust access to the Windows API. `Cargo.lock` holds two of their helper crates at 0.3.0, because later versions need a tool the GNU toolchain doesn't fully include. Avoid a plain `cargo update`.

| File | What's in it |
|---|---|
| [`src/main.rs`](src/main.rs) | Startup, the window and script messages |
| [`src/app.rs`](src/app.rs) | What the notch shows, layout, animation, mouse, shelf and timer |
| [`src/draw.rs`](src/draw.rs) | Drawing with Direct2D |
| [`src/media.rs`](src/media.rs) | Media sessions, and choosing which app to show |
| [`src/native.rs`](src/native.rs) | Volume, brightness, image previews, folder watching and the registry |
| [`src/shell.rs`](src/shell.rs) | Dragging files in and out, and the tray icon |
| [`src/access.rs`](src/access.rs) | Screen reader support |
| [`src/selftest.rs`](src/selftest.rs) | The self-test |
| [`build.rs`](build.rs) | Puts the icon, version and manifest into the exe |

On the laptop it was written on, it uses about 0% CPU when idle and around 40 MB of memory. Its private share starts at 8 MB and was 27 MB after a few minutes of heavy use.

## Known limits

- Windows still shows its own volume and brightness popup. There's no official way to turn that off.
- Brightness only works on screens Windows can dim itself, which usually means laptop screens. On other screens the brightness slider is hidden.
- Dragging a file from the shelf to a folder on the same drive moves it, the same as File Explorer. Hold Ctrl to copy.
- It catches files saved to your Downloads and Screenshots folders, but not to folders inside them.
- The shelf empties when you quit. Your files stay where they are.

## Ideas for later

Next calendar event, Bluetooth device battery, clipboard history and notifications. If you want one of these, or something else, [open an issue](https://github.com/Dszae/TinyNotch/issues). Pull requests are welcome, and small ones get reviewed fastest.

If TinyNotch earns a spot on your screen, a star helps other people find it.

## License

[MIT](LICENSE). TinyNotch isn't affiliated with Apple or Microsoft. The song in the screenshots is made up.
