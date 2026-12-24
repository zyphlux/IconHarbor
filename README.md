# IconHarbor

IconHarbor is a Windows tray utility for a specific three-layout workstation. It uses the Explorer folder view to save and restore desktop icon coordinates. The interface is in English.

## Build and run

Run `.\build.ps1` in PowerShell on Windows 11 with the 64-bit .NET Framework compiler. It builds the tray executable and runs the routing, stability and batch-size tests. Copy IconHarbor.exe into a writable folder such as `%LOCALAPPDATA%\IconHarbor`. Run it there. For sign-in startup, put one shortcut to that executable in `shell:startup`. Exit any earlier version before replacing it.

## Layouts

- Dual displays use a 3840 x 2160 Samsung SAM77-series primary and a 1600 x 2560 RTK0000 portrait display on the left.
- Remote Desktop uses a single Windows RDP display. Screen mirroring can still appear local.
- Simulator uses a single local Odyssey G85SB (SAM72F2 or SAM7231).
- Unrecognized configurations are ignored, including a temporary loss of the left display.

The hardware checks in Mode and Detect, the legacy grid conversion and the minimum of 40 identifiable items are installation-specific. Adapt these before using on other hardware. Turn off Explorer auto-arrange. Repeated names after stripping shortcut extensions are excluded.

## Saving changes

With no private migration data, the first stable visit to each supported setup captures its current layout. Check the result before relying on it. On subsequent visits, allow about 10 seconds for restoration or 20 seconds for the simulator before rearranging icons.

During normal operation, three identical samples six seconds apart save changes after about 12 to 18 seconds. Moving, adding or removing more than 12 items in any one category, or overlapping icons, blocks automatic saving. Right-click the tray icon and select **Save Layout Now** for an intentional large rearrangement or before switching displays immediately. A small Windows rearrangement can still be learned. **Restore Layout** reverts unsaved changes. Pause suspends both saving and restoration until resumed or restarted.

## Local data and recovery

Dual.json, Remote.json and Simulator.json live beside the executable. They contain private item names and coordinates. Each file has one previous .bak after an update. Exit the app before copying a backup over the corresponding JSON. Changed work areas or grid sizes may require a manual save. A legacy positions.json can seed a missing layout and provide a fallback for resized RDP sessions. Optional Before.json enables restoring the original dual-screen installation snapshot. Neither file is required for a fresh installation. Do not publish these files or logs.

To stop automatic startup, remove the IconHarbor shortcut from the Startup folder and choose **Exit**. Keep the profile files if you want to reinstall.
