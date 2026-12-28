use newt_core::{frame::{FRAME_BYTES, restore_native_frame_prefix}, zip_container::Status};
use newt_phased_reader::phase_storage::BuildLoan;
use newt_reader_ui::{Frame, Orientation, ReaderPanelLoan, with_restored_frame};

/// The SDK's display frame: lent whole, and white when it comes back.
struct Panel {
    frame: Box<Frame>,
    lends: bool,
    draws: bool,
}
impl BuildLoan for Panel {
    fn with_parse<R>(&mut self, operation: impl for<'a> FnOnce(&'a mut [u8]) -> R) -> Result<R, Status> {
        let result = self.lends.then(|| operation(&mut self.frame[..]));
        self.frame.fill(0xff);
        result.ok_or(Status::OutOfMemory)
    }
}
impl ReaderPanelLoan for Panel {
    fn with_frame<R>(&mut self, paint: impl for<'frame> FnOnce(&'frame mut Frame) -> R) -> Result<R, Status> {
        self.draws.then(|| paint(&mut self.frame)).ok_or(Status::IoError)
    }
}

#[test]
fn every_way_out_of_the_loan_restores_the_page() {
    let mut logical = [0u8; FRAME_BYTES];
    for (at, byte) in logical.iter_mut().enumerate() {
        *byte = (at * 31 % 251) as u8;
    }
    for orientation in [Orientation::Portrait, Orientation::LandscapeCcw, Orientation::LandscapeCw] {
        let mut page = Box::new([0u8; FRAME_BYTES]);
        assert!(restore_native_frame_prefix(&logical, &mut page, FRAME_BYTES, orientation));
        let panel = |lends, draws| Panel { frame: page.clone(), lends, draws };
        let used = |loan: &mut [u8]| {
            assert_eq!(loan.len(), FRAME_BYTES);
            loan.fill(0x5a);
        };
        let mut lent = panel(true, true);
        assert!(matches!(with_restored_frame(&mut lent, &logical, orientation, used), Ok(Ok(()))));
        assert!(lent.frame == page, "a page after a loan");
        let failed = with_restored_frame(&mut lent, &logical, orientation, |loan| { used(loan); Err::<(), _>("refused") });
        assert!(matches!(failed, Ok(Ok(Err("refused")))));
        assert!(lent.frame == page, "a page after a refused operation");
        // A loan that could not be taken may have cleared the frame too.
        let mut kept = panel(false, true);
        let result = with_restored_frame(&mut kept, &logical, orientation, used);
        assert!(matches!(result, Ok(Err(Status::OutOfMemory))));
        assert!(kept.frame == page, "a page without a loan");
        let mut blank = panel(true, false);
        assert!(with_restored_frame(&mut blank, &logical, orientation, used).is_err(), "a page that is not there");
    }
}
