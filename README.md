<img src="assets/IconHarbor.png" width="96" alt="IconHarbor icon">

# IconHarbor

IconHarbor saves Windows desktop icon positions for each display setup. Give your desk, laptop, gaming monitor and Remote Desktop sessions their own layouts. Unregistered setups stay untouched, including temporary changes while a monitor wakes up.

## Getting started

1. On Windows 11, run `.\build.ps1` in PowerShell. The build uses the 64-bit .NET Framework compiler and runs self-tests.
2. Put `IconHarbor.exe` in a permanent folder and launch it. The executable includes the app and tray icons. Only one instance runs per session.
3. Turn off **View → Auto arrange icons** in the desktop context menu. Arrange your icons, right-click the IconHarbor icon in the system tray and choose **Save Layout Now**. Confirm the first registration.
4. Repeat for each display setup you want to remember. Enable **Start at Sign-in** in the tray menu if desired.

## How it works

Each registration matches the local or RDP session type, display count, monitor models, primary screen and working areas. This supports single and multiple displays. A changed resolution, taskbar position, screen order or scaling may require a new registration or manual save. Mirrored remote control software can appear as a local session.

On returning to a registered setup, allow about 10 seconds for the displays to settle. IconHarbor then asks Explorer to move matching icons. The same happens after Explorer restarts, because it may reload stale positions. **Restore Layout** reapplies the saved positions on demand. Files and shortcuts stay in their folders. Ambiguous duplicate names after removing shortcut extensions are skipped.

After a successful restore, three identical samples six seconds apart save small changes in about 12–18 seconds. Choose **Save Layout Now** before switching immediately or after a major rearrangement. Automatic saves stop for overlapping positions, more than 12 moves, additions or removals in any category, or when more than half of a layout of at least three items moves or disappears. Small changes made by Windows can still be learned. **Pause / Resume** suspends both saving and restoration for the current run.

## Local profiles

Use **Open Profiles Folder** to find `%LOCALAPPDATA%\IconHarbor`. All installs under the same Windows account use this directory. No personal layouts are bundled with the program.

- `profiles.json` lists the registered setups. Each record has a unique positive Id and a File stem. Keep both stable when editing a display Name. Protocol 0 is local and 2 is RDP. Count is the display count. The first matching rule wins.
- The matching JSON snapshot contains private icon names and coordinates. One previous version is kept as a .bak file after replacement. Exit IconHarbor before restoring a backup or editing settings.
- Advanced rules may use Models to match primary monitor identifiers, FirstCapture to record an initial layout and SettleSeconds to set a delay. Omitting Topology broadens a rule to any matching session, count and optional model. Keep exact matches unless you need that behavior.
- Optional private migration files support a pre-install backup and a single-screen grid fallback. Logs and backups remain on the PC.

To remove IconHarbor, uncheck **Start at Sign-in**, choose **Exit** and remove the executable. Keep the profiles directory for a future installation.

## Artwork

The icon is a panel of preset pads in the style of hardware samplers. Each pad stands for a saved display setup, and the orange pad is the one in use. It has 11 sizes from 16 to 256 pixels. Sizes up to 24 pixels use a simpler 2×2 panel. To regenerate the artwork, compile `assets/DrawIcon.cs` with the .NET Framework C# compiler and run the resulting program from the assets directory. Run the build script again to embed the updated icons.
