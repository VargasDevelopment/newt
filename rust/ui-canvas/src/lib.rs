//! Shared `no_std` UI drawing canvas and Inter font atlas. MIT; Inter OFL-1.1.
#![no_std]
#![forbid(unsafe_code)]
pub mod atlas;
mod data;
pub mod paint;
pub mod text;
pub use atlas::text_width;
pub use paint::{Clip, draw_text};
pub mod canvas;
pub mod primitives;
#[cfg(test)]
mod primitives_tests;
pub use canvas::UiCanvas;
pub use newt_core::frame::{FRAME_BYTES, Frame, HEIGHT, WIDTH};
pub use primitives::{
    AnnularWedge, CROSSHATCH, FINE_STIPPLE, FULL_TURN, HATCH_FWD, HATCH_REV, LIGHT_STIPPLE,
    MAX_LINE_BRUSH, MAX_LINE_COORD, MAX_WEDGE_RADIUS, MAX_WEDGE_RADIUS_SQ, MEDIUM_STIPPLE,
    Pattern, SOLID,
};
pub use text::*;
/// C strings stop at the first NUL; absent pointers are empty for measurement.
pub(crate) fn cstr(value: Option<&[u8]>) -> &[u8] {
    let v = value.unwrap_or(&[]);
    &v[..v.iter().position(|&b| b == 0).unwrap_or(v.len())]
}

/// The two selector bits and the ordinary monochrome frame share one type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomePlane {
    Lsb,
    Msb,
    Monochrome,
}
