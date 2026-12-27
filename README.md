<img src="assets/IconHarbor.png" width="96" alt="IconHarbor icon">

# IconHarbor

IconHarbor saves Windows desktop icon positions for each display setup. Give your desk, laptop, gaming monitor and Remote Desktop sessions their own layouts. Unregistered setups stay untouched, including temporary changes while a monitor wakes up.

## Getting started

1. Download `IconHarbor.exe` from [Releases](https://github.com/zyphlux/IconHarbor/releases), or build it: install Rust (MSVC toolchain) and the Windows SDK, then run `.\build.ps1` in PowerShell. The script runs the tests, builds a release binary and copies `IconHarbor.exe` (about 600 KB) next to itself.
2. Put `IconHarbor.exe` in a permanent folder and launch it. One instance runs per session; launching it again opens the window.
3. On first run the window explains what to do: arrange your icons, name the setup and choose **Save this setup**. If **Auto arrange icons** is on, the window offers to turn it off.
4. Repeat on each display setup you want to remember. Enable **Start at sign-in** in the window if desired.

## Updating

IconHarbor checks GitHub for a new release about 20 seconds after it starts and then once a day. When one is out, a notification appears and a banner at the top of the window offers **Update now**, **What's new** and **Skip this version**. The tray menu also offers the update. **Update now** downloads `IconHarbor.exe` from the release into `%LOCALAPPDATA%\IconHarbor\Update`, checks its size, SHA-256 digest and file version, and runs it, which updates the installed copy as described below. The download folder is removed once the updated copy is running. Turn off **More → Check for updates automatically** to stop the daily check, or use **More → Check for updates** at any time. The check only reads the public release information from `api.github.com` and uses the Windows proxy settings.

Release tags must match the version in `Cargo.toml` (for example `v2.1.0`) and each release needs an `IconHarbor.exe` asset.

To update by hand, run the new `IconHarbor.exe` from wherever you downloaded it. If it is newer than the installed copy (the one running, or else the one **Start at sign-in** points to), it closes that copy, replaces its file in the same folder, starts it again and shows a notification. The old file is deleted, **Start at sign-in** keeps working and saved setups are unchanged. This also updates the 1.x C# version. You can then delete the downloaded file.

Running the same or an older version only opens the window of the copy that is already running. If the file cannot be replaced, for example in a folder that needs administrator rights, a message explains why and the downloaded copy runs from its own folder instead.

The interface follows the Windows display language (Simplified Chinese on Chinese Windows, English elsewhere) and the Windows light or dark mode. Primary buttons use your Windows accent colour.

## Using it

Left-click the tray icon to open the window. Right-click for status, restore, pause and exit. Closing the window keeps IconHarbor running in the tray.

The top of the window draws the current screens to scale (taskbar edge, scaling and main display included; the screens of the current setup light up orange). Below it, a status line and a coloured label say what IconHarbor is doing, with at most three buttons for what you can do next:

- **Saved setup**: icons are restored about 10 seconds after the screens settle, then small changes are saved automatically. **Restore icons** puts them back now, **Replace saved positions…** saves the current positions instead and **Undo restore** reverses the last restore.
- **New screens**: icons are never moved. Name the setup and save it, or ignore these screens. After 30 stable seconds a notification points you to the window.
- **Looks like a saved setup** (same monitors, but resolution, scaling, order or taskbar changed): update that setup with the current positions, save a new setup or ignore. Saved positions are never stretched onto different screens.
- **Icon grid changed**: the setup was recognised but its saved positions no longer fit. Icons are not moved until you update the setup.
- **Auto arrange icons is on**: IconHarbor cannot place icons, and offers to turn it off.

Actions that replace or delete something ask for confirmation inside the window first.

**Saved setups** lists every setup; the one in use is marked **Current**. Select a setup to open its editor in place: rename it, set its wait time, change how it is recognised or delete it.

- **Exactly these screens** (default): same monitors, resolution, position and taskbar.
- **Same monitors, any resolution**: the same set of monitor models in any arrangement.
- **Any setup with this many screens**: any local (or remote) session with the same screen count.

The most specific matching setup wins. Positions are stored in pixels, so a broad setup restores automatically only when the screens are as they were when it was saved; otherwise the window offers to update it. Remote Desktop setups can be limited to one client computer.

Automatic saves need three identical samples six seconds apart and stop for overlapping positions, more than 12 moves, additions or removals, or when more than half of a layout of at least three items moves or disappears. The window then offers to restore or keep the change. **Pause** (tray menu or **More** in the window) suspends restoring and saving for an hour or until resumed. Explorer restarts are treated like returning to the setup, because Explorer may reload stale positions.

**More** in the window also opens the data folder and the log, offers **Restore pre-install layout…** when a pre-install snapshot exists, and shows **About**.

Explorer is driven from short-lived child processes with a 20-second limit, so a hung Explorer cannot freeze the tray.

## Local profiles

**More → Open data folder** opens `%LOCALAPPDATA%\IconHarbor`. All copies under the same Windows account share it, and no personal layouts are bundled with the program.

- `profiles.json` lists the registered setups and stays compatible with files written by the earlier C# version. Optional fields: `Scope` (`exact`, `monitors`, `count`), `Client` (Remote Desktop computer name), `Models` (primary monitor identifiers), `FirstCapture`, `GridFallback`, `AllowUndo` and `SettleSeconds`. Unknown fields are preserved.
- Each setup's snapshot stores icon names, full Shell paths and coordinates. Older snapshots without paths still restore by name; ambiguous duplicate names are skipped. One previous version is kept as a `.bak` file.
- `settings.json` holds ignored screen setups. `undo.json` holds positions from before the last restore.
- Optional private migration files (`Before.json`, `<File>.json.grid`) are still honoured.

To remove IconHarbor, turn off **Start at sign-in**, choose **Exit** from the tray menu and delete the executable. Keep the data folder for a future installation.

## Built with

The window is built with [Slint](https://slint.dev) (Fluent style, Skia renderer) under its royalty-free licence; **More → About** shows the Slint attribution. Building needs network access the first time, because the Skia renderer downloads prebuilt binaries.

## Artwork

The icon is a deck of saved layouts: a desktop card with its icons in front of another setup's card, and a teal badge for restoring them. The source is `assets/IconHarbor.svg`; the tray sizes (16, 20, 24 and 32 pixels) are hand-tuned in `assets/IconHarbor-<size>.svg` so they stay sharp. To regenerate `IconHarbor.ico` (11 sizes from 16 to 256 pixels) and `IconHarbor.png`, install Python with Playwright (`pip install playwright`) and run `python assets/make_icon.py`; it renders through the installed Microsoft Edge. Run the build script again to embed the updated icon.
