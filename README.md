# PortPulse

**Real-time native Windows network port, socket, interface, and process telemetry command center written in pure Rust — zero external crate dependencies, ~518 KB standalone `.exe`.**

![Windows x64](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0284c7?style=flat-square)
![Pure Rust](https://img.shields.io/badge/Rust-Zero%20Crates-f97316?style=flat-square)
![Binary Size](https://img.shields.io/badge/Release%20Binary-~518%20KB-10b981?style=flat-square)
![License](https://img.shields.io/badge/License-MIT-6366f1?style=flat-square)

![PortPulse Overview Telemetry](docs/screenshots/overview.png)

## Why PortPulse?

PortPulse is built directly on Win32, IP Helper (`iphlpapi.dll`), PSAPI, GDI+, and DWM using only the Rust standard library (`std`) — no Electron, no WebView, no third-party crates, and no external runtime DLLs. Launch a single portable binary to inspect every listening port, active TCP/UDP socket, network adapter, and process resource profile in real time.

## Screenshots

### Ports & Sockets Explorer + Endpoint Inspector
Live IPv4 & IPv6 TCP/UDP socket table (`GetExtendedTcpTable` / `GetExtendedUdpTable`) with automatic well-known service badges (`SSH`, `HTTP`, `HTTPS`, `RDP`, `SMB`, `MySQL`, `Postgres`, `Redis`, `Vite`, `Ollama`, etc.), quick filter pills (`All`, `Listening`, `Established`, `TCP`, `UDP`, `External`), and an interactive **Endpoint Inspector** with one-click PID filtering, Explorer reveal, clipboard copy, and process termination.

![PortPulse Ports and Sockets Explorer](docs/screenshots/sockets.png)

### Live Process Monitor
Sortable per-process CPU %, Working Set memory bars, open socket badges, thread counts, and resolved executable paths (`CreateToolhelp32Snapshot`, `GetProcessTimes`, `GetProcessMemoryInfo`, `QueryFullProcessImageNameW`).

![PortPulse Live Process Monitor](docs/screenshots/processes.png)

### Network Interfaces & Listening Services Quick Deck
Per-adapter throughput telemetry (`GetIfTable` — Ethernet, Wi-Fi, Tunnel, Loopback, link speed, MAC address, live RX/TX rates, cumulative byte totals, and error counts) paired with a clickable **Listening Services Quick Deck** to jump straight to localhost web servers or inspect owning sockets.

![PortPulse Interfaces and Quick Deck](docs/screenshots/interfaces.png)

---

## Architecture & Highlights

| Layer | Implementation |
|---|---|
| **Socket & Network Engine** | Direct FFI to `GetExtendedTcpTable`, `GetExtendedUdpTable`, and `GetIfTable` across both `AF_INET` and `AF_INET6` with zero subprocess spawning (`netstat`/`PowerShell` never invoked). |
| **System & Process Telemetry** | Lock-free background sampling thread reading `GetSystemTimes`, `GlobalMemoryStatusEx`, `CreateToolhelp32Snapshot`, `GetProcessTimes`, and `GetProcessMemoryInfo` into fixed-capacity `RingHistory<90>` circular buffers. |
| **Native Windows 11 UI** | Anodized neutral graphite & Signal Amber hardware console design (`#121214` + `#E59400`), asymmetric Overview (4 clean numeric stat tiles above a 68%-wide dual-series throughput oscilloscope + 32% clickable socket breakdown), DWM dark titlebar & rounded corners, Per-Monitor V2 HiDPI scaling, and double-buffered anti-aliased GDI+ rendering. |
| **Analyst Workflow** | Live search (`Ctrl+F`), Pause/Resume (`Space`), configurable cadence (`0.5s` / `1.0s` / `2.0s`), right-click context actions, privacy-safe `--redact` mode (masks user profile paths, MACs, and public peer IPs), and CSV/JSON snapshot export. |

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `1` – `4` | Switch between **Overview**, **Ports & Sockets**, **Processes**, and **Interfaces** |
| `Space` | Pause / Resume live telemetry sampling |
| `Ctrl+F` | Focus live search filter (port, IP, service, PID, or process name) |
| `F5` | Force immediate telemetry sample |
| `Esc` | Clear active search and socket filter |

## Command-Line Options

```powershell
PortPulse.exe [--tab overview|sockets|processes|interfaces] [--search <query>] [--redact]
```

## Build from Source

Requires Rust (`stable-x86_64-pc-windows-gnu` with MinGW64, or `msvc`) on Windows:

```powershell
git clone https://github.com/AiBilouz/PortPulse.git
cd PortPulse

# Run unit & live Win32 integration tests
cargo test

# Build optimized standalone binary (LTO + stripped)
cargo build --release
```

The portable executable is emitted at `target\release\PortPulse.exe`.

## License

Released under the [MIT License](LICENSE).
