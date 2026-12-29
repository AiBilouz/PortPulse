/// Anodized Neutral Graphite + Signal Amber Precision Console palette & DPI helpers.

pub const BG_BASE: u32 = 0xFF121214;        // Matte anodized graphite canvas
pub const BG_CHROME: u32 = 0xFF0C0C0E;      // Deepest chassis top bar & status bar
pub const BG_NAV: u32 = 0xFF0F0F12;         // Quiet telemetry ribbon
pub const BG_SURFACE: u32 = 0xFF18181B;     // Cards & tables
pub const BG_SURFACE_ALT: u32 = 0xFF1C1C20; // Subtle zebra table row
pub const BG_ELEVATED: u32 = 0xFF232328;    // Hover surface, raised tabs, inputs
pub const BG_SELECTED: u32 = 0xFF2A251D;    // Subtle amber-kissed graphite selection

pub const BORDER_SUBTLE: u32 = 0xFF26262B;  // Quiet ~8% primary hairline
pub const BORDER_STRONG: u32 = 0xFF3A3A42;
pub const BORDER_FOCUS: u32 = 0xFFE59400;   // Signal Amber focus ring

pub const TEXT_PRIMARY: u32 = 0xFFEDEDEF;   // Crisp off-white ink
pub const TEXT_SECONDARY: u32 = 0xFFA1A1AA; // Neutral graphite secondary
pub const TEXT_MUTED: u32 = 0xFF6E6E78;     // Quiet instrument labels
pub const TEXT_ON_LIGHT: u32 = 0xFF111113;  // Ink on off-white primary buttons

pub const ACCENT_PRIMARY: u32 = 0xFFE59400; // Signal Amber — single hardware accent
pub const ACCENT_EMERALD: u32 = 0xFF4CC38A; // Toned semantic healthy / live green
pub const ACCENT_CYAN: u32 = 0xFFC8CAD2;    // Alabaster silver (secondary series / RX)
pub const ACCENT_AMBER: u32 = 0xFFE59400;   // Signal Amber (TX / active highlight)
pub const ACCENT_VIOLET: u32 = 0xFF8E909A;  // Brushed neutral steel (bars / UDP)
pub const ACCENT_ROSE: u32 = 0xFFE5484D;    // Toned semantic critical / terminate red
pub const ACCENT_SLATE: u32 = 0xFF6E6E78;   // Neutral closed / inactive

pub const CAPTION_RGB: u32 = 0x0C0C0E;
pub const CAPTION_TEXT_RGB: u32 = 0xEDEDEF;

#[inline]
pub fn dp(val: f32, scale: f32) -> f32 {
    (val * scale).round()
}

#[inline]
pub fn with_alpha(argb: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (argb & 0x00FF_FFFF)
}
