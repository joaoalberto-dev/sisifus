//! Every color and dimension of the interface. Views must not contain literal ones.

use gpui::{App, Global, Hsla, Pixels, px, rgb, rgba};

/// The active theme, available as a GPUI global.
pub(crate) struct Theme {
    pub(crate) background: Hsla,
    pub(crate) surface: Hsla,
    pub(crate) border: Hsla,
    pub(crate) text: Hsla,
    pub(crate) text_muted: Hsla,
    pub(crate) accent: Hsla,
    pub(crate) error: Hsla,
    /// Lines that a proposed change adds. Removed lines use `error`.
    pub(crate) added: Hsla,
    pub(crate) cursor: Hsla,
    pub(crate) selection: Hsla,

    pub(crate) gap_small: Pixels,
    pub(crate) gap: Pixels,
    pub(crate) radius: Pixels,
    pub(crate) text_size: Pixels,
    pub(crate) text_size_small: Pixels,
    pub(crate) line_height: Pixels,
    pub(crate) cursor_width: Pixels,
    pub(crate) composition_underline: Pixels,
    /// How far beyond the visible area the transcript renders, so that scrolling does not
    /// reveal blank rows.
    pub(crate) list_overdraw: Pixels,
    pub(crate) window_width: Pixels,
    pub(crate) window_height: Pixels,
}

impl Global for Theme {}

impl Theme {
    pub(crate) fn dark() -> Self {
        Self {
            background: rgb(0x1a1b1e).into(),
            surface: rgb(0x26282c).into(),
            border: rgb(0x3a3d42).into(),
            text: rgb(0xe4e6ea).into(),
            text_muted: rgb(0x9a9fa8).into(),
            accent: rgb(0x7cb7ff).into(),
            error: rgb(0xff8a80).into(),
            added: rgb(0x8fd694).into(),
            cursor: rgb(0x7cb7ff).into(),
            selection: rgba(0x7cb7ff40).into(),

            gap_small: px(4.),
            gap: px(12.),
            radius: px(6.),
            text_size: px(15.),
            text_size_small: px(12.),
            line_height: px(22.),
            cursor_width: px(2.),
            composition_underline: px(1.),
            list_overdraw: px(400.),
            window_width: px(760.),
            window_height: px(560.),
        }
    }

    pub(crate) fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}
