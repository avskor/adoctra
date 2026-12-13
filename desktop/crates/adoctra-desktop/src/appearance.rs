//! Shared UI palette. Iced and Cosmic Text render on the window thread.
//! The independent preview thread receives the scheme with its viewport.
use iced::{Color, Theme, color};
use std::cell::Cell;

thread_local! { static DARK: Cell<bool> = const { Cell::new(false) }; }

pub fn apply(dark: bool) {
    DARK.set(dark);
}

pub fn dark() -> bool {
    DARK.get()
}

pub fn choose<T>(light: T, dark_value: T) -> T {
    if dark() { dark_value } else { light }
}

pub fn theme() -> Theme {
    choose(Theme::Light, Theme::CatppuccinMocha)
}

// Catppuccin Mocha surfaces and accents, also used in assets/blitz.css.
pub const BASE: Color = color!(0x1e1e2e);
pub const PANEL: Color = color!(0x181825);
pub const RAISED: Color = color!(0x313244);
pub const HOVER: Color = color!(0x45475a);
pub const BORDER: Color = color!(0x585b70);
pub const TEXT: Color = color!(0xcdd6f4);
pub const MUTED: Color = color!(0xa6adc8);
pub const ACCENT: Color = color!(0x89b4fa);
pub const ERROR: Color = color!(0xf38ba8);
pub const WARNING: Color = color!(0xf9e2af);
pub const HEADING: Color = color!(0xfab387);
