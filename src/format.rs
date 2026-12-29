/// Formatting utilities for network rates, memory sizes, IP addresses, service ports, and exports.

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    if bytes < 1024 {
        return format!("{} B", bytes);
    }
    let b = bytes as f64;
    if b < MB {
        let v = b / KB;
        if v >= 100.0 {
            format!("{:.0} KB", v)
        } else {
            format!("{:.1} KB", v)
        }
    } else if b < GB {
        let v = b / MB;
        if v >= 100.0 {
            format!("{:.0} MB", v)
        } else {
            format!("{:.1} MB", v)
        }
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

pub fn format_rate(bytes_per_sec: f64) -> String {
    if bytes_per_sec < 1.0 {
        return String::from("0 B/s");
    }
    if bytes_per_sec < 1024.0 {
        format!("{:.0} B/s", bytes_per_sec)
    } else if bytes_per_sec < 1024.0 * 1024.0 {
        let kb = bytes_per_sec / 1024.0;
        if kb >= 100.0 {
            format!("{:.0} KB/s", kb)
        } else {
            format!("{:.1} KB/s", kb)
        }
    } else if bytes_per_sec < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} MB/s", bytes_per_sec / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB/s", bytes_per_sec / (1024.0 * 1024.0 * 1024.0))
    }
}

pub fn format_link_speed(bits_per_sec: u64) -> String {
    if bits_per_sec == 0 {
        return String::from("—");
    }
    // 32-bit MIB_IFROW.dwSpeed saturates at u32::MAX (4,294,967,295 bps) on 10+ Gbps NICs
    if bits_per_sec >= u32::MAX as u64 {
        return String::from("10+ Gbps");
    }
    if bits_per_sec >= 1_000_000_000 {
        let g = bits_per_sec as f64 / 1_000_000_000.0;
        if (g - g.round()).abs() < 0.05 {
            format!("{:.0} Gbps", g)
        } else {
            format!("{:.1} Gbps", g)
        }
    } else if bits_per_sec >= 1_000_000 {
        format!("{} Mbps", bits_per_sec / 1_000_000)
    } else if bits_per_sec >= 1_000 {
        format!("{} Kbps", bits_per_sec / 1_000)
    } else {
        format!("{} bps", bits_per_sec)
    }
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let len = bytes.len();
    if len <= 3 {
        return s;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (i, &ch) in bytes.iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch as char);
    }
    out
}

/// Converts a network-byte-order `u32` IPv4 address into dotted-quad string.
pub fn format_ipv4(net_addr: u32) -> String {
    let b = net_addr.to_ne_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// Converts a 16-byte IPv6 address into compact RFC 5952 string representation.
pub fn format_ipv6(bytes: &[u8; 16]) -> String {
    let ip = std::net::Ipv6Addr::from(*bytes);
    ip.to_string()
}

/// Converts a Win32 MIB network-byte-order port field (`dwLocalPort` / `dwRemotePort`) into host `u16`.
#[inline]
pub fn mib_port_to_u16(raw: u32) -> u16 {
    let low = (raw & 0xFFFF) as u16;
    u16::from_be(low)
}

/// Formats a MAC address slice cleanly (`AA:BB:CC:DD:EE:FF`).
pub fn format_mac(bytes: &[u8]) -> String {
    if bytes.is_empty() || bytes.iter().all(|&b| b == 0) {
        return String::from("—");
    }
    bytes
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(":")
}

/// Recognizes common developer, database, web, and Windows service ports.
pub fn well_known_service(port: u16) -> Option<&'static str> {
    match port {
        20 | 21 => Some("FTP"),
        22 => Some("SSH"),
        23 => Some("Telnet"),
        25 | 587 => Some("SMTP"),
        53 => Some("DNS"),
        67 | 68 => Some("DHCP"),
        80 => Some("HTTP"),
        88 => Some("Kerberos"),
        110 => Some("POP3"),
        123 => Some("NTP"),
        135 => Some("RPC"),
        137..=139 => Some("NetBIOS"),
        143 => Some("IMAP"),
        389 => Some("LDAP"),
        443 => Some("HTTPS"),
        445 => Some("SMB"),
        465 => Some("SMTPS"),
        636 => Some("LDAPS"),
        1433 => Some("MSSQL"),
        1521 => Some("Oracle"),
        1900 => Some("SSDP"),
        2375 | 2376 => Some("Docker"),
        3000 | 3001 => Some("Dev Web"),
        3306 => Some("MySQL"),
        3389 => Some("RDP"),
        4200 => Some("Angular"),
        5000 | 5001 => Some("API / Flask"),
        5173 | 5174 => Some("Vite"),
        5353 => Some("mDNS"),
        5355 => Some("LLMNR"),
        5432 => Some("Postgres"),
        5672 => Some("RabbitMQ"),
        5985 | 5986 => Some("WinRM"),
        6379 => Some("Redis"),
        7680 => Some("WinUpdate"),
        8000 | 8080 | 8081 | 8443 | 8888 => Some("HTTP Alt"),
        9000 | 9090 => Some("Metrics/App"),
        9200 => Some("Elastic"),
        11434 => Some("Ollama"),
        1234 => Some("LM Studio"),
        27017 => Some("MongoDB"),
        _ => None,
    }
}

/// Returns true if a listening port is likely launchable as `http://localhost:<port>`.
pub fn is_http_launchable_port(port: u16) -> bool {
    matches!(
        port,
        80 | 443 | 1234 | 3000..=3010 | 4000 | 4200 | 5000..=5010 | 5173..=5180 | 8000..=8099 | 8443 | 8888 | 9000 | 9090 | 11434
    )
}

pub fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        let mut out = String::with_capacity(s.len() + 4);
        out.push('"');
        for ch in s.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
        out
    } else {
        s.to_string()
    }
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
