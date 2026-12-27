# VictusControl

Lightweight, safe, native Rust power & display utility for **HP Victus / Omen** (and compatible Windows 11 laptops).

- **Single ~320 KB native executable** — no WebView2, no Electron, no .NET runtime, no background services.
- **~0.5–2 MB RAM & 0.00% idle CPU** when minimized to tray (true zero polling).
- **Safe by design**: zero manual 100% fan commands (`0x27` never called), zero raw EC writes (avoids known HP Victus EC freeze bugs), hard **80% ceiling** on custom fan curves, automatic BIOS Auto handoff on exit / suspend / `≥ 93 °C`, zero `PawnIO` requirement, zero WMI polling storms.
- **Zero dGPU wakeups**: checks `DEVPKEY_Device_PowerData` before loading `nvml.dll`, so a sleeping RTX dGPU stays in `D3`.
- **Universal hardware detection**: dynamically reads model, motherboard, BIOS, CPU, dGPU, iGPU, RAM, battery state, and monitor refresh rates at runtime.

---

## Features

- **3 instant power profiles** (via locale-independent `powrprof.dll` GUIDs):
  - **Quiet / Silence**: Balanced plan, CPU max `99%`, boost disabled (`PERFBOOSTMODE=0`). Eliminates idle micro-boost spikes.
  - **Balanced / Équilibré**: Balanced plan, CPU max `100%`, efficient boost (`PERFBOOSTMODE=3`).
  - **Perf Max**: High Performance plan (`SCHEME_MIN`), CPU max `100%`, aggressive boost (`PERFBOOSTMODE=2`). Falls back cleanly on Modern Standby builds if needed.
- **Display refresh rate switcher** (`EnumDisplaySettingsW` / `ChangeDisplaySettingsW`): instant switching across supported rates at your current resolution (e.g. `60 Hz` / `144 Hz`).
- **Event-driven AC / battery automation** (`WM_POWERBROADCAST`, zero polling): optional automatic mode & refresh rate switching when unplugging/plugging in.
- **Live minimal telemetry** (paused completely when hidden to tray): CPU `%` & effective boost `MHz`, RAM usage, AC/battery %, and NVIDIA dGPU `°C / W / %` (only when already in `D0`, otherwise `Sleeping (D3)`).
- **Bilingual UI (FR / EN)** with automatic Windows locale detection and manual switcher.
- **Optional elevated HP WMI fan & thermal control** (`asInvoker` manifest — zero forced UAC on boot):
  - Read-only fan RPM (`0x2D` / `0x11`) & ACPI CPU temperature when elevated.
  - BIOS thermal policy switcher (`Cool` / `Auto` / `Perf`, `0x1A`).
  - Interactive 5-point custom fan curve with step-down hysteresis, **hard 80% cap**, and emergency BIOS Auto handoff at `≥ 93 °C`.
- **On-demand GitHub update checker** via native WinHTTP (zero background polling).
- **Global hotkey** `Ctrl+Alt+V` (optional, silently ignores conflicts).
- **Startup toggle** via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

## CLI

```powershell
VictusControl.exe --mode quiet|balanced|perf
VictusControl.exe --refresh 60|144
VictusControl.exe --tab control|fans|system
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

## Build from source

Requires Rust (MSVC toolchain on Windows):

```powershell
cargo test
cargo build --release
```

Output: `target\release\VictusControl.exe`.

---

## Présentation (FR)

**VictusControl** est un utilitaire natif Rust ultra-léger (~320 Ko, ~0,5–2 Mo RAM et 0 % CPU en zone de notification) conçu pour les PC portables **HP Victus / Omen** (et compatibles Windows 11).

- **Sûr** : aucune commande ventilateur 100 %, aucune écriture EC brute (protège contre les gels EC connus sur Victus), aucun pilote `PawnIO`, aucun réveil du GPU dédié en veille (`D3`).
- **3 modes instantanés** : **Silence** (boost coupé, 99 % max), **Équilibré** (boost efficace, 100 %), **Perf Max** (Haute performance, boost agressif).
- **Fréquence d'écran** : bascule instantanée entre les taux supportés (ex. `60 Hz` / `144 Hz`), avec option auto secteur / batterie.
- **Interface sobre FR / EN** (détection automatique) + raccourci global `Ctrl+Alt+V` + CLI complet (`--mode`, `--refresh`, `--status --json`, `--info --json`).

## License

MIT — see [LICENSE](LICENSE).
