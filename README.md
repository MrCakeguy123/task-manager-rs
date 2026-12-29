# Task Manager RS

A task manager for Windows 11, written in Rust. It looks and works like the one in Windows and adds
what that one leaves out: temperatures, fans, real CPU speeds, and separate figures for reading and
writing.

![Processes](docs/processes.png)

| Performance | Sensors |
| --- | --- |
| ![Performance](docs/performance.png) | ![Sensors](docs/sensors.png) |

| Battery | Small view |
| --- | --- |
| ![Battery](docs/battery.png) | ![Small view](docs/small-view.png) |

## Compared with the Windows Task Manager

- **CPU speed** is the real clock, separately for P-cores and E-cores. On some Windows 11 builds the
  original shows only the base clock.
- **Temperatures** of the CPU, graphics cards, drives and mainboard. The Sensors page keeps the lowest
  and highest values.
- **Fans, power and voltages**, read only. The app never changes a fan's speed.
- **Disk read and write** have separate columns and graph lines, per app and per drive.
- **Send and receive** rates per app.
- **Battery** page for laptops: charge, power, time left, health and charge cycles.
- **Small view** above other windows and borderless games, with load and temperatures.
- **Alerts** when a CPU, graphics card or drive stays too hot, or a fan stops.
- **Sensors can be renamed** and hidden.
- **App history** keeps graphs and app totals for 30 days while the app runs.
- **Suspend and resume**, priorities, processor affinity and memory dumps from the context menu.

## Install

Needs Windows 11 (x64).

1. Download `TaskManagerRS-…-setup.exe` from [Releases](../../releases/latest) and open it. Windows may show
   "Windows protected your PC", because the program is not signed. Choose "More info", then "Run anyway".
2. Setup offers two extras, which can also be switched later on the Settings page:
   - **Ctrl+Shift+Esc** opens this app in place of the Windows Task Manager.
   - **CPU and motherboard sensors** turns on CPU temperature, power, fans, SATA drive temperatures, send
     and receive rates per app, and the startup impact.

The app looks for a new version once a day and installs it when you choose **Update**. To remove it, use
Settings > Apps in Windows; that also restores Ctrl+Shift+Esc.

There is a portable version too: extract `TaskManagerRS-…-portable.zip` to a folder that can stay there and
open `TaskManager.exe`. It tells you about new versions, but you replace the files yourself.

## Administrator rights

The app runs without them. Setup and the two switches ask for them, and both switches use the copy in
`C:\Program Files\Task Manager RS`, because a program that runs with administrator rights must not be
replaceable by others.

- The sensor helper starts with the app through a scheduled task and ends with it. It only sends
  readings and accepts no commands.
- CPU and mainboard sensors use the signed [PawnIO](https://pawnio.eu) driver. It is installed if it is
  missing.

Turning a switch off removes what it installed. PawnIO has its own entry under Settings > Apps, because
other programs may use it.

`TaskManager.exe --original` opens the Windows Task Manager while Ctrl+Shift+Esc opens this one.

If Ctrl+Shift+Esc ever stops working, delete the value `Debugger` in
`HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe`, or run
`taskmgr-helper.exe replace off` as administrator.

## Keys

| | |
| --- | --- |
| Ctrl+F | Search |
| Ctrl+Tab, Ctrl+1 to Ctrl+9 | Switch pages |
| Del | End the selected task |
| Alt+N | Run new task |
| F5 | Update now |
| Ctrl+C | Copy the selected rows, or the figures on the Performance page |

Right-click a row for its actions and a column title to choose columns. Column titles can be dragged and
resized; a double click on an edge restores the width.

## Hardware

| | |
| --- | --- |
| CPU sensors | Intel Core, AMD Ryzen |
| NPU | Load and memory |
| Graphics | Load for every card, temperature where the driver reports it, power and clocks for NVIDIA |
| Mainboard | ITE monitoring chips; Nuvoton is built in but not tested yet. The names of the readings are matched to Gigabyte boards with an IT8689E; other boards show numbered ones, which you can rename |
| Drives | NVMe, and SATA with the sensors turned on |

On laptops with two graphics chips, a sleeping NVIDIA chip is left alone, so watching it does not cost
battery.

Settings and history are in `%LOCALAPPDATA%\taskmgr-rs`. The only thing the app asks the internet for is the
newest version number, once a day from GitHub, and the setup when you choose to update. The daily question can
be turned off on the Settings page.

## Building

Needs the Rust MSVC toolchain. `Build.bat` builds into `dist`, makes the setup in `out` and updates the
installed copy. The first time it downloads the PawnIO setup and Inno Setup from their official releases.

| Crate | |
| --- | --- |
| `crates/core` | Readings, process actions, history |
| `crates/app` | The interface (Win32, Direct2D, DirectWrite) |
| `crates/helper` | Elevated helper |
| `installer` | Setup script for Inno Setup |
| `crates/probe` | Prints every reading: `cargo run -p taskmgr-probe -- all` |

`cargo test --workspace` runs the tests. The interface can be drawn to a file without a window:

```powershell
dist\TaskManager.exe --snapshot out.png --page performance --size 1200x760 --demo --warm 60
```

## License

Copyright (C) 2026 MrCakeguy123

GNU General Public License, version 3, see [LICENSE](LICENSE). You may use, change and pass on the program;
versions you pass on must stay under the same license and come with their source code. There is no warranty.

PawnIO and its modules have their own licenses, see
[THIRD-PARTY.md](THIRD-PARTY.md). The app shows the icon of the Task Manager in the Windows it runs on
and does not contain a copy. This project is not affiliated with Microsoft.
