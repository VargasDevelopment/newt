// SPDX-License-Identifier: MIT
//! A frame loan between two draws. Returning a loan leaves the display frame
//! white, and nothing else draws it again before the next page.
use crate::{Frame, Orientation, ReaderPanelLoan};
use newt_core::{frame::{FRAME_BYTES, restore_native_frame_prefix}, zip_container::Status};

/// Lend the display frame, then paint it from the shown page again, however
/// `operation` ended. The outer error says the page is not there: stop.
/// Nothing `operation` returns can borrow the loan, so what it read is read
/// again after any navigation, which lends the same bytes.
///
/// ```
/// # use newt_reader_ui::{Frame, Orientation, ReaderPanelLoan, with_restored_frame};
/// fn read<P: ReaderPanelLoan>(panel: &mut P, page: &Frame) -> Option<u8> {
///     let first = with_restored_frame(panel, page, Orientation::default(), |loan| loan[0]);
///     first.ok()?.ok()
/// }
/// ```
///
/// ```compile_fail
/// # use newt_reader_ui::{Frame, Orientation, ReaderPanelLoan, with_restored_frame};
/// fn read<P: ReaderPanelLoan>(panel: &mut P, page: &Frame) -> Option<u8> {
///     let first = with_restored_frame(panel, page, Orientation::default(), |loan| &loan[0]);
///     first.ok()?.ok().copied()
/// }
/// ```
pub fn with_restored_frame<P: ReaderPanelLoan, R>(
    panel: &mut P,
    logical: &Frame,
    orientation: Orientation,
    operation: impl for<'loan> FnOnce(&'loan mut [u8]) -> R,
) -> Result<Result<R, Status>, Status> {
    let result = panel.with_parse(operation);
    match panel.with_frame(|native| restore_native_frame_prefix(logical, native, FRAME_BYTES, orientation)) {
        Ok(true) => Ok(result),
        Ok(false) => Err(Status::IoError),
        Err(status) => Err(status),
    }
}
