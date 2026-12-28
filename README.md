# VictusControl

Lightweight, safe, native Rust power, display & fan utility for **HP Victus / Omen** (and compatible Windows 11 laptops).

- **Single native executable** — no WebView2, no Electron, no .NET runtime, no background services.
- **~0.5–2 MB RAM & 0.00% idle CPU** when minimized to tray (true zero polling).
- **Safe by design**: zero manual 100% fan commands (`0x27` never called), zero raw EC writes (avoids known HP Victus EC freeze bugs), hard **80% ceiling** on custom fan curves, **45 s firmware keep-alive**, automatic BIOS Auto handoff on exit / suspend / `≥ 93 °C`, zero `PawnIO` requirement, zero WMI polling storms.
- **Zero dGPU wakeups**: checks `DEVPKEY_Device_PowerData` before loading `nvml.dll`, so a sleeping RTX dGPU stays in `D3`.
- **Universal hardware detection**: dynamically reads model, motherboard, BIOS, CPU, dGPU, iGPU, RAM, battery state, and monitor refresh rates at runtime.

---

## Features

- **3 instant power profiles** (via locale-independent `powrprof.dll` GUIDs + live Windows 11 `Mode d'alimentation` overlay sync):
  - **Quiet / Silence**: Balanced plan, CPU max `99%`, boost disabled (`PERFBOOSTMODE=0`), overlay *Best power efficiency*.
  - **Balanced / Équilibré**: Balanced plan, CPU max `100%`, efficient boost (`PERFBOOSTMODE=3`), overlay *Balanced*.
  - **Perf Max**: Balanced plan, CPU max `100%`, aggressive boost (`PERFBOOSTMODE=2`), overlay *Best performance* (keeps Windows 11 Settings live & synchronized).
- **Display refresh rate switcher** (`EnumDisplaySettingsW` / `ChangeDisplaySettingsW`): instant switching across supported rates at your current resolution.
- **Dedicated OMEN / Victus key remapping** (`WH_KEYBOARD_LL` on the GUI thread, zero extra threads): `Off | App | Mode | Hz`.
- **Per-app / game profiles** (lightweight `CreateToolhelp32Snapshot` every 5 s, active only when profiles are configured): automatically switches power mode & refresh rate on launch and restores previous state on exit.
- **Embedded native multi-size icon** (16/32/48 px monochrome graphite generated at build time, zero external assets).
- **Optional elevated HP WMI fan & thermal control** (`asInvoker` manifest — zero forced UAC on boot):
  - Verified on **HP Victus 16-s0xxx (`8BD4`, BIOS `F.31`)** — see [`boards.json`](boards.json).
  - Read-only fan RPM (`0x2D` / `0x11`), full `0x2F` fan table parsing (real min/max RPM & dB tooltips), and ACPI CPU temperature when elevated.
  - BIOS thermal policy switcher (`Cool` / `Auto` / `Perf`, `0x1A`).
  - Interactive 5-point custom fan curve with step-down hysteresis, **hard 80% cap**, 45 s keep-alive, and emergency BIOS Auto handoff at `≥ 93 °C`.
- **Note on laptop GPU voltage / power limit**: On HP Victus RTX 40-series laptops, mobile VBIOS locks `nvmlDeviceSetPowerManagementLimit` and Ryzen non-HX CPUs lock undervolting; VictusControl exposes honest read-only telemetry and safe optional `RyzenAdj` wattage presets instead.
- **On-demand dGPU wake diagnostics**: inspect which processes currently hold your NVIDIA dGPU awake (checks `D3` first — never wakes a sleeping GPU!).
- **Optional external AMD `RyzenAdj` APU limits**: opt-in, clamped `10–75 W` (`Silence 15/20/18 W`, `Balanced 35/45/40 W`, `PerfMax 54/65/54 W`). No unsigned drivers bundled.
- **Opt-in elevated autostart** via Task Scheduler (`ONLOGON /RL HIGHEST`), mutually exclusive with standard HKCU Run autostart.
- **On-demand GitHub update checker** via native WinHTTP (zero background polling).
- **Global hotkey** `Ctrl+Alt+V` (optional, conflict-safe) + **FR / EN** bilingual UI.

## CLI

```powershell
VictusControl.exe --mode quiet|balanced|perf
VictusControl.exe --refresh 60|144
VictusControl.exe --omen-key off|toggle|mode|hz
VictusControl.exe --tab control|fans|system
VictusControl.exe --probe-wmi [--json]
VictusControl.exe --profile list [--json]
VictusControl.exe --profile add "Cyberpunk" Cyberpunk2077.exe perf 144
VictusControl.exe --profile remove Cyberpunk2077.exe
VictusControl.exe --profile clear
VictusControl.exe --gpu-procs [--json]
VictusControl.exe --ryzen-status [--json]
VictusControl.exe --fan-status [--json]
VictusControl.exe --fan-policy cool|auto|perf
VictusControl.exe --fan-curve on|off
VictusControl.exe --check-update [--json]
VictusControl.exe --status [--json]
VictusControl.exe --info [--json]
VictusControl.exe --autostart on|off
VictusControl.exe --lang auto|fr|en
VictusControl.exe --minimized
VictusControl.exe --version
```

## Install

- **Installer (recommended)**: download `VictusControl-Setup-v1.0.0-x64.exe` from [Releases](https://github.com/iampaulc/victus-control/releases/latest) (per-user by default, no forced UAC, Start Menu shortcut, optional Desktop shortcut & autostart, clean uninstaller).
  - Silent install: `VictusControl-Setup-v1.0.0-x64.exe /VERYSILENT /NORESTART`
  - All-users install: `VictusControl-Setup-v1.0.0-x64.exe /ALLUSERS`
- **Portable**: download `VictusControl-v1.0.0-x64.exe` and run it directly.

## Build & CI

Requires Rust (MSVC toolchain on Windows):

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```

Output: `target\release\VictusControl.exe`.

---

## Présentation (FR)

**VictusControl** est un utilitaire natif Rust ultra-léger (~0,5–2 Mo RAM et 0 % CPU en zone de notification) conçu pour les PC portables **HP Victus / Omen** (et compatibles Windows 11).

- **Sûr** : aucune commande ventilateur 100 % (`0x27`), aucune écriture EC brute, plafond strict **80 %** avec keep-alive 45 s et retour auto BIOS à la fermeture / en veille / à `≥ 93 °C`, aucun pilote `PawnIO`, aucun réveil du GPU dédié en veille (`D3`).
- **Complet & sobre** : modes `Silence` / `Équilibré` / `Perf Max`, fréquence d'écran (`60 / 144 Hz`), remappage touche **OMEN**, diagnostic **« Qui réveille le GPU ? »**, diagnostic `--probe-wmi`, support optionnel `RyzenAdj`, autostart admin opt-in, FR/EN, vérificateur de mises à jour WinHTTP.

## License

MIT — see [LICENSE](LICENSE).
