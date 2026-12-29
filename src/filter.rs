//! The search box: free text, or `pid:1234` / `port:443` for an exact match.

use crate::activity::ActivityEvent;
use crate::telemetry::{ProcessEntry, SocketEntry};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    Any,
    Pid(u32),
    Port(u16),
    Text(String),
}

impl Filter {
    pub fn parse(input: &str) -> Self {
        let text = input.trim().to_lowercase();
        if text.is_empty() {
            return Filter::Any;
        }
        if let Some((key, value)) = text.split_once(':') {
            let value = value.trim();
            match key.trim() {
                "pid" => {
                    if let Ok(pid) = value.parse() {
                        return Filter::Pid(pid);
                    }
                }
                "port" => {
                    if let Ok(port) = value.parse() {
                        return Filter::Port(port);
                    }
                }
                _ => {} // an IPv6 address, most likely
            }
        }
        Filter::Text(text)
    }

    pub fn matches_socket(&self, s: &SocketEntry) -> bool {
        match self {
            Filter::Any => true,
            Filter::Pid(pid) => s.pid == *pid,
            Filter::Port(port) => s.local_port == *port || s.remote_port == *port,
            Filter::Text(text) => {
                s.local_port.to_string().contains(text)
                    || s.remote_port.to_string().contains(text)
                    || s.pid.to_string() == *text
                    || s.local_addr.contains(text)
                    || s.remote_addr.contains(text)
                    || s.process_name.to_lowercase().contains(text)
                    || s.state.label().to_lowercase().contains(text)
                    || s.service.is_some_and(|name| name.to_lowercase().contains(text))
            }
        }
    }

    pub fn matches_process(&self, p: &ProcessEntry, sockets: &[SocketEntry]) -> bool {
        match self {
            Filter::Any => true,
            Filter::Pid(pid) => p.pid == *pid,
            Filter::Port(_) => sockets.iter().any(|s| s.pid == p.pid && self.matches_socket(s)),
            Filter::Text(text) => {
                p.pid.to_string().contains(text)
                    || p.name.to_lowercase().contains(text)
                    || p.exe_path.to_lowercase().contains(text)
            }
        }
    }

    pub fn matches_activity(&self, ev: &ActivityEvent) -> bool {
        match self {
            Filter::Any => true,
            Filter::Pid(pid) => ev.pid == *pid,
            Filter::Port(port) => ev.local_port == *port || ev.remote_port == *port,
            Filter::Text(text) => {
                ev.local_port.to_string().contains(text)
                    || ev.remote_port.to_string().contains(text)
                    || ev.pid.to_string() == *text
                    || ev.local_addr.contains(text)
                    || ev.remote_addr.contains(text)
                    || ev.process_name.to_lowercase().contains(text)
                    || ev.kind.label().to_lowercase().contains(text)
                    || ev.service.is_some_and(|name| name.to_lowercase().contains(text))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefixes_and_falls_back_to_text() {
        assert_eq!(Filter::parse("  "), Filter::Any);
        assert_eq!(Filter::parse("PID: 4"), Filter::Pid(4));
        assert_eq!(Filter::parse("port:443"), Filter::Port(443));
        assert_eq!(Filter::parse("port:99999"), Filter::Text("port:99999".into()));
        assert_eq!(Filter::parse("fe80::1"), Filter::Text("fe80::1".into()));
        assert_eq!(Filter::parse("Chrome"), Filter::Text("chrome".into()));
    }
}
