// SPDX-License-Identifier: MIT
//! Thin synchronous SDK grayscale operations. Rendering and policy stay Rust.
use super::{Board, Error, FRAME_BYTES, Refresh, status};
use core::ffi::c_void;

#[doc(hidden)]
pub use newt_core::frame::NativeRegion;

const _: () = {
    assert!(core::mem::size_of::<NativeRegion>() == 8);
    assert!(core::mem::align_of::<NativeRegion>() == 2);
    assert!(core::mem::offset_of!(NativeRegion, x) == 0);
    assert!(core::mem::offset_of!(NativeRegion, y) == 2);
    assert!(core::mem::offset_of!(NativeRegion, width) == 4);
    assert!(core::mem::offset_of!(NativeRegion, height) == 6);
};

/// Check the imported array before C++ binds it as one native vertical strip.
#[doc(hidden)]
pub const fn checked_stage_focus_regions(regions: [NativeRegion; 3]) -> [NativeRegion; 3] {
    let first = regions[0];
    assert!(first.width != 0 && first.x % 8 == 0 && first.width % 8 == 0);
    assert!(first.x as usize + first.width as usize <= super::WIDTH);
    let mut top = super::HEIGHT;
    let mut i = 0;
    while i < regions.len() {
        let region = regions[i];
        assert!(region.x == first.x && region.width == first.width);
        assert!(region.height != 0 && region.y as usize + region.height as usize <= top);
        top = region.y as usize;
        i += 1;
    }
    // Disjoint regions and the intervening gaps must fit the SDK's strip buffer.
    let rows = first.y as usize + first.height as usize - top;
    assert!(rows * (first.width as usize / 8) <= 480);
    regions
}

/// Bind the firmware's immutable Stage regions to the SDK plan at link time.
/// The image supplies the geometry without a dependency from Salamander to Home.
#[macro_export]
macro_rules! export_stage_focus_regions {
    ($regions:path) => {
        // SAFETY: the firmware binds one immutable array using the layout
        // declared by grayscale.cpp.
        #[unsafe(no_mangle)]
        static newt_stage_focus_regions: [$crate::grayscale::NativeRegion; 3] =
            $crate::grayscale::checked_stage_focus_regions($regions);
    };
}

#[repr(u32)]
#[derive(Clone, Copy)]
pub enum GrayMode { Overlay = 0, Absolute = 1, Direct = 2 }
#[repr(u32)]
#[derive(Clone, Copy)]
pub enum GrayPlane { Lsb = 0, Msb = 1 }
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GrayEncoding { Unsupported, OverlayMasks, AbsolutePlanes }
// SAFETY: native grayscale.cpp forwards existing synchronous SDK calls; the
// exclusive Board loan excludes every outstanding SDK frame/parser loan.
unsafe extern "C" {
    fn nb_gray_encoding(display: *mut c_void, mode: u32, out: *mut u32) -> i32;
    fn nb_gray_base(display: *mut c_void, mode: u32, binary: u32, refresh: u32, off: u32, accepted: *mut u32) -> i32;
    fn nb_gray_copy(display: *mut c_void, plane: u32, bytes: *const u8, len: usize) -> i32;
    fn nb_gray_display(display: *mut c_void, off: u32) -> i32;
    fn nb_gray_binary_focus(display: *mut c_void, mask: u32, off: u32, accepted: *mut u32) -> i32;
    fn nb_gray_cleanup_frame(display: *mut c_void) -> i32;
}
impl Board<'_> {
    pub fn gray_encoding(&mut self, mode: GrayMode) -> Result<GrayEncoding, Error> {
        let mut value = 0;
        // SAFETY: initialized exclusive display and live scalar output.
        status(unsafe { nb_gray_encoding(self.display.as_ptr(), mode as u32, &mut value) })?;
        match value { 0 => Ok(GrayEncoding::Unsupported), 1 => Ok(GrayEncoding::OverlayMasks),
            2 => Ok(GrayEncoding::AbsolutePlanes), _ => Err(Error::Mode) }
    }
    pub fn gray_base(&mut self, mode: GrayMode, binary: bool, refresh: Refresh, off: bool) -> Result<bool, Error> {
        let mut accepted = 0;
        // SAFETY: all SDK/frame loans ended; enums and booleans match the ABI.
        status(unsafe { nb_gray_base(self.display.as_ptr(), mode as u32, u32::from(binary), refresh as u32, u32::from(off), &mut accepted) })?;
        Ok(accepted != 0)
    }
    pub fn gray_copy_frame(&mut self, plane: GrayPlane) -> Result<(), Error> {
        // SAFETY: null selects the SDK's existing primary frame, with no live loan.
        status(unsafe { nb_gray_copy(self.display.as_ptr(), plane as u32, core::ptr::null(), 0) })
    }
    pub fn gray_copy_selectors(&mut self, plane: GrayPlane, selectors: &[u8; FRAME_BYTES]) -> Result<(), Error> {
        // SAFETY: exact caller-owned selectors remain immutable through the call.
        status(unsafe { nb_gray_copy(self.display.as_ptr(), plane as u32, selectors.as_ptr(), selectors.len()) })
    }
    /// Show the uploaded gray planes, then power the panel off: a gray image
    /// may sit for minutes, and one left on a powered panel greys (#318). The
    /// next paint pays one power-on (about 40 ms on the bench X3).
    pub fn gray_display(&mut self) -> Result<(), Error> {
        // SAFETY: exclusive display, completed selector uploads, no live frame loan.
        status(unsafe { nb_gray_display(self.display.as_ptr(), 1) })
    }
    pub fn gray_binary_focus(&mut self, mask: u32, off: bool) -> Result<bool, Error> {
        let mut accepted = 0;
        // SAFETY: SDK consumes its existing frame synchronously after its loan ends.
        status(unsafe { nb_gray_binary_focus(self.display.as_ptr(), mask, u32::from(off), &mut accepted) })?;
        Ok(accepted != 0)
    }
    pub fn gray_cleanup_frame(&mut self) -> Result<(), Error> {
        // SAFETY: the SDK primary frame loan ended before this synchronous call.
        status(unsafe { nb_gray_cleanup_frame(self.display.as_ptr()) })
    }
}
