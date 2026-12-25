use gpui::{rgb, Rgba};
use safi_core::AccentTheme;

/// Dynamic dark-studio design tokens with switchable accent palettes.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub canvas_bg: Rgba,
    pub sidebar_bg: Rgba,
    pub card_bg: Rgba,
    pub card_elevated: Rgba,
    pub control_bg: Rgba,
    pub track_bg: Rgba,
    pub border: Rgba,
    pub border_soft: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub accent_dim: Rgba,
    pub accent_text: Rgba,
    pub amber: Rgba,
    pub red: Rgba,
    pub red_dim: Rgba,
}

impl Theme {
    pub fn from_accent(accent: AccentTheme) -> Self {
        let (acc, acc_dim) = match accent {
            AccentTheme::Teal => (rgb(0x2DD4BF), rgb(0x0D3B38)),
            AccentTheme::Amber => (rgb(0xF59E0B), rgb(0x452A08)),
            AccentTheme::Ice => (rgb(0x38BDF8), rgb(0x0C354A)),
        };

        Self {
            canvas_bg: rgb(0x090B0E),
            sidebar_bg: rgb(0x0E1117),
            card_bg: rgb(0x141821),
            card_elevated: rgb(0x191F2B),
            control_bg: rgb(0x1F2634),
            track_bg: rgb(0x0A0D12),
            border: rgb(0x252C3B),
            border_soft: rgb(0x1C222E),
            text_primary: rgb(0xF1F5F9),
            text_secondary: rgb(0x94A3B8),
            text_muted: rgb(0x5B6678),
            accent: acc,
            accent_dim: acc_dim,
            accent_text: rgb(0x071014),
            amber: rgb(0xF59E0B),
            red: rgb(0xF43F5E),
            red_dim: rgb(0x3F121D),
        }
    }
}

/// Normalize a dBFS reading (`-60..=0`) to a `0.0..=1.0` meter bar fraction.
pub fn db_to_meter(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}
