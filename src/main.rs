#![windows_subsystem = "windows"]

mod activity;
mod app;
mod filter;
mod format;
mod gfx;
mod rdns;
mod ring;
mod telemetry;
mod theme;
mod win32;

use std::ptr::{null, null_mut};

use app::{wnd_proc, LaunchConfig, ViewTab};
use gfx::GdiPlusGuard;
use win32::{
    enable_per_monitor_dpi, get_system_dpi, to_wide, CreateWindowExW, DispatchMessageW,
    GetMessageW, GetModuleHandleW, GetSystemMetrics, LoadCursorW, LoadIconW, RegisterClassExW,
    ShowWindow, TranslateMessage, UpdateWindow, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

fn parse_launch_args() -> LaunchConfig {
    let mut cfg = LaunchConfig::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tab" | "-t" => {
                if let Some(val) = args.next() {
                    if let Some(tab) = ViewTab::from_str_opt(&val) {
                        cfg.initial_tab = tab;
                    }
                }
            }
            "--search" | "-s" => {
                if let Some(val) = args.next() {
                    cfg.initial_search = Some(val);
                }
            }
            "--screenshot" => {
                if let Some(val) = args.next() {
                    cfg.screenshot_path = Some(val);
                }
            }
            "--redact" => {
                cfg.redact = true;
            }
            "--export" | "-o" => {
                if let Some(val) = args.next() {
                    cfg.export_path = Some(val);
                }
            }
            _ => {}
        }
    }
    cfg
}

fn main() {
    let cfg = parse_launch_args();

    // Headless CLI telemetry snapshot mode (`PortPulse.exe --export out.json [--redact]`)
    if let Some(ref out_path) = cfg.export_path {
        let mut collector = telemetry::TelemetryCollector::new();
        std::thread::sleep(std::time::Duration::from_millis(140));
        let mut snap = collector.collect();
        if cfg.redact {
            snap.redact_pii();
        }
        if snap.export_report(out_path).is_err() {
            std::process::exit(1);
        }
        return;
    }

    enable_per_monitor_dpi();

    let _gdip = match GdiPlusGuard::init() {
        Some(g) => g,
        None => return,
    };

    let hinstance = unsafe { GetModuleHandleW(null()) };
    let class_name = to_wide("PortPulseMainWindowClass");
    let title = to_wide("PortPulse");

    let app_icon = unsafe { LoadIconW(hinstance, 1 as *const u16) };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: app_icon,
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: app_icon,
    };

    if unsafe { RegisterClassExW(&wc) } == 0 {
        return;
    }

    let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(1024);
    let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(700);
    let dpi_hint = get_system_dpi() as f32 / 96.0;
    let win_w = ((1360.0 * dpi_hint).round() as i32).min((scr_w as f32 * 0.92) as i32);
    let win_h = ((860.0 * dpi_hint).round() as i32).min((scr_h as f32 * 0.90) as i32);
    let pos_x = ((scr_w - win_w) / 2).max(0);
    let pos_y = ((scr_h - win_h) / 2).max(0);

    let cfg_ptr = Box::into_raw(Box::new(cfg)) as *mut std::ffi::c_void;
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE,
            pos_x,
            pos_y,
            win_w,
            win_h,
            null_mut(),
            null_mut(),
            hinstance,
            cfg_ptr,
        )
    };

    if hwnd.is_null() {
        return;
    }

    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use format::{
        format_bytes, format_link_speed, format_mac, format_rate, mib_port_to_u16,
        well_known_service,
    };
    use ring::RingHistory;
    use telemetry::TelemetryCollector;
    use win32::{KillError, KillTarget};

    #[test]
    fn test_ring_history_wraparound() {
        let mut r: RingHistory<4> = RingHistory::new();
        for v in [10.0, 20.0, 30.0, 40.0, 50.0, 60.0] {
            r.push(v);
        }
        assert_eq!(r.len(), 4);
        assert_eq!(r.max_val(), 60.0);
        let mut out = Vec::new();
        r.copy_chronological(&mut out);
        assert_eq!(out, vec![30.0, 40.0, 50.0, 60.0]);
    }

    #[test]
    fn test_network_formatters_and_ports() {
        assert_eq!(mib_port_to_u16(0x5000), 80); // 80 in network byte order (0x0050 -> LE u16 0x5000)
        assert_eq!(mib_port_to_u16(0xBB01), 443); // 0x01BB
        assert_eq!(format_mac(&[0x00, 0x1A, 0x2B, 0x3C, 0x4D, 0x5E]), "00:1A:2B:3C:4D:5E");
        assert_eq!(format_rate(0.0), "0 B/s");
        assert_eq!(format_rate(2048.0), "2.0 KB/s");
        assert_eq!(format_rate(5.0 * 1024.0 * 1024.0), "5.00 MB/s");
        assert_eq!(format_link_speed(1_000_000_000), "1 Gbps");
        assert_eq!(format_link_speed(10_000_000_000), "10 Gbps");
        assert_eq!(format_bytes(1024 * 1024 * 256), "256 MB");
        assert_eq!(well_known_service(443), Some("HTTPS"));
        assert_eq!(well_known_service(3389), Some("RDP"));
        assert_eq!(well_known_service(5432), Some("Postgres"));
    }

    #[test]
    fn test_win32_struct_sizes_x64() {
        assert_eq!(std::mem::size_of::<win32::MIB_TCPROW_OWNER_PID>(), 24);
        assert_eq!(std::mem::size_of::<win32::MIB_TCP6ROW_OWNER_PID>(), 56);
        assert_eq!(std::mem::size_of::<win32::MIB_UDPROW_OWNER_PID>(), 12);
        assert_eq!(std::mem::size_of::<win32::MIB_UDP6ROW_OWNER_PID>(), 28);
        assert_eq!(std::mem::size_of::<win32::MIB_IF_ROW2>(), 1352);
        assert_eq!(std::mem::offset_of!(win32::MIB_IF_ROW2, Description), 542);
        assert_eq!(std::mem::offset_of!(win32::MIB_IF_ROW2, OperStatus), 1156);
        assert_eq!(std::mem::offset_of!(win32::MIB_IF_ROW2, OutOctets), 1280);
        assert_eq!(std::mem::offset_of!(win32::MIB_IF_TABLE2, Table), 8);
        assert_eq!(std::mem::size_of::<win32::MEMORYSTATUSEX>(), 64);
        assert_eq!(std::mem::size_of::<win32::PROCESS_MEMORY_COUNTERS>(), 72);
    }

    #[test]
    fn test_kill_target_checks_identity() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let start = TelemetryCollector::new()
            .collect()
            .processes
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.start_time)
            .unwrap();
        assert_ne!(start, 0);

        // Same PID, different start time: somebody else's process now
        assert_eq!(KillTarget::open(pid, start + 1).err(), Some(KillError::Gone));
        assert_eq!(KillTarget::open(4, 0).err(), Some(KillError::Critical));
        assert!(child.try_wait().unwrap().is_none());

        assert!(KillTarget::open(pid, start).ok().unwrap().terminate());
        child.wait().unwrap();
    }

    #[test]
    fn test_live_win32_telemetry_collection() {
        let mut collector = TelemetryCollector::new();
        std::thread::sleep(std::time::Duration::from_millis(80));
        let snap = collector.collect();
        assert!(snap.mem_total_bytes > 512 * 1024 * 1024);
        assert!(snap.mem_pct > 0.0 && snap.mem_pct <= 100.0);
        assert!(snap.cpu_pct >= 0.0 && snap.cpu_pct <= 100.0);
        assert!(!snap.processes.is_empty(), "should enumerate live Windows processes");
        assert!(!snap.sockets.is_empty(), "should enumerate live TCP/UDP sockets");
        assert!(!snap.interfaces.is_empty(), "should enumerate live network adapters");
    }

    #[test]
    fn test_headless_json_and_csv_export() {
        let mut collector = TelemetryCollector::new();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let mut snap = collector.collect();
        snap.redact_pii();

        let tmp = std::env::temp_dir();
        let json_path = tmp.join(format!("portpulse_test_{}.json", std::process::id()));
        let csv_path = tmp.join(format!("portpulse_test_{}.csv", std::process::id()));

        snap.export_report(json_path.to_str().unwrap()).unwrap();
        snap.export_report(csv_path.to_str().unwrap()).unwrap();

        let json_body = std::fs::read_to_string(&json_path).unwrap();
        assert!(json_body.contains("\"sockets\": ["));
        assert!(json_body.contains("\"interfaces\": ["));
        assert!(json_body.contains("\"activity\": ["));

        let csv_body = std::fs::read_to_string(&csv_path).unwrap();
        assert!(csv_body.starts_with("\u{FEFF}Protocol,LocalAddress,LocalPort"));

        let _ = std::fs::remove_file(&json_path);
        let _ = std::fs::remove_file(&csv_path);
    }
}
