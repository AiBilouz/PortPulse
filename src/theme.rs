/// Carbon-Graphite + Emerald/Cyan/Amber NOC Telemetry color palette & DPI helpers.

pub const BG_BASE: u32 = 0xFF0A0E14;        // Deep carbon canvas
pub const BG_CHROME: u32 = 0xFF0F151E;      // Top bar & status bar
pub const BG_NAV: u32 = 0xFF0D121A;         // Sub-header strip
pub const BG_SURFACE: u32 = 0xFF131A24;     // Cards & tables
pub const BG_SURFACE_ALT: u32 = 0xFF17202D; // Zebra table row
pub const BG_ELEVATED: u32 = 0xFF1C2736;    // Hover surface & inputs
pub const BG_SELECTED: u32 = 0xFF13333A;    // Active row / selected tab (deep teal-emerald)

pub const BORDER_SUBTLE: u32 = 0xFF1F2B3B;
pub const BORDER_STRONG: u32 = 0xFF2E4057;
pub const BORDER_FOCUS: u32 = 0xFF10B981;

pub const TEXT_PRIMARY: u32 = 0xFFF1F5F9;
pub const TEXT_SECONDARY: u32 = 0xFF94A3B8;
pub const TEXT_MUTED: u32 = 0xFF64748B;

pub const ACCENT_EMERALD: u32 = 0xFF10B981; // Live / Listening / Healthy
pub const ACCENT_CYAN: u32 = 0xFF06B6D4;    // Established / Download RX / Primary
pub const ACCENT_AMBER: u32 = 0xFFF59E0B;   // Upload TX / TimeWait / Warning
pub const ACCENT_VIOLET: u32 = 0xFF8B5CF6;  // UDP / Memory
pub const ACCENT_ROSE: u32 = 0xFFF43F5E;    // High load / Danger / CloseWait
pub const ACCENT_SLATE: u32 = 0xFF64748B;   // Neutral / Closed

pub const CAPTION_RGB: u32 = 0x0F151E;
pub const CAPTION_TEXT_RGB: u32 = 0xF1F5F9;

#[inline]
pub fn dp(val: f32, scale: f32) -> f32 {
    (val * scale).round()
}

#[inline]
pub fn with_alpha(argb: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (argb & 0x00FF_FFFF)
}
