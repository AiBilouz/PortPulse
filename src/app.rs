use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use crate::activity::{ActivityEvent, ActivityFilter, ActivityLog};
use crate::filter::Filter;
use crate::format::{
    format_bytes, format_count, format_link_speed, format_rate, is_http_launchable_port,
};
use crate::gfx::{Canvas, FontCache, Surface};
use crate::rdns::{RdnsCache, RdnsResult};
use crate::telemetry::{
    ProcessEntry, SocketEntry, SocketKey, SocketState, TelemetryHandle, TelemetrySnapshot,
    HISTORY_LEN,
};
use crate::theme::{self, dp, with_alpha};
use crate::win32::{
    apply_dark_window_chrome, confirm_dialog, copy_to_clipboard, get_window_dpi, hiword,
    hiword_wparam, is_key_down, loword, open_url, paste_from_clipboard, reveal_in_explorer,
    save_file_dialog, to_wide, AppendMenuW, BeginPaint, ClientToScreen,
    CreatePopupMenu, DefWindowProcW, DestroyMenu, DestroyWindow, EndPaint, GetClientRect,
    GetWindowLongPtrW, InvalidateRect, KillError, KillTarget, KillTimer, LoadCursorW,
    PostQuitMessage, ReleaseCapture, SetCapture, SetCursor,
    SetTimer, SetWindowLongPtrW, SetWindowPos, TrackMouseEvent, TrackPopupMenu, GWLP_USERDATA,
    HTCLIENT, HWND, IDC_ARROW, IDC_HAND, IDC_IBEAM, LPARAM, LRESULT, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, MINMAXINFO, PAINTSTRUCT, POINT, RECT, RectF, TME_LEAVE, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TRACKMOUSEEVENT, UINT, VK_BACK, VK_CONTROL, VK_DOWN, VK_END,
    VK_ESCAPE, VK_F5, VK_HOME, VK_NEXT, VK_PRIOR, VK_RETURN, VK_SPACE, VK_UP, WM_APP_RDNS,
    WM_APP_TELEMETRY,
    WM_CHAR, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSELEAVE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_TIMER, WPARAM,
};

const TIMER_UI: usize = 1;

const CMD_OPEN_URL: i32 = 2001;
const CMD_COPY: i32 = 2002;
const CMD_REVEAL_EXE: i32 = 2003;
const CMD_FILTER_PID: i32 = 2004;
const CMD_KILL_PROC: i32 = 2005;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewTab {
    Overview,
    Sockets,
    Processes,
    Interfaces,
    Activity,
}

impl ViewTab {
    pub fn from_str_opt(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "overview" | "dashboard" | "home" => Some(Self::Overview),
            "sockets" | "ports" | "net" => Some(Self::Sockets),
            "processes" | "procs" | "cpu" => Some(Self::Processes),
            "interfaces" | "nics" | "adapters" => Some(Self::Interfaces),
            "activity" | "events" | "feed" | "log" => Some(Self::Activity),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            ViewTab::Overview => "Overview",
            ViewTab::Sockets => "Ports & Sockets",
            ViewTab::Processes => "Processes",
            ViewTab::Interfaces => "Interfaces",
            ViewTab::Activity => "Activity",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SocketFilter {
    All,
    Listening,
    Established,
    Tcp,
    Udp,
    External,
}

impl SocketFilter {
    pub const ALL: [SocketFilter; 6] = [
        SocketFilter::All,
        SocketFilter::Listening,
        SocketFilter::Established,
        SocketFilter::Tcp,
        SocketFilter::Udp,
        SocketFilter::External,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            SocketFilter::All => "All",
            SocketFilter::Listening => "Listening",
            SocketFilter::Established => "Established",
            SocketFilter::Tcp => "TCP",
            SocketFilter::Udp => "UDP",
            SocketFilter::External => "External",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SortCol {
    Proto,
    LocalPort,
    Remote,
    State,
    Process,
    Pid,
    Cpu,
    Memory,
    Sockets,
    Threads,
}

#[derive(Clone, Debug)]
pub struct LaunchConfig {
    pub initial_tab: ViewTab,
    pub initial_search: Option<String>,
    pub screenshot_path: Option<String>,
    pub export_path: Option<String>,
    pub redact: bool,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            initial_tab: ViewTab::Overview,
            initial_search: None,
            screenshot_path: None,
            export_path: None,
            redact: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum HitAction {
    TogglePause,
    CycleRate,
    Export,
    SearchBox,
    SearchClear,
    Tab(ViewTab),
    SockFilter(SocketFilter),
    ActivityFilter(ActivityFilter),
    ActivityClear,
    ActivityRow(u64),
    SortHeader(SortCol),
    SocketRow(SocketKey),
    ProcessRow(u32),
    OverviewPortClick(u16),
    OverviewProcClick(u32),
    LaunchPort(u16),
    ActionCopy(String),
    ActionReveal(String),
    ActionKill(u32),
    ActionFilterPid(u32),
    ScrollbarTrack,
}

/// Work that opens a modal window (dialog, menu, shell prompt).
///
/// Modal windows run their own message loop, which calls back into `wnd_proc`. They are therefore
/// started by `run_deferred` after the current message is done and `AppState` is no longer borrowed.
enum Deferred {
    Export,
    OpenUrl(String),
    Reveal(String),
    Kill(u32),
    SocketMenu { socket: SocketEntry, x: i32, y: i32 },
    ProcessMenu { process: ProcessEntry, x: i32, y: i32 },
}

#[derive(Clone)]
struct HitZone {
    rect: RectF,
    action: HitAction,
    pointer: bool,
    ibeam: bool,
}

struct Toast {
    message: String,
    color: u32,
    created: Instant,
}

#[derive(Copy, Clone, Default)]
struct ScrollInfo {
    track: RectF,
    thumb: RectF,
    max_scroll: f32,
    view_height: f32,
}

pub struct AppState {
    hwnd: HWND,
    config: LaunchConfig,
    width: i32,
    height: i32,
    dpi: u32,
    scale: f32,

    frame_surface: Surface,
    fonts: FontCache,
    telemetry: Option<TelemetryHandle>,
    snapshot: Option<Arc<TelemetrySnapshot>>,

    active_tab: ViewTab,
    sock_filter: SocketFilter,
    activity_filter: ActivityFilter,
    activity: ActivityLog,
    selected_activity: Option<u64>,
    rdns: RdnsCache,
    search_query: String,
    search_focused: bool,
    paused: bool,
    refresh_ms: u64,

    sort_col: SortCol,
    sort_desc: bool,
    selected_socket: Option<SocketKey>,
    selected_pid: Option<u32>,

    scroll_y: f32,
    scroll_info: ScrollInfo,
    dragging_scroll: bool,
    drag_scroll_offset: f32,

    mouse: Option<(f32, f32)>,
    hovered_zone: Option<HitZone>,
    hit_zones: Vec<HitZone>,
    deferred: Option<Deferred>,
    chart_scratch: Vec<f32>,
    chart_scratch_2: Vec<f32>,

    anim_started: Instant,
    toast: Option<Toast>,
    screenshot_captured: bool,
}

impl AppState {
    pub fn new(hwnd: HWND, config: LaunchConfig) -> Self {
        let dpi = get_window_dpi(hwnd);
        let scale = dpi as f32 / 96.0;
        let tab = config.initial_tab;
        let search = config.initial_search.clone().unwrap_or_default();

        let (init_sort_col, init_sort_desc) = match tab {
            ViewTab::Processes => (SortCol::Memory, true),
            _ => (SortCol::LocalPort, false),
        };

        Self {
            hwnd,
            config,
            width: 1360,
            height: 860,
            dpi,
            scale,
            frame_surface: Surface::new(),
            fonts: FontCache::new(scale),
            telemetry: None,
            snapshot: None,
            active_tab: tab,
            sock_filter: SocketFilter::All,
            activity_filter: ActivityFilter::All,
            activity: ActivityLog::new(),
            selected_activity: None,
            rdns: RdnsCache::new(),
            search_query: search,
            search_focused: false,
            paused: false,
            refresh_ms: 1000,
            sort_col: init_sort_col,
            sort_desc: init_sort_desc,
            selected_socket: None,
            selected_pid: None,
            scroll_y: 0.0,
            scroll_info: ScrollInfo::default(),
            dragging_scroll: false,
            drag_scroll_offset: 0.0,
            mouse: None,
            hovered_zone: None,
            hit_zones: Vec::with_capacity(192),
            deferred: None,
            chart_scratch: Vec::with_capacity(HISTORY_LEN),
            chart_scratch_2: Vec::with_capacity(HISTORY_LEN),
            anim_started: Instant::now(),
            toast: None,
            screenshot_captured: false,
        }
    }

    pub fn initialize(&mut self) {
        apply_dark_window_chrome(self.hwnd, theme::CAPTION_RGB, theme::CAPTION_TEXT_RGB);
        let fast_warmup = self.config.screenshot_path.is_some();
        self.telemetry = Some(TelemetryHandle::spawn(self.hwnd, self.refresh_ms, fast_warmup));
        unsafe {
            SetTimer(self.hwnd, TIMER_UI, 500, null());
        }
    }

    fn on_telemetry_tick(&mut self) {
        if let Some(handle) = &self.telemetry {
            if let Some(snap) = handle.get_latest() {
                let effective = if self.config.redact {
                    let mut clean = (*snap).clone();
                    clean.redact_pii();
                    Arc::new(clean)
                } else {
                    snap
                };
                self.activity.ingest(&effective);
                self.snapshot = Some(effective);
                self.invalidate();
            }
        }
    }

    fn invalidate(&self) {
        unsafe {
            InvalidateRect(self.hwnd, null(), 0);
        }
    }

    fn set_toast(&mut self, msg: String, color: u32) {
        self.toast = Some(Toast {
            message: msg,
            color,
            created: Instant::now(),
        });
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if let Some(h) = &self.telemetry {
            h.paused.store(self.paused, Ordering::Relaxed);
        }
        self.set_toast(
            if self.paused {
                "Telemetry paused — press Space to resume".to_string()
            } else {
                "Live telemetry resumed".to_string()
            },
            if self.paused {
                theme::ACCENT_AMBER
            } else {
                theme::ACCENT_EMERALD
            },
        );
        self.invalidate();
    }

    fn cycle_rate(&mut self) {
        self.refresh_ms = match self.refresh_ms {
            500 => 1000,
            1000 => 2000,
            _ => 500,
        };
        if let Some(h) = &self.telemetry {
            h.interval_ms.store(self.refresh_ms, Ordering::Relaxed);
        }
        self.set_toast(
            format!("Sampling interval set to {} ms", self.refresh_ms),
            theme::ACCENT_CYAN,
        );
        self.invalidate();
    }

    fn switch_tab(&mut self, tab: ViewTab) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.scroll_y = 0.0;
            self.sort_col = match tab {
                ViewTab::Processes => SortCol::Memory,
                _ => SortCol::LocalPort,
            };
            self.sort_desc = tab == ViewTab::Processes;
            self.invalidate();
        }
    }

    /// Shows `text` as the search and opens the socket list with it.
    fn show_sockets_for(&mut self, text: String) {
        self.search_query = text;
        self.sock_filter = SocketFilter::All;
        self.scroll_y = 0.0;
        self.switch_tab(ViewTab::Sockets);
        self.invalidate();
    }

    fn open_port(&mut self, port: u16) {
        let scheme = if port == 443 || port == 8443 { "https" } else { "http" };
        let url = format!("{}://localhost:{}", scheme, port);
        self.set_toast(format!("Opening {}", url), theme::ACCENT_CYAN);
        self.deferred = Some(Deferred::OpenUrl(url));
        self.invalidate();
    }

    fn copy(&mut self, text: &str) {
        if copy_to_clipboard(self.hwnd, text) {
            self.set_toast("Copied to clipboard".to_string(), theme::ACCENT_CYAN);
        } else {
            self.set_toast("The clipboard is in use by another program".to_string(), theme::ACCENT_AMBER);
        }
        self.invalidate();
    }

    fn request_sample(&self) {
        if let Some(h) = &self.telemetry {
            h.force_refresh.store(true, Ordering::Release);
        }
    }

    // ---------- Rendering ----------

    fn layout_metrics(&self) -> LayoutMetrics {
        let s = self.scale;
        let w = self.width.max(1) as f32;
        let h = self.height.max(1) as f32;
        let top_h = dp(56.0, s);
        let nav_h = dp(42.0, s);
        let status_h = dp(28.0, s);
        let pad = dp(12.0, s);

        let top_bar = RectF::new(0.0, 0.0, w, top_h);
        let nav_bar = RectF::new(0.0, top_h, w, nav_h);
        let status_bar = RectF::new(0.0, (h - status_h).max(top_h + nav_h), w, status_h);
        let body = RectF::new(
            0.0,
            top_h + nav_h,
            w,
            (status_bar.y - (top_h + nav_h)).max(0.0),
        );

        LayoutMetrics {
            top_bar,
            nav_bar,
            body,
            status_bar,
            pad,
        }
    }

    fn paint(&mut self) {
        let mut ps = PAINTSTRUCT {
            hdc: null_mut(),
            fErase: 0,
            rcPaint: RECT::default(),
            fRestore: 0,
            fIncUpdate: 0,
            rgbReserved: [0; 32],
        };
        let screen_hdc = unsafe { BeginPaint(self.hwnd, &mut ps) };
        if screen_hdc.is_null() {
            return;
        }

        let mut rc = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);
        self.width = w;
        self.height = h;
        self.fonts.ensure_scale(self.scale);
        self.frame_surface.ensure_size(screen_hdc, w, h);

        let m = self.layout_metrics();
        self.hit_zones.clear();

        if let Some(canvas) = Canvas::from_hdc(self.frame_surface.hdc) {
            canvas.clear(theme::BG_BASE);
            self.draw_top_bar(&canvas, &m);
            self.draw_nav_bar(&canvas, &m);

            if self.snapshot.is_none() {
                canvas.draw_text(
                    "Taking the first sample...",
                    m.body,
                    self.fonts.heading,
                    self.fonts.fmt_center_mid,
                    theme::TEXT_SECONDARY,
                );
            } else {
                match self.active_tab {
                    ViewTab::Overview => self.draw_overview_tab(&canvas, &m),
                    ViewTab::Sockets => self.draw_sockets_tab(&canvas, &m),
                    ViewTab::Processes => self.draw_processes_tab(&canvas, &m),
                    ViewTab::Interfaces => self.draw_interfaces_tab(&canvas, &m),
                    ViewTab::Activity => self.draw_activity_tab(&canvas, &m),
                }
            }

            self.draw_status_bar(&canvas, &m);
        }

        self.frame_surface.blit_to(screen_hdc, 0, 0);
        unsafe {
            EndPaint(self.hwnd, &mut ps);
        }

        // Rows move under a still cursor when new data arrives or the list scrolls
        if self.update_hovered_zone() {
            self.invalidate();
        }

        // Capture screenshot after 5+ warmup ticks so sparkline charts show real history
        if let Some(shot_path) = self.config.screenshot_path.clone() {
            let ready = self
                .snapshot
                .as_ref()
                .map(|s| s.tick >= 5)
                .unwrap_or(false);
            if !self.screenshot_captured && ready {
                self.screenshot_captured = true;
                let _ = self.frame_surface.save_bmp(&shot_path);
                unsafe {
                    PostQuitMessage(0);
                }
            }
        }
    }

    fn is_hovered(&self, action: &HitAction) -> bool {
        self.hovered_zone.as_ref().is_some_and(|z| &z.action == action)
    }

    /// Looks up the zone under the cursor and reports whether it changed.
    fn update_hovered_zone(&mut self) -> bool {
        let zone = self
            .mouse
            .and_then(|(x, y)| self.hit_test(x, y))
            .map(|i| self.hit_zones[i].clone());
        let changed = zone.as_ref().map(|z| &z.action) != self.hovered_zone.as_ref().map(|z| &z.action);
        self.hovered_zone = zone;
        changed
    }

    fn push_zone(&mut self, rect: RectF, action: HitAction, pointer: bool, ibeam: bool) {
        self.hit_zones.push(HitZone {
            rect,
            action,
            pointer,
            ibeam,
        });
    }

    fn draw_button(
        &mut self,
        c: &Canvas,
        rect: RectF,
        label: &str,
        action: &HitAction,
        accent: Option<u32>,
    ) {
        let s = self.scale;
        let hov = self.is_hovered(action);
        let (bg, border, fg) = if let Some(ac) = accent {
            if ac == theme::ACCENT_ROSE {
                (
                    if hov { with_alpha(ac, 54) } else { with_alpha(ac, 28) },
                    with_alpha(ac, 120),
                    ac,
                )
            } else {
                // High-craft off-white primary button on dark graphite with dark ink
                (
                    if hov { 0xFFFFFFFF } else { theme::TEXT_PRIMARY },
                    theme::TEXT_PRIMARY,
                    theme::TEXT_ON_LIGHT,
                )
            }
        } else {
            (
                if hov { theme::BG_ELEVATED } else { theme::BG_SURFACE },
                if hov { theme::BORDER_STRONG } else { theme::BORDER_SUBTLE },
                theme::TEXT_PRIMARY,
            )
        };
        c.fill_round_rect(rect, dp(8.0, s), bg);
        c.stroke_round_rect(rect, dp(8.0, s), border, 1.0);
        c.draw_text(label, rect, self.fonts.small_bold, self.fonts.fmt_center_mid, fg);
        self.push_zone(rect, action.clone(), true, false);
    }

    fn draw_top_bar(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        c.fill_rect(m.top_bar, theme::BG_CHROME);
        c.draw_line(
            0.0,
            m.top_bar.bottom() - 1.0,
            m.top_bar.width,
            m.top_bar.bottom() - 1.0,
            theme::BORDER_SUBTLE,
            1.0,
        );

        // Brand Logo + Title
        let logo_sz = dp(28.0, s);
        let lx = dp(14.0, s);
        let ly = (m.top_bar.height - logo_sz) * 0.5;
        c.draw_pulse_logo(lx, ly, logo_sz);

        let brand_r = RectF::new(lx + logo_sz + dp(10.0, s), dp(8.0, s), dp(112.0, s), dp(22.0, s));
        c.draw_text("PortPulse", brand_r, self.fonts.title, self.fonts.fmt_left_mid, theme::TEXT_PRIMARY);
        c.draw_text(
            "Network telemetry",
            RectF::new(brand_r.x, dp(29.0, s), dp(122.0, s), dp(15.0, s)),
            self.fonts.tiny,
            self.fonts.fmt_left_mid,
            theme::TEXT_MUTED,
        );

        // Signature live hardware status dot (quiet surface, no neon border)
        let live_r = RectF::new(brand_r.right() + dp(12.0, s), (m.top_bar.height - dp(24.0, s)) * 0.5, dp(72.0, s), dp(24.0, s));
        let status_col = if self.paused { theme::ACCENT_AMBER } else { theme::ACCENT_EMERALD };
        c.fill_round_rect(live_r, dp(6.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(live_r, dp(6.0, s), theme::BORDER_SUBTLE, 1.0);
        let pulse_alpha = if self.paused {
            220
        } else if (self.anim_started.elapsed().as_millis() / 650) % 2 == 0 {
            255
        } else {
            150
        };
        c.fill_circle(
            live_r.x + dp(13.0, s),
            live_r.y + live_r.height * 0.5,
            dp(3.5, s),
            with_alpha(status_col, pulse_alpha),
        );
        c.draw_text(
            if self.paused { "Paused" } else { "Live" },
            RectF::new(live_r.x + dp(22.0, s), live_r.y, live_r.width - dp(26.0, s), live_r.height),
            self.fonts.small,
            self.fonts.fmt_left_mid,
            theme::TEXT_SECONDARY,
        );
        self.push_zone(live_r, HitAction::TogglePause, true, false);

        // Right-aligned controls
        let btn_h = dp(32.0, s);
        let btn_y = (m.top_bar.height - btn_h) * 0.5;
        let gap = dp(8.0, s);
        let mut rx = m.top_bar.width - dp(14.0, s);

        let exp_w = dp(76.0, s);
        rx -= exp_w;
        self.draw_button(c, RectF::new(rx, btn_y, exp_w, btn_h), "Export", &HitAction::Export, None);
        rx -= gap;

        let rate_lbl = match self.refresh_ms {
            500 => "0.5s",
            1000 => "1.0s",
            _ => "2.0s",
        };
        let rate_w = dp(60.0, s);
        rx -= rate_w;
        self.draw_button(c, RectF::new(rx, btn_y, rate_w, btn_h), rate_lbl, &HitAction::CycleRate, None);
        rx -= gap;

        let pause_w = dp(82.0, s);
        rx -= pause_w;
        self.draw_button(
            c,
            RectF::new(rx, btn_y, pause_w, btn_h),
            if self.paused { "Resume" } else { "Pause" },
            &HitAction::TogglePause,
            Some(if self.paused { theme::ACCENT_EMERALD } else { theme::ACCENT_CYAN }),
        );
        rx -= gap;

        let search_w = dp(250.0, s).min((m.top_bar.width * 0.26).max(dp(160.0, s)));
        rx -= search_w;
        self.draw_search_box(c, RectF::new(rx, btn_y, search_w, btn_h));
    }

    fn draw_search_box(&mut self, c: &Canvas, rect: RectF) {
        let s = self.scale;
        let hov = self.is_hovered(&HitAction::SearchBox);
        let bg = if self.search_focused {
            theme::BG_BASE
        } else if hov {
            theme::BG_ELEVATED
        } else {
            theme::BG_SURFACE
        };
        let border = if self.search_focused {
            theme::BORDER_FOCUS
        } else if hov {
            theme::BORDER_STRONG
        } else {
            theme::BORDER_SUBTLE
        };

        c.fill_round_rect(rect, dp(8.0, s), bg);
        c.stroke_round_rect(rect, dp(8.0, s), border, if self.search_focused { 1.4 } else { 1.0 });
        c.draw_search_icon(
            rect.x + dp(14.0, s),
            rect.y + rect.height * 0.5,
            dp(13.0, s),
            if self.search_focused { theme::ACCENT_PRIMARY } else { theme::TEXT_MUTED },
        );

        let has_txt = !self.search_query.is_empty();
        let clear_w = if has_txt { dp(24.0, s) } else { dp(8.0, s) };
        let txt_r = RectF::new(
            rect.x + dp(27.0, s),
            rect.y,
            (rect.width - dp(27.0, s) - clear_w).max(20.0),
            rect.height,
        );
        if has_txt {
            c.draw_text(&self.search_query, txt_r, self.fonts.small, self.fonts.fmt_left_mid, theme::TEXT_PRIMARY);
        } else {
            c.draw_text(
                "Search port, IP, process",
                txt_r,
                self.fonts.small,
                self.fonts.fmt_left_mid,
                theme::TEXT_MUTED,
            );
        }

        if self.search_focused && (self.anim_started.elapsed().as_millis() / 530) % 2 == 0 {
            let tw = if has_txt {
                c.measure_text_width(&self.search_query, self.fonts.small, self.fonts.fmt_left_mid)
            } else {
                0.0
            };
            let cx = (txt_r.x + tw + 1.0).min(txt_r.right() - 1.0);
            c.draw_line(cx, rect.y + dp(7.0, s), cx, rect.bottom() - dp(7.0, s), theme::ACCENT_PRIMARY, 1.5);
        }

        self.push_zone(rect, HitAction::SearchBox, false, true);

        if has_txt {
            let clr_r = RectF::new(rect.right() - dp(22.0, s), rect.y + dp(5.0, s), dp(18.0, s), rect.height - dp(10.0, s));
            let chov = self.is_hovered(&HitAction::SearchClear);
            c.draw_text(
                "x",
                clr_r,
                self.fonts.small_bold,
                self.fonts.fmt_center_mid,
                if chov { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED },
            );
            self.push_zone(clr_r, HitAction::SearchClear, true, false);
        }
    }

    fn draw_nav_bar(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        c.fill_rect(m.nav_bar, theme::BG_NAV);
        c.draw_line(
            0.0,
            m.nav_bar.bottom() - 1.0,
            m.nav_bar.width,
            m.nav_bar.bottom() - 1.0,
            theme::BORDER_SUBTLE,
            1.0,
        );

        // Right-aligned 5 Segmented Tabs
        let tabs = [
            (ViewTab::Overview, dp(84.0, s)),
            (ViewTab::Sockets, dp(120.0, s)),
            (ViewTab::Processes, dp(88.0, s)),
            (ViewTab::Interfaces, dp(88.0, s)),
            (ViewTab::Activity, dp(80.0, s)),
        ];
        let tab_h = dp(28.0, s);
        let tab_y = m.nav_bar.y + (m.nav_bar.height - tab_h) * 0.5;
        let pad = dp(3.0, s);
        let total_w: f32 = tabs.iter().map(|t| t.1).sum::<f32>() + pad * 2.0;
        let track_x = m.nav_bar.width - dp(14.0, s) - total_w;
        let track_r = RectF::new(track_x, tab_y - 1.0, total_w, tab_h + 2.0);
        c.fill_round_rect(track_r, dp(7.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(track_r, dp(7.0, s), theme::BORDER_SUBTLE, 1.0);

        let mut tx = track_x + pad;
        for (tab, tw) in tabs {
            let tr = RectF::new(tx, tab_y + 1.0, tw, tab_h - 2.0);
            let act = HitAction::Tab(tab);
            let active = self.active_tab == tab;
            let hov = self.is_hovered(&act);
            if active {
                c.fill_round_rect(tr, dp(6.0, s), theme::BG_ELEVATED);
                c.stroke_round_rect(tr, dp(6.0, s), theme::BORDER_STRONG, 1.0);
            } else if hov {
                c.fill_round_rect(tr, dp(6.0, s), with_alpha(theme::BG_ELEVATED, 140));
            }
            c.draw_text(
                tab.label(),
                tr,
                if active { self.fonts.small_bold } else { self.fonts.small },
                self.fonts.fmt_center_mid,
                if active {
                    theme::TEXT_PRIMARY
                } else if hov {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                },
            );
            self.push_zone(tr, act, true, false);
            tx += tw;
        }

        // Left: Quiet inline mono telemetry strip (no glowing pills)
        if let Some(snap) = &self.snapshot {
            let mut mx = dp(16.0, s);
            let max_x = track_x - dp(16.0, s);
            let readouts = [
                ("CPU", format!("{:.1}%", snap.cpu_pct), theme::TEXT_PRIMARY),
                ("Mem", format!("{:.0}%", snap.mem_pct), theme::TEXT_PRIMARY),
                ("RX", format_rate(snap.rx_bps), theme::TEXT_SECONDARY),
                ("TX", format_rate(snap.tx_bps), theme::ACCENT_PRIMARY),
                ("Listen", snap.count_listening.to_string(), theme::TEXT_PRIMARY),
                ("Estab", snap.count_established.to_string(), theme::TEXT_SECONDARY),
            ];
            for (idx, (k, v, col)) in readouts.iter().enumerate() {
                let kw = c.measure_text_width(k, self.fonts.tiny, self.fonts.fmt_left_mid) + dp(6.0, s);
                let vw = c.measure_text_width(v, self.fonts.mono_bold, self.fonts.fmt_left_mid) + dp(6.0, s);
                let need = kw + vw + dp(18.0, s);
                if mx + need > max_x {
                    break;
                }
                if idx > 0 {
                    c.draw_line(
                        mx - dp(8.0, s),
                        tab_y + dp(6.0, s),
                        mx - dp(8.0, s),
                        tab_y + tab_h - dp(6.0, s),
                        theme::BORDER_SUBTLE,
                        1.0,
                    );
                }
                c.draw_text(k, RectF::new(mx, tab_y, kw, tab_h), self.fonts.tiny, self.fonts.fmt_left_mid, theme::TEXT_MUTED);
                c.draw_text(v, RectF::new(mx + kw, tab_y, vw + dp(4.0, s), tab_h), self.fonts.mono_bold, self.fonts.fmt_left_mid, *col);
                mx += need;
            }
        }
    }

    // ---------- TAB 1: OVERVIEW DASHBOARD ----------

    fn draw_overview_tab(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        let Some(snap) = self.snapshot.clone() else {
            return;
        };

        let pad = dp(16.0, s);
        let gap = dp(12.0, s);
        let inner_w = m.body.width - pad * 2.0;

        // Row 1: 4 Clean Compact Numeric Stat Cards (numbers + comparison context, zero decorative mini-charts)
        let stat_h = dp(78.0, s);
        let stat_y = m.body.y + pad;
        let stat_w = (inner_w - gap * 3.0) / 4.0;
        let stats = [
            (
                "CPU load",
                format!("{:.1}%", snap.cpu_pct),
                format!("Peak {:.1}%  •  {} processes", snap.cpu_history.max_val(), snap.processes.len()),
                if snap.cpu_pct > 85.0 { theme::ACCENT_ROSE } else { theme::TEXT_PRIMARY },
            ),
            (
                "Memory in use",
                format!("{:.0}%", snap.mem_pct),
                format!("{} of {}", format_bytes(snap.mem_used_bytes), format_bytes(snap.mem_total_bytes)),
                if snap.mem_pct > 88.0 { theme::ACCENT_ROSE } else { theme::TEXT_PRIMARY },
            ),
            (
                "Live throughput",
                format_rate(snap.tx_bps + snap.rx_bps),
                format!("RX {}  •  TX {}", format_rate(snap.rx_bps), format_rate(snap.tx_bps)),
                theme::ACCENT_PRIMARY,
            ),
            (
                "Active sockets",
                snap.sockets.len().to_string(),
                format!("{} listening  •  {} to other hosts", snap.count_listening, snap.count_external),
                theme::TEXT_PRIMARY,
            ),
        ];

        for (i, (lbl, val, sub, val_col)) in stats.iter().enumerate() {
            let sr = RectF::new(pad + i as f32 * (stat_w + gap), stat_y, stat_w, stat_h);
            c.fill_round_rect(sr, dp(12.0, s), theme::BG_SURFACE);
            c.stroke_round_rect(sr, dp(12.0, s), theme::BORDER_SUBTLE, 1.0);
            let cp = dp(16.0, s);
            c.draw_text(lbl, RectF::new(sr.x + cp, sr.y + dp(10.0, s), sr.width - cp * 2.0, dp(16.0, s)), self.fonts.small, self.fonts.fmt_left_mid, theme::TEXT_MUTED);
            c.draw_text(val, RectF::new(sr.x + cp, sr.y + dp(28.0, s), sr.width - cp * 2.0, dp(26.0, s)), self.fonts.hero, self.fonts.fmt_left_mid, *val_col);
            c.draw_text(sub, RectF::new(sr.x + cp, sr.y + dp(55.0, s), sr.width - cp * 2.0, dp(15.0, s)), self.fonts.tiny, self.fonts.fmt_left_mid, theme::TEXT_SECONDARY);
        }

        // Row 2: Hero Asymmetric Split — 68% Wide Dual-Channel Throughput Oscilloscope + 32% Socket Breakdown
        let mid_y = stat_y + stat_h + gap;
        let rem_h = (m.body.bottom() - pad - mid_y - gap).max(dp(220.0, s));
        let mid_h = (rem_h * 0.48).clamp(dp(172.0, s), dp(224.0, s));
        let hero_w = ((inner_w - gap) * 0.68).max(dp(340.0, s));
        let side_w = inner_w - gap - hero_w;

        self.draw_network_chart_card(c, RectF::new(pad, mid_y, hero_w, mid_h), &snap);
        self.draw_socket_summary_card(c, RectF::new(pad + hero_w + gap, mid_y, side_w, mid_h), &snap);

        // Row 3: Actionable Lists — Listening Ports & Top Processes
        let bot_y = mid_y + mid_h + gap;
        let bot_h = (m.body.bottom() - pad - bot_y).max(dp(120.0, s));
        let left_w = (inner_w - gap) * 0.52;
        let right_w = inner_w - gap - left_w;

        self.draw_overview_listening_card(c, RectF::new(pad, bot_y, left_w, bot_h), &snap);
        self.draw_overview_processes_card(c, RectF::new(pad + left_w + gap, bot_y, right_w, bot_h), &snap);
    }

    fn draw_network_chart_card(&mut self, c: &Canvas, rect: RectF, snap: &TelemetrySnapshot) {
        let s = self.scale;
        let pad = dp(16.0, s);
        c.fill_round_rect(rect, dp(12.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(rect, dp(12.0, s), theme::BORDER_SUBTLE, 1.0);

        c.draw_text(
            "Network throughput",
            RectF::new(rect.x + pad, rect.y + dp(12.0, s), dp(160.0, s), dp(18.0, s)),
            self.fonts.body_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_PRIMARY,
        );

        let rx_peak = snap.rx_history.max_val();
        let tx_peak = snap.tx_history.max_val();
        let y_scale = rx_peak.max(tx_peak).max(4096.0) * 1.15;

        // Compact inline series legend & scale on header line
        let leg_y = rect.y + dp(12.0, s);
        let scale_w = dp(112.0, s);
        c.draw_text(
            &format!("Max {}", format_rate(y_scale as f64)),
            RectF::new(rect.right() - pad - scale_w, leg_y, scale_w, dp(18.0, s)),
            self.fonts.mono,
            self.fonts.fmt_right_mid,
            theme::TEXT_MUTED,
        );

        let tx_lbl = format!("Upload {}", format_rate(snap.tx_bps));
        let rx_lbl = format!("Download {}", format_rate(snap.rx_bps));
        let lx0 = rect.x + pad + dp(164.0, s);
        c.fill_circle(lx0 + dp(4.0, s), leg_y + dp(9.0, s), dp(3.5, s), theme::ACCENT_PRIMARY);
        c.draw_text(&tx_lbl, RectF::new(lx0 + dp(13.0, s), leg_y, dp(124.0, s), dp(18.0, s)), self.fonts.small_bold, self.fonts.fmt_left_mid, theme::ACCENT_PRIMARY);
        let lx1 = lx0 + dp(142.0, s);
        c.fill_circle(lx1 + dp(4.0, s), leg_y + dp(9.0, s), dp(3.5, s), theme::ACCENT_CYAN);
        c.draw_text(&rx_lbl, RectF::new(lx1 + dp(13.0, s), leg_y, dp(136.0, s), dp(18.0, s)), self.fonts.small, self.fonts.fmt_left_mid, theme::TEXT_SECONDARY);

        let chart_y = rect.y + dp(38.0, s);
        let chart_r = RectF::new(
            rect.x + pad,
            chart_y,
            (rect.width - pad * 2.0).max(20.0),
            (rect.bottom() - dp(14.0, s) - chart_y).max(dp(64.0, s)),
        );
        c.fill_round_rect(chart_r, dp(8.0, s), theme::BG_BASE);
        c.stroke_round_rect(chart_r, dp(8.0, s), theme::BORDER_SUBTLE, 1.0);
        for k in 1..=3 {
            let gy = chart_r.y + chart_r.height * (k as f32 / 4.0);
            c.draw_dotted_line(chart_r.x + 6.0, gy, chart_r.right() - 6.0, gy, theme::BORDER_SUBTLE, 1.0);
        }

        snap.rx_history.copy_chronological(&mut self.chart_scratch);
        snap.tx_history.copy_chronological(&mut self.chart_scratch_2);
        let inner = chart_r.inset(dp(6.0, s), dp(8.0, s));
        c.draw_area_series(inner, &self.chart_scratch, HISTORY_LEN, y_scale, theme::ACCENT_CYAN, dp(1.7, s));
        c.draw_area_series(inner, &self.chart_scratch_2, HISTORY_LEN, y_scale, theme::ACCENT_PRIMARY, dp(2.2, s));
    }

    fn draw_socket_summary_card(&mut self, c: &Canvas, rect: RectF, snap: &TelemetrySnapshot) {
        let s = self.scale;
        let pad = dp(16.0, s);
        c.fill_round_rect(rect, dp(12.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(rect, dp(12.0, s), theme::BORDER_SUBTLE, 1.0);

        c.draw_text(
            "Socket states",
            RectF::new(rect.x + pad, rect.y + dp(12.0, s), rect.width * 0.55, dp(18.0, s)),
            self.fonts.body_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_PRIMARY,
        );
        c.draw_text(
            &format!("{} total", snap.sockets.len()),
            RectF::new(rect.right() - pad - dp(96.0, s), rect.y + dp(12.0, s), dp(96.0, s), dp(18.0, s)),
            self.fonts.mono,
            self.fonts.fmt_right_mid,
            theme::TEXT_MUTED,
        );

        let total = snap.sockets.len().max(1);
        // Stacked proportion bar (quiet neutral steps + single Signal Amber lead)
        let bar_r = RectF::new(rect.x + pad, rect.y + dp(38.0, s), rect.width - pad * 2.0, dp(7.0, s));
        c.fill_round_rect(bar_r, dp(3.5, s), theme::BG_BASE);
        let segs = [
            (snap.count_listening, theme::ACCENT_PRIMARY),
            (snap.count_established, theme::ACCENT_CYAN),
            (snap.count_udp, theme::ACCENT_VIOLET),
            (snap.count_time_wait, 0xFF45454E),
        ];
        let mut bx = bar_r.x;
        for (cnt, col) in segs {
            if cnt == 0 {
                continue;
            }
            let sw = ((cnt as f32 / total as f32) * bar_r.width).max(dp(4.0, s)).min(bar_r.right() - bx);
            if sw > 1.0 {
                c.fill_round_rect(RectF::new(bx, bar_r.y, sw - 1.5, bar_r.height), dp(3.0, s), col);
                bx += sw;
            }
        }

        // Breakdown rows (clickable to jump straight into filtered Sockets tab)
        let rows = [
            ("Listening ports", snap.count_listening, theme::ACCENT_PRIMARY, SocketFilter::Listening),
            ("Established TCP", snap.count_established, theme::ACCENT_CYAN, SocketFilter::Established),
            ("UDP endpoints", snap.count_udp, theme::ACCENT_VIOLET, SocketFilter::Udp),
            ("Time wait", snap.count_time_wait, 0xFF5A5A64, SocketFilter::Tcp),
        ];
        let mut ry = bar_r.bottom() + dp(12.0, s);
        let avail_h = (rect.bottom() - dp(12.0, s) - ry).max(dp(60.0, s));
        let step = (avail_h / rows.len() as f32).clamp(dp(22.0, s), dp(30.0, s));

        for (lbl, cnt, col, filt) in rows {
            let rr = RectF::new(rect.x + dp(8.0, s), ry, rect.width - dp(16.0, s), step - dp(2.0, s));
            let act = HitAction::SockFilter(filt);
            if self.is_hovered(&act) {
                c.fill_round_rect(rr, dp(6.0, s), theme::BG_ELEVATED);
            }
            c.fill_circle(rr.x + dp(10.0, s), rr.y + rr.height * 0.5, dp(3.5, s), col);
            c.draw_text(
                lbl,
                RectF::new(rr.x + dp(20.0, s), rr.y, rr.width - dp(66.0, s), rr.height),
                self.fonts.small,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
            c.draw_text(
                &cnt.to_string(),
                RectF::new(rr.right() - dp(52.0, s), rr.y, dp(44.0, s), rr.height),
                self.fonts.mono_bold,
                self.fonts.fmt_right_mid,
                theme::TEXT_PRIMARY,
            );
            self.push_zone(rr, act, true, false);
            ry += step;
        }
    }

    fn draw_overview_listening_card(&mut self, c: &Canvas, rect: RectF, snap: &TelemetrySnapshot) {
        let s = self.scale;
        let pad = dp(14.0, s);
        c.fill_round_rect(rect, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(rect, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        let hdr_h = dp(36.0, s);
        c.draw_text(
            "Listening ports",
            RectF::new(rect.x + pad, rect.y, rect.width * 0.6, hdr_h),
            self.fonts.body_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_PRIMARY,
        );
        c.draw_text(
            "Click any port to inspect",
            RectF::new(rect.right() - pad - dp(160.0, s), rect.y, dp(160.0, s), hdr_h),
            self.fonts.tiny,
            self.fonts.fmt_right_mid,
            theme::TEXT_MUTED,
        );
        c.draw_line(rect.x, rect.y + hdr_h, rect.right(), rect.y + hdr_h, theme::BORDER_SUBTLE, 1.0);

        // Deduplicate listening ports by (port, pid) so IPv4+IPv6 pairs look clean
        let mut seen = Vec::new();
        let mut items: Vec<&SocketEntry> = Vec::new();
        for sock in &snap.sockets {
            if sock.state == SocketState::Listen {
                let key = (sock.local_port, sock.pid);
                if !seen.contains(&key) {
                    seen.push(key);
                    items.push(sock);
                }
            }
        }

        let row_h = dp(30.0, s);
        let mut y = rect.y + hdr_h + dp(4.0, s);
        let max_y = rect.bottom() - dp(6.0, s);

        let c_port = dp(66.0, s);
        let c_svc = dp(82.0, s);
        let c_addr = dp(102.0, s);
        let c_pid = dp(64.0, s);
        let c_proc = (rect.width - pad * 2.0 - c_port - c_svc - c_addr - c_pid).max(dp(90.0, s));

        for (i, sock) in items.iter().enumerate() {
            if y + row_h > max_y {
                break;
            }
            let rr = RectF::new(rect.x + dp(6.0, s), y, rect.width - dp(12.0, s), row_h);
            let act = HitAction::OverviewPortClick(sock.local_port);
            let hov = self.is_hovered(&act);
            if hov {
                c.fill_round_rect(rr, dp(5.0, s), theme::BG_ELEVATED);
            } else if i % 2 == 1 {
                c.fill_round_rect(rr, dp(5.0, s), theme::BG_SURFACE_ALT);
            }

            let mut x = rect.x + pad;
            c.draw_text(
                &format!(":{}", sock.local_port),
                RectF::new(x, y, c_port - dp(4.0, s), row_h),
                self.fonts.mono_bold,
                self.fonts.fmt_left_mid,
                theme::ACCENT_PRIMARY,
            );
            x += c_port;

            if let Some(svc) = sock.service {
                let b = RectF::new(x, y + dp(6.0, s), dp(64.0, s), dp(18.0, s));
                c.fill_round_rect(b, dp(4.0, s), theme::BG_ELEVATED);
                c.draw_text(svc, b, self.fonts.tiny, self.fonts.fmt_center_mid, theme::TEXT_SECONDARY);
            } else {
                c.draw_text(
                    sock.proto.label(),
                    RectF::new(x, y, c_svc - dp(4.0, s), row_h),
                    self.fonts.tiny,
                    self.fonts.fmt_left_mid,
                    theme::TEXT_MUTED,
                );
            }
            x += c_svc;

            c.draw_text(
                &sock.process_name,
                RectF::new(x, y, c_proc - dp(6.0, s), row_h),
                self.fonts.body_bold,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );
            x += c_proc;

            c.draw_text(
                &sock.local_addr,
                RectF::new(x, y, c_addr - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                theme::TEXT_SECONDARY,
            );
            x += c_addr;

            c.draw_text(
                &format!("PID {}", sock.pid),
                RectF::new(x, y, c_pid, row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                theme::TEXT_MUTED,
            );

            self.push_zone(rr, act, true, false);
            y += row_h;
        }
    }

    fn draw_overview_processes_card(&mut self, c: &Canvas, rect: RectF, snap: &TelemetrySnapshot) {
        let s = self.scale;
        let pad = dp(14.0, s);
        c.fill_round_rect(rect, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(rect, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        let hdr_h = dp(36.0, s);
        c.draw_text(
            "Top processes",
            RectF::new(rect.x + pad, rect.y, rect.width * 0.65, hdr_h),
            self.fonts.body_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_PRIMARY,
        );
        c.draw_text(
            "Click to filter sockets",
            RectF::new(rect.right() - pad - dp(150.0, s), rect.y, dp(150.0, s), hdr_h),
            self.fonts.tiny,
            self.fonts.fmt_right_mid,
            theme::TEXT_MUTED,
        );
        c.draw_line(rect.x, rect.y + hdr_h, rect.right(), rect.y + hdr_h, theme::BORDER_SUBTLE, 1.0);

        let mut top_procs: Vec<&ProcessEntry> = snap.processes.iter().collect();
        top_procs.sort_unstable_by(|a, b| {
            b.memory_bytes
                .cmp(&a.memory_bytes)
                .then_with(|| b.cpu_pct.partial_cmp(&a.cpu_pct).unwrap_or(std::cmp::Ordering::Equal))
        });

        let max_mem = top_procs.first().map(|p| p.memory_bytes).unwrap_or(1).max(1);
        let row_h = dp(30.0, s);
        let mut y = rect.y + hdr_h + dp(4.0, s);
        let max_y = rect.bottom() - dp(6.0, s);

        let c_cpu = dp(58.0, s);
        let c_mem = dp(82.0, s);
        let c_bar = dp(86.0, s);
        let c_sock = dp(62.0, s);
        let c_name = (rect.width - pad * 2.0 - c_cpu - c_mem - c_bar - c_sock).max(dp(90.0, s));

        for (i, proc) in top_procs.iter().enumerate() {
            if y + row_h > max_y {
                break;
            }
            let rr = RectF::new(rect.x + dp(6.0, s), y, rect.width - dp(12.0, s), row_h);
            let act = HitAction::OverviewProcClick(proc.pid);
            let hov = self.is_hovered(&act);
            if hov {
                c.fill_round_rect(rr, dp(5.0, s), theme::BG_ELEVATED);
            } else if i % 2 == 1 {
                c.fill_round_rect(rr, dp(5.0, s), theme::BG_SURFACE_ALT);
            }

            let mut x = rect.x + pad;
            c.draw_text(
                &proc.name,
                RectF::new(x, y, c_name - dp(6.0, s), row_h),
                self.fonts.body_bold,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );
            x += c_name;

            c.draw_text(
                &format!("{:.1}%", proc.cpu_pct),
                RectF::new(x, y, c_cpu - dp(4.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                if proc.cpu_pct > 25.0 { theme::ACCENT_AMBER } else { theme::TEXT_SECONDARY },
            );
            x += c_cpu;

            c.draw_text(
                &format_bytes(proc.memory_bytes),
                RectF::new(x, y, c_mem - dp(6.0, s), row_h),
                self.fonts.mono_bold,
                self.fonts.fmt_right_mid,
                theme::TEXT_PRIMARY,
            );
            x += c_mem;

            let br = RectF::new(x + dp(4.0, s), y + (row_h - dp(6.0, s)) * 0.5, c_bar - dp(10.0, s), dp(6.0, s));
            c.fill_round_rect(br, dp(3.0, s), theme::BG_BASE);
            if proc.memory_bytes > 0 {
                let frac = (proc.memory_bytes as f64 / max_mem as f64).clamp(0.0, 1.0) as f32;
                c.fill_round_rect(
                    RectF::new(br.x, br.y, (br.width * frac).max(dp(3.0, s)), br.height),
                    dp(3.0, s),
                    theme::ACCENT_VIOLET,
                );
            }
            x += c_bar;

            let sock_txt = if proc.socket_count > 0 {
                format!("{} net", proc.socket_count)
            } else {
                String::from("—")
            };
            c.draw_text(
                &sock_txt,
                RectF::new(x, y, c_sock, row_h),
                self.fonts.tiny,
                self.fonts.fmt_right_mid,
                if proc.socket_count > 0 { theme::ACCENT_EMERALD } else { theme::TEXT_MUTED },
            );

            self.push_zone(rr, act, true, false);
            y += row_h;
        }
    }

    // ---------- TAB 2: PORTS & SOCKETS ----------

    fn filtered_sockets(&self, snap: &TelemetrySnapshot) -> Vec<usize> {
        let filter = Filter::parse(&self.search_query);
        let mut indices: Vec<usize> = snap
            .sockets
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                let pass_filter = match self.sock_filter {
                    SocketFilter::All => true,
                    SocketFilter::Listening => s.state == SocketState::Listen,
                    SocketFilter::Established => s.state == SocketState::Established,
                    SocketFilter::Tcp => s.proto.is_tcp(),
                    SocketFilter::Udp => s.proto.is_udp(),
                    SocketFilter::External => s.is_external,
                };
                if !pass_filter {
                    return false;
                }
                filter.matches_socket(s)
            })
            .map(|(i, _)| i)
            .collect();

        indices.sort_unstable_by(|&a, &b| {
            let sa = &snap.sockets[a];
            let sb = &snap.sockets[b];
            let ord = match self.sort_col {
                SortCol::Proto => sa.proto.label().cmp(sb.proto.label()),
                SortCol::LocalPort => sa.local_port.cmp(&sb.local_port),
                SortCol::Remote => sa.remote_addr.cmp(&sb.remote_addr).then_with(|| sa.remote_port.cmp(&sb.remote_port)),
                SortCol::State => sa.state.label().cmp(sb.state.label()),
                SortCol::Process => sa.process_name.to_ascii_lowercase().cmp(&sb.process_name.to_ascii_lowercase()),
                SortCol::Pid => sa.pid.cmp(&sb.pid),
                _ => sa.local_port.cmp(&sb.local_port),
            };
            if self.sort_desc { ord.reverse() } else { ord }
        });
        indices
    }

    fn draw_sockets_tab(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        let Some(snap) = self.snapshot.clone() else {
            return;
        };

        // Top Filter Pill Strip
        let pill_h = dp(26.0, s);
        let pill_y = m.body.y + m.pad;
        let mut px = m.pad;

        let filter_counts = [
            snap.sockets.len(),
            snap.count_listening,
            snap.count_established,
            snap.sockets.iter().filter(|x| x.proto.is_tcp()).count(),
            snap.count_udp,
            snap.count_external,
        ];

        for (filt, cnt) in SocketFilter::ALL.iter().zip(filter_counts.iter()) {
            let lbl = format!("{}  ({})", filt.label(), cnt);
            let pw = c.measure_text_width(&lbl, self.fonts.small_bold, self.fonts.fmt_center_mid) + dp(22.0, s);
            let pr = RectF::new(px, pill_y, pw, pill_h);
            let act = HitAction::SockFilter(*filt);
            let active = self.sock_filter == *filt;
            let hov = self.is_hovered(&act);
            let accent = match filt {
                SocketFilter::Listening => theme::ACCENT_EMERALD,
                SocketFilter::Established | SocketFilter::Tcp => theme::ACCENT_CYAN,
                SocketFilter::Udp => theme::ACCENT_VIOLET,
                SocketFilter::External => theme::ACCENT_AMBER,
                SocketFilter::All => theme::ACCENT_EMERALD,
            };
            c.fill_round_rect(
                pr,
                dp(6.0, s),
                if active {
                    theme::TEXT_PRIMARY
                } else if hov {
                    theme::BG_ELEVATED
                } else {
                    theme::BG_SURFACE
                },
            );
            c.stroke_round_rect(pr, dp(6.0, s), if active { theme::TEXT_PRIMARY } else { theme::BORDER_SUBTLE }, 1.0);
            c.draw_text(
                &lbl,
                pr,
                if active { self.fonts.small_bold } else { self.fonts.small },
                self.fonts.fmt_center_mid,
                if active { theme::TEXT_ON_LIGHT } else { theme::TEXT_SECONDARY },
            );
            let _ = accent;
            self.push_zone(pr, act, true, false);
            px += pw + dp(6.0, s);
        }

        // Main Split: Table on left, Socket Inspector on right
        let content_y = pill_y + pill_h + dp(10.0, s);
        let content_h = (m.body.bottom() - m.pad - content_y).max(80.0);
        let side_w = dp(300.0, s).min(m.body.width * 0.30).max(dp(248.0, s));
        let table_panel = RectF::new(m.pad, content_y, (m.body.width - side_w - m.pad * 3.0).max(200.0), content_h);
        let side_panel = RectF::new(table_panel.right() + m.pad, content_y, side_w, content_h);

        c.fill_round_rect(table_panel, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(table_panel, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        let rows = self.filtered_sockets(&snap);
        let sb_w = dp(12.0, s);
        let tw = table_panel.width - sb_w - dp(4.0, s);
        let hdr_h = dp(34.0, s);
        let row_h = dp(30.0, s);
        let hdr_r = RectF::new(table_panel.x + 1.0, table_panel.y + 1.0, table_panel.width - 2.0, hdr_h);
        c.fill_rect(hdr_r, theme::BG_CHROME);
        c.draw_line(table_panel.x, hdr_r.bottom(), table_panel.right(), hdr_r.bottom(), theme::BORDER_SUBTLE, 1.0);

        // Compute fixed columns first so rightmost PID is never clipped at any DPI
        let c_proto = dp(56.0, s);
        let c_port = dp(116.0, s);
        let c_local = dp(112.0, s);
        let c_state = dp(106.0, s);
        let c_pid = dp(64.0, s);
        let rem = (tw - c_proto - c_port - c_local - c_state - c_pid - dp(16.0, s)).max(dp(160.0, s));
        let c_remote = (rem * 0.50).max(dp(90.0, s));
        let c_proc = (rem - c_remote).max(dp(80.0, s));

        let headers = [
            ("Proto", c_proto, Some(SortCol::Proto), false),
            ("Port / Svc", c_port, Some(SortCol::LocalPort), false),
            ("Local Addr", c_local, None, false),
            ("Remote Peer", c_remote, Some(SortCol::Remote), false),
            ("State", c_state, Some(SortCol::State), false),
            ("Process", c_proc, Some(SortCol::Process), false),
            ("PID", c_pid, Some(SortCol::Pid), true),
        ];

        let mut cx = table_panel.x + dp(8.0, s);
        for (lbl, cw, col_opt, right) in headers {
            self.draw_table_header_cell(c, RectF::new(cx, hdr_r.y, cw - dp(6.0, s), hdr_h), lbl, col_opt, right);
            cx += cw;
        }

        let list_r = RectF::new(
            table_panel.x + 1.0,
            hdr_r.bottom() + 1.0,
            tw,
            (table_panel.bottom() - hdr_r.bottom() - 2.0).max(10.0),
        );
        self.update_scroll_metrics(list_r, table_panel.right() - sb_w - dp(2.0, s), sb_w, rows.len() as f32 * row_h);

        c.set_clip(list_r);
        let first_row = (self.scroll_y / row_h).floor().max(0.0) as usize;
        let visible = (list_r.height / row_h).ceil() as usize + 2;

        for (i, &si) in rows.iter().enumerate().skip(first_row).take(visible) {
            let y = list_r.y + i as f32 * row_h - self.scroll_y;
            let rr = RectF::new(list_r.x, y, list_r.width, row_h);
            let key = snap.sockets[si].key();
            let selected = self.selected_socket.as_ref() == Some(&key);
            let act = HitAction::SocketRow(key);
            let hov = self.is_hovered(&act);

            let bg = if selected {
                theme::BG_SELECTED
            } else if hov {
                theme::BG_ELEVATED
            } else if i % 2 == 1 {
                theme::BG_SURFACE_ALT
            } else {
                theme::BG_SURFACE
            };
            c.fill_rect(rr, bg);

            let sock = &snap.sockets[si];
            let mut x = table_panel.x + dp(8.0, s);

            // Quiet mono protocol label
            c.draw_text(
                sock.proto.label(),
                RectF::new(x, y, c_proto - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
            x += c_proto;

            // Port + quiet neutral service tag
            c.draw_text(
                &sock.local_port.to_string(),
                RectF::new(x, y, dp(48.0, s), row_h),
                self.fonts.mono_bold,
                self.fonts.fmt_left_mid,
                if sock.state == SocketState::Listen { theme::ACCENT_PRIMARY } else { theme::TEXT_PRIMARY },
            );
            if let Some(svc) = sock.service {
                let sb = RectF::new(x + dp(48.0, s), y + dp(6.0, s), dp(60.0, s), dp(18.0, s));
                c.fill_round_rect(sb, dp(4.0, s), theme::BG_ELEVATED);
                c.draw_text(svc, sb, self.fonts.tiny, self.fonts.fmt_center_mid, theme::TEXT_SECONDARY);
            }
            x += c_port;

            // Local address
            c.draw_text(
                &sock.local_addr,
                RectF::new(x, y, c_local - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
            x += c_local;

            // Remote peer
            let rem_str = if sock.remote_port > 0 {
                format!("{}:{}", sock.remote_addr, sock.remote_port)
            } else {
                sock.remote_addr.clone()
            };
            c.draw_text(
                &rem_str,
                RectF::new(x, y, c_remote - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                if sock.is_external { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED },
            );
            x += c_remote;

            // Quiet status dot + state text (no neon pill per row)
            c.fill_circle(x + dp(5.0, s), y + row_h * 0.5, dp(3.2, s), sock.state.accent());
            c.draw_text(
                sock.state.label(),
                RectF::new(x + dp(14.0, s), y, c_state - dp(18.0, s), row_h),
                self.fonts.tiny,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
            x += c_state;

            // Process name
            c.draw_text(
                &sock.process_name,
                RectF::new(x, y, c_proc - dp(6.0, s), row_h),
                self.fonts.body_bold,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );
            x += c_proc;

            // PID
            c.draw_text(
                &sock.pid.to_string(),
                RectF::new(x, y, c_pid - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                theme::TEXT_MUTED,
            );

            let y0 = rr.y.max(list_r.y);
            let y1 = rr.bottom().min(list_r.bottom());
            if y1 > y0 {
                self.push_zone(RectF::new(rr.x, y0, rr.width, y1 - y0), act, true, false);
            }
        }
        c.reset_clip();

        if rows.is_empty() {
            c.draw_text(
                "No sockets match the current filter",
                list_r,
                self.fonts.heading,
                self.fonts.fmt_center_mid,
                theme::TEXT_MUTED,
            );
        }
        self.draw_scrollbar(c);

        // Right-hand Socket Inspector Card
        let shown = match &self.selected_socket {
            Some(key) => snap.sockets.iter().find(|s| s.key() == *key),
            None => rows.first().map(|&i| &snap.sockets[i]),
        };
        self.draw_socket_inspector(c, side_panel, shown, &snap);
    }

    fn draw_socket_inspector(
        &mut self,
        c: &Canvas,
        panel: RectF,
        sock_opt: Option<&SocketEntry>,
        snap: &TelemetrySnapshot,
    ) {
        let s = self.scale;
        let pad = dp(14.0, s);
        c.fill_round_rect(panel, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(panel, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        c.draw_text(
            "Endpoint inspector",
            RectF::new(panel.x + pad, panel.y + dp(12.0, s), panel.width - pad * 2.0, dp(16.0, s)),
            self.fonts.small_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_SECONDARY,
        );

        let Some(sock) = sock_opt else {
            c.draw_text(
                if self.selected_socket.is_some() {
                    "This socket has closed"
                } else {
                    "Select a socket to inspect"
                },
                panel,
                self.fonts.small,
                self.fonts.fmt_center_mid,
                theme::TEXT_MUTED,
            );
            return;
        };

        let mut y = panel.y + dp(34.0, s);
        let w = panel.width - pad * 2.0;

        // Big port title + state badge
        let port_title = format!("{}:{}", sock.proto.label(), sock.local_port);
        c.draw_text(
            &port_title,
            RectF::new(panel.x + pad, y, w * 0.56, dp(28.0, s)),
            self.fonts.hero,
            self.fonts.fmt_left_mid,
            theme::TEXT_PRIMARY,
        );
        let sb = RectF::new(panel.right() - pad - dp(90.0, s), y + dp(4.0, s), dp(90.0, s), dp(20.0, s));
        c.fill_round_rect(sb, dp(5.0, s), theme::BG_ELEVATED);
        c.stroke_round_rect(sb, dp(5.0, s), theme::BORDER_STRONG, 1.0);
        c.draw_text(sock.state.label(), sb, self.fonts.tiny, self.fonts.fmt_center_mid, sock.state.accent());
        y += dp(36.0, s);

        let proc_info = snap.processes.iter().find(|p| p.pid == sock.pid);
        let rdns_label = if sock.is_external {
            match self.rdns.query(&sock.remote_addr, self.hwnd, self.config.redact) {
                RdnsResult::Resolved(host) => host,
                RdnsResult::Pending => String::from("Resolving PTR..."),
                RdnsResult::NoPtr => String::from("No PTR record"),
                RdnsResult::Skipped => String::from("Local / Private"),
            }
        } else {
            String::from("Local / Listening")
        };

        let kv_rows = [
            ("Process", format!("{}  (PID {})", sock.process_name, sock.pid)),
            ("Service", sock.service.unwrap_or("Custom / Ephemeral").to_string()),
            ("Local endpoint", format!("{}:{}", sock.local_addr, sock.local_port)),
            (
                "Remote peer",
                if sock.remote_port > 0 {
                    format!("{}:{}", sock.remote_addr, sock.remote_port)
                } else {
                    String::from("Any / Listening")
                },
            ),
            ("Reverse DNS", rdns_label),
            (
                "Memory",
                proc_info
                    .map(|p| format!("{}  •  {} threads", format_bytes(p.memory_bytes), p.threads))
                    .unwrap_or_else(|| String::from("Protected / Kernel")),
            ),
            (
                "Executable",
                if sock.exe_path.is_empty() {
                    String::from("System / Protected")
                } else {
                    sock.exe_path.clone()
                },
            ),
        ];

        let card_h = dp(35.0, s);
        for (k, v) in kv_rows {
            if y + card_h > panel.bottom() - dp(104.0, s) {
                break;
            }
            let r = RectF::new(panel.x + pad, y, w, card_h);
            c.fill_round_rect(r, dp(6.0, s), theme::BG_BASE);
            c.draw_text(
                k,
                RectF::new(r.x + dp(9.0, s), r.y + dp(2.0, s), r.width - dp(16.0, s), dp(13.0, s)),
                self.fonts.tiny,
                self.fonts.fmt_left_mid,
                theme::TEXT_MUTED,
            );
            c.draw_text(
                &v,
                RectF::new(r.x + dp(9.0, s), r.y + dp(16.0, s), r.width - dp(16.0, s), dp(16.0, s)),
                self.fonts.small_bold,
                if k == "Executable" {
                    self.fonts.fmt_path_mid
                } else {
                    self.fonts.fmt_left_mid
                },
                if k == "Reverse DNS" && sock.is_external {
                    theme::ACCENT_CYAN
                } else {
                    theme::TEXT_PRIMARY
                },
            );
            y += card_h + dp(5.0, s);
        }

        // Action Buttons anchored cleanly at bottom of Inspector
        let btn_h = dp(30.0, s);
        let gap = dp(7.0, s);
        let half_w = (w - gap) * 0.5;
        let row2_y = panel.bottom() - pad - btn_h;
        let row1_y = row2_y - gap - btn_h;

        // Row 1: Open Browser (if HTTP listening) or Filter PID | Copy Endpoint
        if sock.state == SocketState::Listen && is_http_launchable_port(sock.local_port) {
            self.draw_button(
                c,
                RectF::new(panel.x + pad, row1_y, half_w, btn_h),
                "Open Browser",
                &HitAction::LaunchPort(sock.local_port),
                Some(theme::ACCENT_EMERALD),
            );
        } else {
            self.draw_button(
                c,
                RectF::new(panel.x + pad, row1_y, half_w, btn_h),
                "Filter PID",
                &HitAction::ActionFilterPid(sock.pid),
                Some(theme::ACCENT_CYAN),
            );
        }
        self.draw_button(
            c,
            RectF::new(panel.x + pad + half_w + gap, row1_y, half_w, btn_h),
            "Copy Info",
            &HitAction::ActionCopy(sock.endpoint_string()),
            None,
        );

        // Row 2: Reveal Exe | End Process
        if !sock.exe_path.is_empty() {
            self.draw_button(
                c,
                RectF::new(panel.x + pad, row2_y, half_w, btn_h),
                "Reveal Exe",
                &HitAction::ActionReveal(sock.exe_path.clone()),
                None,
            );
        } else {
            self.draw_button(
                c,
                RectF::new(panel.x + pad, row2_y, half_w, btn_h),
                "Copy PID",
                &HitAction::ActionCopy(sock.pid.to_string()),
                None,
            );
        }
        self.draw_button(
            c,
            RectF::new(panel.x + pad + half_w + gap, row2_y, half_w, btn_h),
            "End Process",
            &HitAction::ActionKill(sock.pid),
            Some(theme::ACCENT_ROSE),
        );
    }

    // ---------- TAB 3: PROCESSES ----------

    fn draw_processes_tab(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        let Some(snap) = self.snapshot.clone() else {
            return;
        };

        let panel = RectF::new(m.pad, m.body.y + m.pad, m.body.width - m.pad * 2.0, m.body.height - m.pad * 2.0);
        c.fill_round_rect(panel, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(panel, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        let filter = Filter::parse(&self.search_query);
        let mut rows: Vec<usize> = snap
            .processes
            .iter()
            .enumerate()
            .filter(|(_, p)| filter.matches_process(p, &snap.sockets))
            .map(|(i, _)| i)
            .collect();

        rows.sort_unstable_by(|&a, &b| {
            let pa = &snap.processes[a];
            let pb = &snap.processes[b];
            let ord = match self.sort_col {
                SortCol::Process => pa.name.to_ascii_lowercase().cmp(&pb.name.to_ascii_lowercase()),
                SortCol::Pid => pa.pid.cmp(&pb.pid),
                SortCol::Cpu => pa.cpu_pct.partial_cmp(&pb.cpu_pct).unwrap_or(std::cmp::Ordering::Equal),
                SortCol::Sockets => pa.socket_count.cmp(&pb.socket_count),
                SortCol::Threads => pa.threads.cmp(&pb.threads),
                _ => pa.memory_bytes.cmp(&pb.memory_bytes),
            };
            if self.sort_desc { ord.reverse() } else { ord }
        });

        let sb_w = dp(12.0, s);
        let tw = panel.width - sb_w - dp(4.0, s);
        let hdr_h = dp(34.0, s);
        let row_h = dp(31.0, s);
        let hdr_r = RectF::new(panel.x + 1.0, panel.y + 1.0, panel.width - 2.0, hdr_h);
        c.fill_rect(hdr_r, theme::BG_CHROME);
        c.draw_line(panel.x, hdr_r.bottom(), panel.right(), hdr_r.bottom(), theme::BORDER_SUBTLE, 1.0);

        let c_name = dp(200.0, s);
        let c_pid = dp(70.0, s);
        let c_cpu = dp(86.0, s);
        let c_mem = dp(164.0, s);
        let c_sock = dp(92.0, s);
        let c_thr = dp(74.0, s);
        let c_path = (tw - c_name - c_pid - c_cpu - c_mem - c_sock - c_thr - dp(16.0, s)).max(dp(120.0, s));

        let headers = [
            ("Process", c_name, Some(SortCol::Process), false),
            ("PID", c_pid, Some(SortCol::Pid), true),
            ("CPU %", c_cpu, Some(SortCol::Cpu), true),
            ("Working Set Memory", c_mem, Some(SortCol::Memory), false),
            ("Sockets", c_sock, Some(SortCol::Sockets), true),
            ("Threads", c_thr, Some(SortCol::Threads), true),
            ("Executable Path", c_path, None, false),
        ];
        let mut cx = panel.x + dp(10.0, s);
        for (lbl, cw, col_opt, right) in headers {
            self.draw_table_header_cell(c, RectF::new(cx, hdr_r.y, cw - dp(8.0, s), hdr_h), lbl, col_opt, right);
            cx += cw;
        }

        let list_r = RectF::new(panel.x + 1.0, hdr_r.bottom() + 1.0, tw, (panel.bottom() - hdr_r.bottom() - 2.0).max(10.0));
        self.update_scroll_metrics(list_r, panel.right() - sb_w - dp(2.0, s), sb_w, rows.len() as f32 * row_h);

        let max_mem = snap.processes.iter().map(|p| p.memory_bytes).max().unwrap_or(1).max(1);

        c.set_clip(list_r);
        let first_row = (self.scroll_y / row_h).floor().max(0.0) as usize;
        let visible = (list_r.height / row_h).ceil() as usize + 2;

        for (i, &pi) in rows.iter().enumerate().skip(first_row).take(visible) {
            let y = list_r.y + i as f32 * row_h - self.scroll_y;
            let rr = RectF::new(list_r.x, y, list_r.width, row_h);
            let proc = &snap.processes[pi];
            let act = HitAction::ProcessRow(proc.pid);
            let selected = self.selected_pid == Some(proc.pid);
            let hov = self.is_hovered(&act);

            let bg = if selected {
                theme::BG_SELECTED
            } else if hov {
                theme::BG_ELEVATED
            } else if i % 2 == 1 {
                theme::BG_SURFACE_ALT
            } else {
                theme::BG_SURFACE
            };
            c.fill_rect(rr, bg);

            let mut x = panel.x + dp(10.0, s);
            c.draw_text(
                &proc.name,
                RectF::new(x, y, c_name - dp(8.0, s), row_h),
                self.fonts.body_bold,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );
            x += c_name;

            c.draw_text(
                &proc.pid.to_string(),
                RectF::new(x, y, c_pid - dp(8.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                theme::TEXT_MUTED,
            );
            x += c_pid;

            c.draw_text(
                &format!("{:.1}%", proc.cpu_pct),
                RectF::new(x, y, c_cpu - dp(10.0, s), row_h),
                self.fonts.mono_bold,
                self.fonts.fmt_right_mid,
                if proc.cpu_pct > 25.0 {
                    theme::ACCENT_AMBER
                } else if proc.cpu_pct > 0.5 {
                    theme::ACCENT_EMERALD
                } else {
                    theme::TEXT_SECONDARY
                },
            );
            x += c_cpu;

            // Memory size + bar
            let mem_txt_w = dp(74.0, s);
            c.draw_text(
                &format_bytes(proc.memory_bytes),
                RectF::new(x, y, mem_txt_w, row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );
            let br = RectF::new(x + mem_txt_w + dp(4.0, s), y + (row_h - dp(6.0, s)) * 0.5, (c_mem - mem_txt_w - dp(14.0, s)).max(20.0), dp(6.0, s));
            c.fill_round_rect(br, dp(3.0, s), theme::BG_BASE);
            if proc.memory_bytes > 0 {
                let frac = (proc.memory_bytes as f64 / max_mem as f64).clamp(0.0, 1.0) as f32;
                c.fill_round_rect(
                    RectF::new(br.x, br.y, (br.width * frac).max(dp(2.5, s)), br.height),
                    dp(3.0, s),
                    theme::ACCENT_VIOLET,
                );
            }
            x += c_mem;

            // Quiet mono socket count (no glowing pill per row)
            if proc.socket_count > 0 {
                c.draw_text(
                    &format!("{} open", proc.socket_count),
                    RectF::new(x, y, c_sock - dp(8.0, s), row_h),
                    self.fonts.mono,
                    self.fonts.fmt_right_mid,
                    theme::ACCENT_PRIMARY,
                );
            } else {
                c.draw_text(
                    "—",
                    RectF::new(x, y, c_sock - dp(8.0, s), row_h),
                    self.fonts.small,
                    self.fonts.fmt_right_mid,
                    theme::TEXT_MUTED,
                );
            }
            x += c_sock;

            c.draw_text(
                &proc.threads.to_string(),
                RectF::new(x, y, c_thr - dp(10.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                theme::TEXT_SECONDARY,
            );
            x += c_thr;

            c.draw_text(
                if proc.exe_path.is_empty() { "System / Protected" } else { &proc.exe_path },
                RectF::new(x, y, c_path - dp(8.0, s), row_h),
                self.fonts.small,
                self.fonts.fmt_path_mid,
                theme::TEXT_MUTED,
            );

            let y0 = rr.y.max(list_r.y);
            let y1 = rr.bottom().min(list_r.bottom());
            if y1 > y0 {
                self.push_zone(RectF::new(rr.x, y0, rr.width, y1 - y0), act, true, false);
            }
        }
        c.reset_clip();

        self.draw_scrollbar(c);
    }

    // ---------- TAB 4: INTERFACES & LOCALHOST LAUNCHER ----------

    fn draw_interfaces_tab(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        let Some(snap) = self.snapshot.clone() else {
            return;
        };

        let pad = m.pad;
        let gap = dp(10.0, s);
        let inner_w = m.body.width - pad * 2.0;

        let max_cards = 4;
        let mut y = m.body.y + pad;
        c.draw_text(
            &if snap.interfaces.len() > max_cards {
                format!("Network interfaces  •  {} of {} shown, busiest first", max_cards, snap.interfaces.len())
            } else {
                format!("Network interfaces  •  {}", snap.interfaces.len())
            },
            RectF::new(pad, y, inner_w, dp(18.0, s)),
            self.fonts.small_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_SECONDARY,
        );
        y += dp(24.0, s);

        let cols = if inner_w > dp(740.0, s) { 2 } else { 1 };
        let card_w = (inner_w - gap * (cols - 1) as f32) / cols as f32;
        let card_h = dp(112.0, s);

        let shown = snap.interfaces.len().min(max_cards);
        for (i, nic) in snap.interfaces.iter().take(shown).enumerate() {
            let col = i % cols;
            let row = i / cols;
            let cx = pad + col as f32 * (card_w + gap);
            let cy = y + row as f32 * (card_h + gap);
            let r = RectF::new(cx, cy, card_w, card_h);
            c.fill_round_rect(r, dp(12.0, s), theme::BG_SURFACE);
            c.stroke_round_rect(r, dp(12.0, s), theme::BORDER_SUBTLE, 1.0);

            let p = dp(14.0, s);
            let status_col = if nic.is_up { theme::ACCENT_EMERALD } else { theme::ACCENT_SLATE };
            c.fill_circle(r.right() - p - dp(38.0, s), r.y + dp(20.0, s), dp(3.5, s), status_col);
            c.draw_text(
                if nic.is_up { "Up" } else { "Down" },
                RectF::new(r.right() - p - dp(30.0, s), r.y + dp(11.0, s), dp(30.0, s), dp(18.0, s)),
                self.fonts.small,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );

            c.draw_text(
                &nic.name,
                RectF::new(r.x + p, r.y + dp(10.0, s), r.width - p * 2.0 - dp(62.0, s), dp(20.0, s)),
                self.fonts.heading,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );

            let meta = format!(
                "{}  •  Link {}  •  MAC {}  •  {} errors",
                nic.kind,
                format_link_speed(nic.speed_bps),
                nic.mac,
                nic.errors
            );
            c.draw_text(
                &meta,
                RectF::new(r.x + p, r.y + dp(30.0, s), r.width - p * 2.0, dp(16.0, s)),
                self.fonts.small,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );

            // 4-column metric strip inside adapter card
            let my = r.y + dp(52.0, s);
            let mh = r.bottom() - dp(10.0, s) - my;
            let mw = (r.width - p * 2.0 - dp(18.0, s)) / 4.0;
            let metrics = [
                ("RX rate", format_rate(nic.rx_bps), theme::TEXT_PRIMARY),
                ("TX rate", format_rate(nic.tx_bps), theme::ACCENT_PRIMARY),
                ("Total RX", format_bytes(nic.total_rx), theme::TEXT_PRIMARY),
                ("Total TX", format_bytes(nic.total_tx), theme::TEXT_PRIMARY),
            ];
            for (k_i, (k, v, col)) in metrics.iter().enumerate() {
                let mr = RectF::new(r.x + p + k_i as f32 * (mw + dp(6.0, s)), my, mw, mh);
                c.fill_round_rect(mr, dp(6.0, s), theme::BG_BASE);
                c.draw_text(
                    k,
                    RectF::new(mr.x + dp(8.0, s), mr.y + dp(4.0, s), mr.width - dp(12.0, s), dp(13.0, s)),
                    self.fonts.tiny,
                    self.fonts.fmt_left_mid,
                    theme::TEXT_MUTED,
                );
                c.draw_text(
                    v,
                    RectF::new(mr.x + dp(8.0, s), mr.y + dp(20.0, s), mr.width - dp(12.0, s), dp(20.0, s)),
                    self.fonts.small_bold,
                    self.fonts.fmt_left_mid,
                    *col,
                );
            }
        }

        let adapter_rows = (shown + cols - 1) / cols;
        let deck_y = y + adapter_rows as f32 * (card_h + gap) + dp(8.0, s);
        let deck_h = (m.body.bottom() - pad - deck_y).max(dp(90.0, s));
        let deck = RectF::new(pad, deck_y, inner_w, deck_h);

        // Bottom section: Quick-Launch Localhost / Listening Services Deck
        c.fill_round_rect(deck, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(deck, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);
        let dp_pad = dp(14.0, s);
        c.draw_text(
            "Listening services  •  Click any HTTP port to open in browser, or any service to inspect",
            RectF::new(deck.x + dp_pad, deck.y + dp(10.0, s), deck.width - dp_pad * 2.0, dp(16.0, s)),
            self.fonts.small_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_SECONDARY,
        );

        let mut seen_ports = Vec::new();
        let mut tiles = Vec::new();
        for sock in &snap.sockets {
            if sock.state == SocketState::Listen && !seen_ports.contains(&sock.local_port) {
                seen_ports.push(sock.local_port);
                tiles.push(sock);
            }
        }

        let tile_w = dp(178.0, s);
        let tile_h = dp(52.0, s);
        let mut tx = deck.x + dp_pad;
        let mut ty = deck.y + dp(34.0, s);

        for sock in tiles {
            if tx + tile_w > deck.right() - dp_pad {
                tx = deck.x + dp_pad;
                ty += tile_h + dp(8.0, s);
            }
            if ty + tile_h > deck.bottom() - dp(10.0, s) {
                break;
            }
            let tr = RectF::new(tx, ty, tile_w, tile_h);
            let is_web = is_http_launchable_port(sock.local_port);
            let act = if is_web {
                HitAction::LaunchPort(sock.local_port)
            } else {
                HitAction::OverviewPortClick(sock.local_port)
            };
            let hov = self.is_hovered(&act);
            c.fill_round_rect(tr, dp(8.0, s), if hov { theme::BG_ELEVATED } else { theme::BG_BASE });
            c.stroke_round_rect(
                tr,
                dp(8.0, s),
                if hov { theme::ACCENT_PRIMARY } else { theme::BORDER_SUBTLE },
                1.0,
            );
            c.draw_text(
                &format!(":{}", sock.local_port),
                RectF::new(tr.x + dp(10.0, s), tr.y + dp(6.0, s), dp(64.0, s), dp(20.0, s)),
                self.fonts.heading,
                self.fonts.fmt_left_mid,
                if is_web { theme::ACCENT_PRIMARY } else { theme::TEXT_PRIMARY },
            );
            if let Some(svc) = sock.service {
                c.draw_text(
                    svc,
                    RectF::new(tr.right() - dp(84.0, s), tr.y + dp(7.0, s), dp(74.0, s), dp(18.0, s)),
                    self.fonts.tiny,
                    self.fonts.fmt_right_mid,
                    theme::TEXT_SECONDARY,
                );
            }
            c.draw_text(
                &sock.process_name,
                RectF::new(tr.x + dp(10.0, s), tr.y + dp(28.0, s), tr.width - dp(20.0, s), dp(16.0, s)),
                self.fonts.small,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
            self.push_zone(tr, act, true, false);
            tx += tile_w + dp(8.0, s);
        }
    }

    // ---------- TAB 5: LIVE ACTIVITY FEED ----------

    fn draw_activity_tab(&mut self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        let pill_h = dp(26.0, s);
        let pill_y = m.body.y + m.pad;
        let mut px = m.pad;

        let all_events: Vec<ActivityEvent> = self.activity.events().iter().cloned().collect();
        let counts = [
            all_events.len(),
            all_events.iter().filter(|e| e.kind.is_listening()).count(),
            all_events.iter().filter(|e| e.is_external).count(),
            all_events.iter().filter(|e| e.kind.is_open()).count(),
            all_events.iter().filter(|e| e.kind.is_closed()).count(),
        ];

        for (filt, cnt) in ActivityFilter::ALL.iter().zip(counts.iter()) {
            let lbl = format!("{}  ({})", filt.label(), cnt);
            let pw = c.measure_text_width(&lbl, self.fonts.small_bold, self.fonts.fmt_center_mid) + dp(22.0, s);
            let pr = RectF::new(px, pill_y, pw, pill_h);
            let act = HitAction::ActivityFilter(*filt);
            let active = self.activity_filter == *filt;
            let hov = self.is_hovered(&act);
            c.fill_round_rect(
                pr,
                dp(6.0, s),
                if active {
                    theme::TEXT_PRIMARY
                } else if hov {
                    theme::BG_ELEVATED
                } else {
                    theme::BG_SURFACE
                },
            );
            c.stroke_round_rect(pr, dp(6.0, s), if active { theme::TEXT_PRIMARY } else { theme::BORDER_SUBTLE }, 1.0);
            c.draw_text(
                &lbl,
                pr,
                if active { self.fonts.small_bold } else { self.fonts.small },
                self.fonts.fmt_center_mid,
                if active { theme::TEXT_ON_LIGHT } else { theme::TEXT_SECONDARY },
            );
            self.push_zone(pr, act, true, false);
            px += pw + dp(6.0, s);
        }

        // Right-aligned Clear button + recorded counter
        let clr_w = dp(86.0, s);
        let clr_r = RectF::new(m.body.width - m.pad - clr_w, pill_y, clr_w, pill_h);
        self.draw_button(c, clr_r, "Clear Feed", &HitAction::ActivityClear, None);

        let rec_txt = format!("{} transitions observed (rolling 500)", format_count(self.activity.total_recorded()));
        let rec_w = dp(260.0, s);
        if clr_r.x - rec_w - dp(12.0, s) > px {
            c.draw_text(
                &rec_txt,
                RectF::new(clr_r.x - rec_w - dp(10.0, s), pill_y, rec_w, pill_h),
                self.fonts.tiny,
                self.fonts.fmt_right_mid,
                theme::TEXT_MUTED,
            );
        }

        let content_y = pill_y + pill_h + dp(10.0, s);
        let content_h = (m.body.bottom() - m.pad - content_y).max(80.0);
        let side_w = dp(300.0, s).min(m.body.width * 0.30).max(dp(248.0, s));
        let table_panel = RectF::new(m.pad, content_y, (m.body.width - side_w - m.pad * 3.0).max(200.0), content_h);
        let side_panel = RectF::new(table_panel.right() + m.pad, content_y, side_w, content_h);

        c.fill_round_rect(table_panel, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(table_panel, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        let filter = Filter::parse(&self.search_query);
        let filtered: Vec<&ActivityEvent> = all_events
            .iter()
            .filter(|ev| self.activity_filter.matches(ev) && filter.matches_activity(ev))
            .collect();

        let sb_w = dp(12.0, s);
        let tw = table_panel.width - sb_w - dp(4.0, s);
        let hdr_h = dp(34.0, s);
        let row_h = dp(30.0, s);
        let hdr_r = RectF::new(table_panel.x + 1.0, table_panel.y + 1.0, table_panel.width - 2.0, hdr_h);
        c.fill_rect(hdr_r, theme::BG_CHROME);
        c.draw_line(table_panel.x, hdr_r.bottom(), table_panel.right(), hdr_r.bottom(), theme::BORDER_SUBTLE, 1.0);

        let c_time = dp(74.0, s);
        let c_ev = dp(112.0, s);
        let c_proto = dp(52.0, s);
        let c_port = dp(108.0, s);
        let c_pid = dp(60.0, s);
        let rem = (tw - c_time - c_ev - c_proto - c_port - c_pid - dp(16.0, s)).max(dp(140.0, s));
        let c_remote = (rem * 0.54).max(dp(84.0, s));
        let c_proc = (rem - c_remote).max(dp(72.0, s));

        let headers = [
            ("Time", c_time, false),
            ("Event", c_ev, false),
            ("Proto", c_proto, false),
            ("Local Port", c_port, false),
            ("Remote Peer", c_remote, false),
            ("Process", c_proc, false),
            ("PID", c_pid, true),
        ];
        let mut cx = table_panel.x + dp(8.0, s);
        for (lbl, cw, right) in headers {
            self.draw_table_header_cell(c, RectF::new(cx, hdr_r.y, cw - dp(6.0, s), hdr_h), lbl, None, right);
            cx += cw;
        }

        let list_r = RectF::new(
            table_panel.x + 1.0,
            hdr_r.bottom() + 1.0,
            tw,
            (table_panel.bottom() - hdr_r.bottom() - 2.0).max(10.0),
        );
        self.update_scroll_metrics(list_r, table_panel.right() - sb_w - dp(2.0, s), sb_w, filtered.len() as f32 * row_h);

        c.set_clip(list_r);
        let first_row = (self.scroll_y / row_h).floor().max(0.0) as usize;
        let visible = (list_r.height / row_h).ceil() as usize + 2;

        for (i, ev) in filtered.iter().enumerate().skip(first_row).take(visible) {
            let y = list_r.y + i as f32 * row_h - self.scroll_y;
            let rr = RectF::new(list_r.x, y, list_r.width, row_h);
            let act = HitAction::ActivityRow(ev.id);
            let selected = self.selected_activity == Some(ev.id);
            let hov = self.is_hovered(&act);

            let bg = if selected {
                theme::BG_SELECTED
            } else if hov {
                theme::BG_ELEVATED
            } else if i % 2 == 1 {
                theme::BG_SURFACE_ALT
            } else {
                theme::BG_SURFACE
            };
            c.fill_rect(rr, bg);

            let mut x = table_panel.x + dp(8.0, s);
            c.draw_text(
                &ev.timestamp,
                RectF::new(x, y, c_time - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                theme::TEXT_MUTED,
            );
            x += c_time;

            c.fill_circle(x + dp(5.0, s), y + row_h * 0.5, dp(3.2, s), ev.kind.accent());
            c.draw_text(
                ev.kind.label(),
                RectF::new(x + dp(14.0, s), y, c_ev - dp(18.0, s), row_h),
                self.fonts.tiny,
                self.fonts.fmt_left_mid,
                ev.kind.accent(),
            );
            x += c_ev;

            c.draw_text(
                ev.proto.label(),
                RectF::new(x, y, c_proto - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
            x += c_proto;

            c.draw_text(
                &format!(":{}", ev.local_port),
                RectF::new(x, y, dp(52.0, s), row_h),
                self.fonts.mono_bold,
                self.fonts.fmt_left_mid,
                if ev.kind.is_listening() { theme::ACCENT_PRIMARY } else { theme::TEXT_PRIMARY },
            );
            if let Some(svc) = ev.service {
                let sb = RectF::new(x + dp(52.0, s), y + dp(6.0, s), dp(50.0, s), dp(18.0, s));
                c.fill_round_rect(sb, dp(4.0, s), theme::BG_ELEVATED);
                c.draw_text(svc, sb, self.fonts.tiny, self.fonts.fmt_center_mid, theme::TEXT_SECONDARY);
            }
            x += c_port;

            let rem_str = if ev.remote_port > 0 {
                format!("{}:{}", ev.remote_addr, ev.remote_port)
            } else {
                ev.remote_addr.clone()
            };
            c.draw_text(
                &rem_str,
                RectF::new(x, y, c_remote - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_left_mid,
                if ev.is_external { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED },
            );
            x += c_remote;

            c.draw_text(
                &ev.process_name,
                RectF::new(x, y, c_proc - dp(6.0, s), row_h),
                self.fonts.body_bold,
                self.fonts.fmt_left_mid,
                theme::TEXT_PRIMARY,
            );
            x += c_proc;

            c.draw_text(
                &ev.pid.to_string(),
                RectF::new(x, y, c_pid - dp(6.0, s), row_h),
                self.fonts.mono,
                self.fonts.fmt_right_mid,
                theme::TEXT_MUTED,
            );

            let y0 = rr.y.max(list_r.y);
            let y1 = rr.bottom().min(list_r.bottom());
            if y1 > y0 {
                self.push_zone(RectF::new(rr.x, y0, rr.width, y1 - y0), act, true, false);
            }
        }
        c.reset_clip();

        if filtered.is_empty() {
            let msg = if all_events.is_empty() {
                "Watching live socket transitions — new ports and connections appear here"
            } else {
                "No activity events match the current filter"
            };
            c.draw_text(
                msg,
                list_r,
                self.fonts.body,
                self.fonts.fmt_center_mid,
                theme::TEXT_MUTED,
            );
        }
        self.draw_scrollbar(c);

        let shown = self
            .selected_activity
            .and_then(|id| filtered.iter().copied().find(|e| e.id == id))
            .or_else(|| filtered.first().copied());
        self.draw_activity_inspector(c, side_panel, shown);
    }

    fn draw_activity_inspector(&mut self, c: &Canvas, panel: RectF, ev_opt: Option<&ActivityEvent>) {
        let s = self.scale;
        let pad = dp(14.0, s);
        c.fill_round_rect(panel, dp(10.0, s), theme::BG_SURFACE);
        c.stroke_round_rect(panel, dp(10.0, s), theme::BORDER_SUBTLE, 1.0);

        c.draw_text(
            "Event inspector",
            RectF::new(panel.x + pad, panel.y + dp(12.0, s), panel.width - pad * 2.0, dp(16.0, s)),
            self.fonts.small_bold,
            self.fonts.fmt_left_mid,
            theme::TEXT_SECONDARY,
        );

        let Some(ev) = ev_opt else {
            c.draw_text(
                "Select an event to inspect",
                panel,
                self.fonts.small,
                self.fonts.fmt_center_mid,
                theme::TEXT_MUTED,
            );
            return;
        };

        let mut y = panel.y + dp(34.0, s);
        let w = panel.width - pad * 2.0;

        let title = format!("{}:{}", ev.proto.label(), ev.local_port);
        c.draw_text(&title, RectF::new(panel.x + pad, y, w * 0.50, dp(28.0, s)), self.fonts.hero, self.fonts.fmt_left_mid, theme::TEXT_PRIMARY);
        let sb = RectF::new(panel.right() - pad - dp(108.0, s), y + dp(4.0, s), dp(108.0, s), dp(20.0, s));
        c.fill_round_rect(sb, dp(5.0, s), theme::BG_ELEVATED);
        c.stroke_round_rect(sb, dp(5.0, s), theme::BORDER_STRONG, 1.0);
        c.draw_text(ev.kind.label(), sb, self.fonts.tiny, self.fonts.fmt_center_mid, ev.kind.accent());
        y += dp(36.0, s);

        let rdns_label = if ev.is_external {
            match self.rdns.query(&ev.remote_addr, self.hwnd, self.config.redact) {
                RdnsResult::Resolved(host) => host,
                RdnsResult::Pending => String::from("Resolving PTR..."),
                RdnsResult::NoPtr => String::from("No PTR record"),
                RdnsResult::Skipped => String::from("Local / Private"),
            }
        } else {
            String::from("Local / Listening")
        };

        let kv_rows = [
            ("Observed at", ev.timestamp.clone()),
            ("Process", format!("{}  (PID {})", ev.process_name, ev.pid)),
            ("Local endpoint", format!("{}:{}", ev.local_addr, ev.local_port)),
            (
                "Remote peer",
                if ev.remote_port > 0 {
                    format!("{}:{}", ev.remote_addr, ev.remote_port)
                } else {
                    String::from("Any / Listening")
                },
            ),
            ("Reverse DNS", rdns_label),
            (
                "Executable",
                if ev.exe_path.is_empty() {
                    String::from("System / Protected")
                } else {
                    ev.exe_path.clone()
                },
            ),
        ];

        let card_h = dp(36.0, s);
        for (k, v) in kv_rows {
            if y + card_h > panel.bottom() - dp(104.0, s) {
                break;
            }
            let r = RectF::new(panel.x + pad, y, w, card_h);
            c.fill_round_rect(r, dp(6.0, s), theme::BG_BASE);
            c.draw_text(k, RectF::new(r.x + dp(9.0, s), r.y + dp(2.0, s), r.width - dp(16.0, s), dp(13.0, s)), self.fonts.tiny, self.fonts.fmt_left_mid, theme::TEXT_MUTED);
            c.draw_text(
                &v,
                RectF::new(r.x + dp(9.0, s), r.y + dp(17.0, s), r.width - dp(16.0, s), dp(16.0, s)),
                self.fonts.small_bold,
                if k == "Executable" { self.fonts.fmt_path_mid } else { self.fonts.fmt_left_mid },
                if k == "Reverse DNS" && ev.is_external { theme::ACCENT_CYAN } else { theme::TEXT_PRIMARY },
            );
            y += card_h + dp(5.0, s);
        }

        let btn_h = dp(30.0, s);
        let gap = dp(7.0, s);
        let half_w = (w - gap) * 0.5;
        let row2_y = panel.bottom() - pad - btn_h;
        let row1_y = row2_y - gap - btn_h;

        self.draw_button(
            c,
            RectF::new(panel.x + pad, row1_y, half_w, btn_h),
            "Filter PID",
            &HitAction::ActionFilterPid(ev.pid),
            Some(theme::ACCENT_CYAN),
        );
        self.draw_button(
            c,
            RectF::new(panel.x + pad + half_w + gap, row1_y, half_w, btn_h),
            "Copy Event",
            &HitAction::ActionCopy(ev.summary_line()),
            None,
        );
        if !ev.exe_path.is_empty() {
            self.draw_button(
                c,
                RectF::new(panel.x + pad, row2_y, half_w, btn_h),
                "Reveal Exe",
                &HitAction::ActionReveal(ev.exe_path.clone()),
                None,
            );
        } else {
            self.draw_button(
                c,
                RectF::new(panel.x + pad, row2_y, half_w, btn_h),
                "Copy PID",
                &HitAction::ActionCopy(ev.pid.to_string()),
                None,
            );
        }
        self.draw_button(
            c,
            RectF::new(panel.x + pad + half_w + gap, row2_y, half_w, btn_h),
            "End Process",
            &HitAction::ActionKill(ev.pid),
            Some(theme::ACCENT_ROSE),
        );
    }

    fn draw_table_header_cell(
        &mut self,
        c: &Canvas,
        hr: RectF,
        lbl: &str,
        col_opt: Option<SortCol>,
        right: bool,
    ) {
        let s = self.scale;
        let is_sorted = col_opt == Some(self.sort_col);
        let chev_sp = if is_sorted { dp(14.0, s) } else { 0.0 };
        let txt_r = if right {
            RectF::new(hr.x, hr.y, (hr.width - chev_sp).max(10.0), hr.height)
        } else {
            hr
        };
        c.draw_text(
            lbl,
            txt_r,
            self.fonts.small_bold,
            if right { self.fonts.fmt_right_mid } else { self.fonts.fmt_left_mid },
            if is_sorted { theme::ACCENT_PRIMARY } else { theme::TEXT_SECONDARY },
        );
        if is_sorted {
            let chev_x = if right {
                hr.right() - dp(5.0, s)
            } else {
                let tw = c.measure_text_width(lbl, self.fonts.small_bold, self.fonts.fmt_left_mid);
                (hr.x + tw + dp(8.0, s)).min(hr.right() - dp(5.0, s))
            };
            c.draw_sort_chevron(chev_x, hr.y + hr.height * 0.5, dp(9.0, s), self.sort_desc, theme::ACCENT_PRIMARY);
        }
        if let Some(ck) = col_opt {
            self.push_zone(hr, HitAction::SortHeader(ck), true, false);
        }
    }

    fn update_scroll_metrics(&mut self, list_r: RectF, sb_x: f32, sb_w: f32, content_h: f32) {
        let max_scroll = (content_h - list_r.height).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);

        let track = RectF::new(sb_x, list_r.y + 4.0, sb_w - 2.0, (list_r.height - 8.0).max(16.0));
        let thumb = if max_scroll > 0.5 {
            let ratio = (list_r.height / content_h).clamp(0.08, 1.0);
            let th = (track.height * ratio).max(dp(28.0, self.scale));
            let travel = (track.height - th).max(1.0);
            let ty = track.y + (self.scroll_y / max_scroll) * travel;
            RectF::new(track.x + 1.0, ty, (track.width - 2.0).max(4.0), th)
        } else {
            RectF::default()
        };

        self.scroll_info = ScrollInfo {
            track,
            thumb,
            max_scroll,
            view_height: list_r.height,
        };
    }

    fn draw_scrollbar(&mut self, c: &Canvas) {
        let s = self.scale;
        if self.scroll_info.max_scroll <= 0.5 {
            return;
        }
        c.fill_round_rect(self.scroll_info.track, dp(4.0, s), theme::BG_BASE);
        let col = if self.dragging_scroll {
            theme::ACCENT_PRIMARY
        } else if self.is_hovered(&HitAction::ScrollbarTrack) {
            theme::BORDER_STRONG
        } else {
            theme::BORDER_SUBTLE
        };
        c.fill_round_rect(self.scroll_info.thumb, dp(4.0, s), col);
        self.push_zone(self.scroll_info.track, HitAction::ScrollbarTrack, true, false);
    }

    fn draw_status_bar(&self, c: &Canvas, m: &LayoutMetrics) {
        let s = self.scale;
        c.fill_rect(m.status_bar, theme::BG_CHROME);
        c.draw_line(0.0, m.status_bar.y, m.status_bar.width, m.status_bar.y, theme::BORDER_SUBTLE, 1.0);

        let pad = dp(14.0, s);
        let left_w = m.status_bar.width * 0.58;

        if let Some(toast) = &self.toast {
            c.fill_circle(pad + dp(4.0, s), m.status_bar.y + m.status_bar.height * 0.5, dp(4.0, s), toast.color);
            c.draw_text(
                &toast.message,
                RectF::new(pad + dp(14.0, s), m.status_bar.y, left_w, m.status_bar.height),
                self.fonts.small_bold,
                self.fonts.fmt_left_mid,
                toast.color,
            );
        } else if let Some(snap) = &self.snapshot {
            let hrs = snap.uptime_secs / 3600;
            let mins = (snap.uptime_secs % 3600) / 60;
            let info = format!(
                "{} sockets ({} listening, {} established)  •  {} processes  •  Uptime {}h {}m  •  Sample #{}",
                format_count(snap.sockets.len() as u64),
                snap.count_listening,
                snap.count_established,
                snap.processes.len(),
                hrs,
                mins,
                snap.tick
            );
            c.draw_text(
                &info,
                RectF::new(pad, m.status_bar.y, left_w, m.status_bar.height),
                self.fonts.small,
                self.fonts.fmt_left_mid,
                theme::TEXT_SECONDARY,
            );
        }

        c.draw_text(
            "Space: Pause  •  1-5: Views  •  Ctrl+F: Search  •  Right-Click: Actions",
            RectF::new(m.status_bar.width * 0.58, m.status_bar.y, m.status_bar.width * 0.42 - pad, m.status_bar.height),
            self.fonts.tiny,
            self.fonts.fmt_right_mid,
            theme::TEXT_MUTED,
        );
    }

    // ---------- Context Menu & Input ----------

    fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        for (i, z) in self.hit_zones.iter().enumerate().rev() {
            if z.rect.contains(x, y) {
                return Some(i);
            }
        }
        None
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = Some((x, y));
        let mut tme = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        unsafe {
            TrackMouseEvent(&mut tme);
        }

        if self.dragging_scroll && self.scroll_info.max_scroll > 0.5 {
            let travel = (self.scroll_info.track.height - self.scroll_info.thumb.height).max(1.0);
            let rel = ((y - self.scroll_info.track.y - self.drag_scroll_offset) / travel).clamp(0.0, 1.0);
            self.scroll_y = rel * self.scroll_info.max_scroll;
            self.invalidate();
            return;
        }

        if self.update_hovered_zone() {
            self.invalidate();
        }
    }

    fn on_left_down(&mut self, x: f32, y: f32) {
        if let Some(zi) = self.hit_test(x, y) {
            let act = self.hit_zones[zi].action.clone();
            if act != HitAction::SearchBox && self.search_focused {
                self.search_focused = false;
            }
            match act {
                HitAction::TogglePause => self.toggle_pause(),
                HitAction::CycleRate => self.cycle_rate(),
                HitAction::Export => self.deferred = Some(Deferred::Export),
                HitAction::SearchBox => {
                    self.search_focused = true;
                    self.anim_started = Instant::now();
                    self.invalidate();
                }
                HitAction::SearchClear => {
                    self.search_query.clear();
                    self.scroll_y = 0.0;
                    self.invalidate();
                }
                HitAction::Tab(t) => self.switch_tab(t),
                HitAction::SockFilter(f) => {
                    self.sock_filter = f;
                    self.scroll_y = 0.0;
                    self.active_tab = ViewTab::Sockets;
                    self.invalidate();
                }
                HitAction::ActivityFilter(f) => {
                    self.activity_filter = f;
                    self.scroll_y = 0.0;
                    self.invalidate();
                }
                HitAction::ActivityClear => {
                    self.activity.clear();
                    self.selected_activity = None;
                    self.scroll_y = 0.0;
                    self.set_toast("Cleared live activity feed".to_string(), theme::ACCENT_CYAN);
                    self.invalidate();
                }
                HitAction::ActivityRow(id) => {
                    self.selected_activity = Some(id);
                    self.invalidate();
                }
                HitAction::SortHeader(col) => {
                    if self.sort_col == col {
                        self.sort_desc = !self.sort_desc;
                    } else {
                        self.sort_col = col;
                        self.sort_desc = matches!(col, SortCol::Cpu | SortCol::Memory | SortCol::Sockets | SortCol::Threads);
                    }
                    self.scroll_y = 0.0;
                    self.invalidate();
                }
                HitAction::SocketRow(key) => {
                    self.selected_socket = Some(key);
                    self.invalidate();
                }
                HitAction::ProcessRow(pid) => {
                    self.selected_pid = Some(pid);
                    self.invalidate();
                }
                HitAction::OverviewPortClick(port) => self.show_sockets_for(format!("port:{}", port)),
                HitAction::OverviewProcClick(pid) => self.show_sockets_for(format!("pid:{}", pid)),
                HitAction::LaunchPort(port) => self.open_port(port),
                HitAction::ActionCopy(txt) => self.copy(&txt),
                HitAction::ActionReveal(path) => self.deferred = Some(Deferred::Reveal(path)),
                HitAction::ActionKill(pid) => self.deferred = Some(Deferred::Kill(pid)),
                HitAction::ActionFilterPid(pid) => self.show_sockets_for(format!("pid:{}", pid)),
                HitAction::ScrollbarTrack => {
                    if self.scroll_info.max_scroll > 0.5 {
                        // Keep receiving moves while the button is down, even outside the window
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        if self.scroll_info.thumb.contains(x, y) {
                            self.dragging_scroll = true;
                            self.drag_scroll_offset = y - self.scroll_info.thumb.y;
                        } else {
                            let travel = (self.scroll_info.track.height - self.scroll_info.thumb.height).max(1.0);
                            let rel = ((y - self.scroll_info.track.y - self.scroll_info.thumb.height * 0.5) / travel).clamp(0.0, 1.0);
                            self.scroll_y = rel * self.scroll_info.max_scroll;
                            self.dragging_scroll = true;
                            self.drag_scroll_offset = self.scroll_info.thumb.height * 0.5;
                            self.invalidate();
                        }
                    }
                }
            }
            return;
        }
        if self.search_focused {
            self.search_focused = false;
            self.invalidate();
        }
    }

    fn socket(&self, key: &SocketKey) -> Option<&SocketEntry> {
        self.snapshot.as_ref()?.sockets.iter().find(|s| s.key() == *key)
    }

    fn process(&self, pid: u32) -> Option<&ProcessEntry> {
        self.snapshot.as_ref()?.processes.iter().find(|p| p.pid == pid)
    }

    fn on_left_up(&mut self) {
        if self.dragging_scroll {
            self.dragging_scroll = false;
            unsafe {
                ReleaseCapture();
            }
            self.invalidate();
        }
    }

    fn on_left_dblclk(&mut self, x: f32, y: f32) {
        let Some(zi) = self.hit_test(x, y) else {
            return;
        };
        match self.hit_zones[zi].action.clone() {
            HitAction::SocketRow(key) => {
                let Some(sock) = self.socket(&key).cloned() else {
                    return;
                };
                if sock.state == SocketState::Listen && is_http_launchable_port(sock.local_port) {
                    self.open_port(sock.local_port);
                } else if !sock.exe_path.is_empty() {
                    self.deferred = Some(Deferred::Reveal(sock.exe_path));
                }
            }
            HitAction::ProcessRow(pid) => self.show_sockets_for(format!("pid:{}", pid)),
            HitAction::ActivityRow(id) => {
                if let Some(pid) = self.activity.events().iter().find(|e| e.id == id).map(|e| e.pid) {
                    self.show_sockets_for(format!("pid:{}", pid));
                }
            }
            // Windows reports the second of two quick clicks as a double-click; these controls are
            // clicked repeatedly, so it has to count as a click.
            HitAction::SortHeader(_)
            | HitAction::CycleRate
            | HitAction::TogglePause
            | HitAction::ScrollbarTrack
            | HitAction::SearchBox => self.on_left_down(x, y),
            _ => {}
        }
    }

    fn on_right_up(&mut self, x: i32, y: i32) {
        let Some(zi) = self.hit_test(x as f32, y as f32) else {
            return;
        };
        match self.hit_zones[zi].action.clone() {
            HitAction::SocketRow(key) => {
                self.deferred = self
                    .socket(&key)
                    .cloned()
                    .map(|socket| Deferred::SocketMenu { socket, x, y });
                self.selected_socket = Some(key);
            }
            HitAction::ProcessRow(pid) => {
                self.selected_pid = Some(pid);
                self.deferred = self
                    .process(pid)
                    .cloned()
                    .map(|process| Deferred::ProcessMenu { process, x, y });
            }
            _ => return,
        }
        self.invalidate();
    }

    fn on_mouse_wheel(&mut self, delta: i16) {
        if self.scroll_info.max_scroll > 0.5 {
            let step = dp(76.0, self.scale);
            let dy = -(delta as f32 / 120.0) * step;
            self.scroll_y = (self.scroll_y + dy).clamp(0.0, self.scroll_info.max_scroll);
            self.invalidate();
        }
    }

    fn on_key_down(&mut self, vk: usize) {
        let ctrl = is_key_down(VK_CONTROL);
        if ctrl {
            match vk {
                0x46 => {
                    self.search_focused = true;
                    self.anim_started = Instant::now();
                    self.invalidate();
                    return;
                }
                0x56 if self.search_focused => {
                    if let Some(clip) = paste_from_clipboard(self.hwnd) {
                        let clean: String = clip.chars().filter(|c| !c.is_control()).take(64).collect();
                        self.search_query.push_str(&clean);
                        self.scroll_y = 0.0;
                        self.invalidate();
                    }
                    return;
                }
                _ => {}
            }
        }

        if self.search_focused {
            match vk {
                VK_ESCAPE => {
                    if !self.search_query.is_empty() {
                        self.search_query.clear();
                        self.scroll_y = 0.0;
                    } else {
                        self.search_focused = false;
                    }
                    self.invalidate();
                }
                VK_RETURN => {
                    self.search_focused = false;
                    self.invalidate();
                }
                VK_BACK => {
                    if self.search_query.pop().is_some() {
                        self.scroll_y = 0.0;
                        self.invalidate();
                    }
                }
                _ => {}
            }
            return;
        }

        match vk {
            VK_SPACE => self.toggle_pause(),
            VK_F5 => self.request_sample(),
            VK_ESCAPE => {
                if !self.search_query.is_empty() || self.sock_filter != SocketFilter::All {
                    self.search_query.clear();
                    self.sock_filter = SocketFilter::All;
                    self.scroll_y = 0.0;
                    self.invalidate();
                }
            }
            0x31 => self.switch_tab(ViewTab::Overview),
            0x32 => self.switch_tab(ViewTab::Sockets),
            0x33 => self.switch_tab(ViewTab::Processes),
            0x34 => self.switch_tab(ViewTab::Interfaces),
            0x35 => self.switch_tab(ViewTab::Activity),
            VK_DOWN => {
                self.scroll_y = (self.scroll_y + dp(48.0, self.scale)).clamp(0.0, self.scroll_info.max_scroll);
                self.invalidate();
            }
            VK_UP => {
                self.scroll_y = (self.scroll_y - dp(48.0, self.scale)).clamp(0.0, self.scroll_info.max_scroll);
                self.invalidate();
            }
            VK_NEXT => {
                self.scroll_y = (self.scroll_y + self.scroll_info.view_height * 0.85).clamp(0.0, self.scroll_info.max_scroll);
                self.invalidate();
            }
            VK_PRIOR => {
                self.scroll_y = (self.scroll_y - self.scroll_info.view_height * 0.85).clamp(0.0, self.scroll_info.max_scroll);
                self.invalidate();
            }
            VK_HOME => {
                self.scroll_y = 0.0;
                self.invalidate();
            }
            VK_END => {
                self.scroll_y = self.scroll_info.max_scroll;
                self.invalidate();
            }
            _ => {}
        }
    }

    fn on_char(&mut self, code: u32) {
        if !self.search_focused {
            return;
        }
        if code >= 0x20 && code != 0x7F {
            if let Some(ch) = char::from_u32(code) {
                if self.search_query.len() < 64 {
                    self.search_query.push(ch);
                    self.scroll_y = 0.0;
                    self.invalidate();
                }
            }
        }
    }

    fn on_timer(&mut self) {
        if let Some(t) = &self.toast {
            if t.created.elapsed().as_secs_f32() >= 3.8 {
                self.toast = None;
            }
        }
        self.invalidate();
    }

    fn on_set_cursor(&self) -> bool {
        let cur = if let Some(z) = &self.hovered_zone {
            if z.ibeam {
                IDC_IBEAM
            } else if z.pointer {
                IDC_HAND
            } else {
                IDC_ARROW
            }
        } else {
            IDC_ARROW
        };
        unsafe {
            let h = LoadCursorW(null_mut(), cur);
            if !h.is_null() {
                SetCursor(h);
                return true;
            }
        }
        false
    }
}

struct LayoutMetrics {
    top_bar: RectF,
    nav_bar: RectF,
    body: RectF,
    status_bar: RectF,
    pad: f32,
}

#[repr(C)]
struct CreateStructPrefix {
    lp_create_params: *mut std::ffi::c_void,
}

pub unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = handle_message(hwnd, msg, wparam, lparam);
    run_deferred(hwnd);
    result
}

/// Borrows the window's state for one short step. Never hold the result across a modal call.
unsafe fn with_state<R>(hwnd: HWND, f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
    if ptr.is_null() {
        None
    } else {
        Some(f(&mut *ptr))
    }
}

unsafe fn toast(hwnd: HWND, message: String, color: u32) {
    with_state(hwnd, |s| {
        s.set_toast(message, color);
        s.invalidate();
    });
}

unsafe fn run_deferred(hwnd: HWND) {
    let Some(action) = with_state(hwnd, |s| s.deferred.take()).flatten() else {
        return;
    };
    match action {
        Deferred::Export => export_snapshot(hwnd),
        Deferred::OpenUrl(url) => open_url(hwnd, &url),
        Deferred::Reveal(path) => reveal_in_explorer(hwnd, &path),
        Deferred::Kill(pid) => end_process(hwnd, pid),
        Deferred::SocketMenu { socket, x, y } => show_socket_menu(hwnd, &socket, x, y),
        Deferred::ProcessMenu { process, x, y } => show_process_menu(hwnd, &process, x, y),
    }
}

unsafe fn export_snapshot(hwnd: HWND) {
    // Export what was on screen when the button was pressed, however long the dialog stays open.
    let Some((snapshot, activity, is_activity_tab)) = with_state(hwnd, |s| {
        s.snapshot.clone().map(|snap| {
            let events: Vec<ActivityEvent> = s.activity.events().iter().cloned().collect();
            (snap, events, s.active_tab == ViewTab::Activity)
        })
    })
    .flatten() else {
        return;
    };
    let default_name = if is_activity_tab {
        "portpulse_activity.csv"
    } else {
        "portpulse_snapshot.csv"
    };
    let Some(path) = save_file_dialog(hwnd, default_name) else {
        return;
    };
    match snapshot.export_report_with_activity(&path, &activity, is_activity_tab) {
        Ok(()) => toast(hwnd, format!("Exported snapshot to {}", path), theme::ACCENT_EMERALD),
        Err(e) => toast(hwnd, format!("Export failed: {}", e), theme::ACCENT_ROSE),
    }
}

unsafe fn end_process(hwnd: HWND, pid: u32) {
    if pid <= 4 {
        toast(hwnd, "That socket belongs to Windows itself".to_string(), theme::ACCENT_AMBER);
        return;
    }
    let Some((name, start_time)) = with_state(hwnd, |s| {
        s.process(pid).map(|p| (p.name.clone(), p.start_time))
    })
    .flatten() else {
        toast(hwnd, format!("PID {} has already exited", pid), theme::ACCENT_AMBER);
        return;
    };
    let target = match KillTarget::open(pid, start_time) {
        Ok(target) => target,
        Err(e) => {
            let reason = match e {
                KillError::Gone => format!("'{}' (PID {}) has already exited", name, pid),
                KillError::Critical => format!("Windows cannot run without '{}'; not ending it", name),
                KillError::AccessDenied => {
                    format!("Access denied to '{}' (PID {}). Try running PortPulse as administrator", name, pid)
                }
            };
            toast(hwnd, reason, theme::ACCENT_ROSE);
            return;
        }
    };
    let question = format!(
        "End '{}' (PID {})?\n\nUnsaved work in this process will be lost.",
        name, pid
    );
    if !confirm_dialog(hwnd, "End Process", &question) {
        return;
    }
    if target.terminate() {
        toast(hwnd, format!("Ended '{}' (PID {})", name, pid), theme::ACCENT_EMERALD);
        with_state(hwnd, |s| s.request_sample());
    } else {
        toast(hwnd, format!("Could not end '{}' (PID {})", name, pid), theme::ACCENT_ROSE);
    }
}

/// Shows a popup menu and returns the chosen command, or 0. An empty label adds a separator.
unsafe fn popup_menu(hwnd: HWND, items: &[(i32, String, bool)], x: i32, y: i32) -> i32 {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return 0;
    }
    for (id, label, enabled) in items {
        if label.is_empty() {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
        } else {
            let text = to_wide(label);
            let flags = if *enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
            AppendMenuW(menu, flags, *id as usize, text.as_ptr());
        }
    }
    let mut pt = POINT { x, y };
    ClientToScreen(hwnd, &mut pt);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    DestroyMenu(menu);
    cmd
}

unsafe fn show_socket_menu(hwnd: HWND, sock: &SocketEntry, x: i32, y: i32) {
    let mut items = Vec::new();
    if sock.state == SocketState::Listen && is_http_launchable_port(sock.local_port) {
        items.push((CMD_OPEN_URL, format!("Open localhost:{} in Browser", sock.local_port), true));
    }
    items.push((CMD_COPY, "Copy Endpoint Info".to_string(), true));
    items.push((CMD_FILTER_PID, format!("Show Sockets of PID {}", sock.pid), true));
    if !sock.exe_path.is_empty() {
        items.push((CMD_REVEAL_EXE, "Reveal Executable in Explorer".to_string(), true));
    }
    items.push((0, String::new(), true));
    items.push((
        CMD_KILL_PROC,
        format!("End Process '{}' (PID {})...", sock.process_name, sock.pid),
        sock.pid > 4,
    ));

    let cmd = popup_menu(hwnd, &items, x, y);
    with_state(hwnd, |s| match cmd {
        CMD_OPEN_URL => s.open_port(sock.local_port),
        CMD_COPY => s.copy(&sock.endpoint_string()),
        CMD_FILTER_PID => s.show_sockets_for(format!("pid:{}", sock.pid)),
        CMD_REVEAL_EXE => s.deferred = Some(Deferred::Reveal(sock.exe_path.clone())),
        CMD_KILL_PROC => s.deferred = Some(Deferred::Kill(sock.pid)),
        _ => {}
    });
    run_deferred(hwnd);
}

unsafe fn show_process_menu(hwnd: HWND, process: &ProcessEntry, x: i32, y: i32) {
    let pid = process.pid;
    let mut items = vec![(CMD_FILTER_PID, format!("Show Sockets of PID {}", pid), true)];
    if !process.exe_path.is_empty() {
        items.push((CMD_REVEAL_EXE, "Reveal Executable in Explorer".to_string(), true));
        items.push((CMD_COPY, "Copy Executable Path".to_string(), true));
    }
    items.push((0, String::new(), true));
    items.push((CMD_KILL_PROC, format!("End Process '{}' (PID {})...", process.name, pid), pid > 4));

    let cmd = popup_menu(hwnd, &items, x, y);
    with_state(hwnd, |s| match cmd {
        CMD_FILTER_PID => s.show_sockets_for(format!("pid:{}", pid)),
        CMD_REVEAL_EXE => s.deferred = Some(Deferred::Reveal(process.exe_path.clone())),
        CMD_COPY => s.copy(&process.exe_path),
        CMD_KILL_PROC => s.deferred = Some(Deferred::Kill(pid)),
        _ => {}
    });
    run_deferred(hwnd);
}

unsafe fn handle_message(hwnd: HWND, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        let cs = lparam as *const CreateStructPrefix;
        if !cs.is_null() {
            let cfg_ptr = (*cs).lp_create_params as *mut LaunchConfig;
            let cfg = if !cfg_ptr.is_null() {
                *Box::from_raw(cfg_ptr)
            } else {
                LaunchConfig::default()
            };
            let mut state = Box::new(AppState::new(hwnd, cfg));
            state.initialize();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
        return 0;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AppState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;

    match msg {
        WM_ERASEBKGND => 1,
        WM_GETMINMAXINFO => {
            let mmi = lparam as *mut MINMAXINFO;
            if !mmi.is_null() {
                (*mmi).ptMinTrackSize.x = (980.0 * state.scale) as i32;
                (*mmi).ptMinTrackSize.y = (640.0 * state.scale) as i32;
            }
            0
        }
        WM_SIZE => {
            state.invalidate();
            0
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            if new_dpi >= 72 {
                state.dpi = new_dpi;
                state.scale = new_dpi as f32 / 96.0;
                state.fonts.ensure_scale(state.scale);
            }
            let suggested = lparam as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, 0x0014);
            }
            state.invalidate();
            0
        }
        WM_PAINT => {
            state.paint();
            0
        }
        WM_APP_TELEMETRY => {
            state.on_telemetry_tick();
            0
        }
        WM_APP_RDNS => {
            state.invalidate();
            0
        }
        WM_TIMER => {
            state.on_timer();
            0
        }
        WM_MOUSEMOVE => {
            state.on_mouse_move(loword(lparam) as f32, hiword(lparam) as f32);
            0
        }
        WM_MOUSELEAVE => {
            state.mouse = None;
            state.hovered_zone = None;
            state.invalidate();
            0
        }
        WM_LBUTTONDOWN => {
            state.on_left_down(loword(lparam) as f32, hiword(lparam) as f32);
            0
        }
        WM_LBUTTONUP => {
            state.on_left_up();
            0
        }
        WM_LBUTTONDBLCLK => {
            state.on_left_dblclk(loword(lparam) as f32, hiword(lparam) as f32);
            0
        }
        WM_RBUTTONUP => {
            state.on_right_up(loword(lparam) as i32, hiword(lparam) as i32);
            0
        }
        WM_MOUSEWHEEL => {
            state.on_mouse_wheel(hiword_wparam(wparam));
            0
        }
        WM_KEYDOWN => {
            state.on_key_down(wparam);
            0
        }
        WM_CHAR => {
            state.on_char(wparam as u32);
            0
        }
        WM_KILLFOCUS => {
            if state.search_focused {
                state.search_focused = false;
                state.invalidate();
            }
            0
        }
        WM_SETCURSOR => {
            if (lparam & 0xFFFF) as isize == HTCLIENT && state.on_set_cursor() {
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_CLOSE => {
            state.telemetry = None;
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_UI);
            state.telemetry = None;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
