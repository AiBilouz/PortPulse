# PortPulse

**Shows which programs are using the network on a Windows PC: open ports, connections, adapters and processes, refreshed live. One small `.exe`, written in Rust without external crates.**

![Windows x64](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0284c7?style=flat-square)
![Pure Rust](https://img.shields.io/badge/Rust-Zero%20Crates-f97316?style=flat-square)
![Binary Size](https://img.shields.io/badge/Release%20Binary-under%201%20MB-10b981?style=flat-square)
![License](https://img.shields.io/badge/License-MIT-6366f1?style=flat-square)

![PortPulse Overview Telemetry](docs/screenshots/overview.png)

## Why PortPulse?

PortPulse uses Win32, IP Helper, PSAPI, GDI+ and DWM directly, with nothing but the Rust standard library. There is no installer, no runtime to download and no WebView.

## Screenshots

### Ports & Sockets Explorer + Endpoint Inspector + Reverse DNS
Live IPv4 & IPv6 TCP/UDP socket table (`GetExtendedTcpTable` / `GetExtendedUdpTable`) with automatic well-known service badges (`SSH`, `HTTP`, `HTTPS`, `RDP`, `SMB`, `MySQL`, `Postgres`, `Redis`, `Vite`, `Ollama`, etc.), quick filter pills (`All`, `Listening`, `Established`, `TCP`, `UDP`, `External`), and an interactive **Endpoint Inspector** featuring asynchronous native Winsock2 Reverse DNS (`getnameinfo`), process filtering, executable reveal, clipboard copy, and PID-verified process termination.

"External" means the other end is a different machine, on your network or on the internet.

![PortPulse Ports and Sockets Explorer](docs/screenshots/sockets.png)

### Live Process Monitor
Sortable per-process CPU %, Working Set memory bars, open socket badges, thread counts, and resolved executable paths (`CreateToolhelp32Snapshot`, `GetProcessTimes`, `GetProcessMemoryInfo`, `QueryFullProcessImageNameW`).

![PortPulse Live Process Monitor](docs/screenshots/processes.png)

### Network Interfaces & Listening Services
Per-adapter throughput telemetry (`GetIfTable2` — Ethernet, Wi-Fi, Tunnel, Loopback, link speed, MAC address, live RX/TX rates, 64-bit byte totals, and error counts), and tiles for the listening services that open local web servers in the browser or show the owning sockets.

![PortPulse Interfaces and Quick Deck](docs/screenshots/interfaces.png)

### Live Socket Activity Feed
Diffs consecutive telemetry snapshots in real time to log every `LISTEN OPEN`, `LISTEN CLOSED`, `CONNECTED`, and `CLOSED` socket transition (rolling 500-event buffer, ignoring `TIME_WAIT` churn). Filter by `All`, `Listening`, `External`, `Opened`, or `Closed`, search with `pid:` / `port:`, inspect any transition with Reverse DNS, double-click to jump straight to that process's live sockets, or export the feed to CSV/JSON.

![PortPulse Live Activity Feed](docs/screenshots/activity.png)

---

## How it works

| Layer | Implementation |
|---|---|
| **Socket & Network Engine** | `GetExtendedTcpTable`, `GetExtendedUdpTable`, `GetIfTable2`, and `ws2_32.dll` `getnameinfo` (asynchronous cached Reverse DNS), for IPv4 and IPv6. No `netstat` or PowerShell is started. Total throughput counts physical adapters only, so VPN traffic is not counted twice. |
| **Live Activity Diff Engine** | Compares consecutive snapshots to record `LISTEN OPEN`, `LISTEN CLOSED`, `CONNECTED`, and `CLOSED` transitions with local timestamps in a rolling 500-event feed. |
| **System & Process Telemetry** | A background thread reads `GetSystemTimes`, `GlobalMemoryStatusEx`, `CreateToolhelp32Snapshot`, `GetProcessTimes`, and `GetProcessMemoryInfo` and keeps the last 90 samples. |
| **Window** | Dark theme with a matching title bar, Per-Monitor V2 HiDPI scaling, double-buffered GDI+ drawing, and an icon and manifest generated in `build.rs`. |
| **Ending a process** | The process is opened, and its start time checked, before you are asked to confirm, so a reused PID can never hit another program. Processes Windows cannot run without are refused. |

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `1` – `5` | Switch between **Overview**, **Ports & Sockets**, **Processes**, **Interfaces**, and **Activity** |
| `Space` | Pause / Resume live telemetry sampling |
| `Ctrl+F` | Focus live search filter (port, IP, service, PID, or process name) |
| `F5` | Sample now, also while paused |
| `Esc` | Clear active search and socket filter |

## Search

Type part of a port, address, service, state or process name. For an exact match use `pid:4024` or `port:443`; clicking a process or port fills these in.

## Command-Line Options

```powershell
PortPulse.exe [--tab overview|sockets|processes|interfaces|activity] [--search <query>] [--export <file.json|file.csv>] [--redact]
```

- `--export <file>` runs headless without opening a window, samples live telemetry, writes a JSON (sockets, interfaces, counters) or CSV snapshot, and exits.
- `--redact` masks user names in paths, MAC addresses, public IPv4/IPv6 addresses, and external Reverse DNS hostnames, on screen and in exports. Process names stay visible.

## Build from Source

Requires Rust (`stable-x86_64-pc-windows-gnu` with MinGW64, or `msvc`) on Windows:

```powershell
git clone https://github.com/AiBilouz/PortPulse.git
cd PortPulse

# Run the tests
cargo test

# Build the release binary
cargo build --release
```

The executable is written to `target\release\PortPulse.exe`.

## License

Released under the [MIT License](LICENSE).
