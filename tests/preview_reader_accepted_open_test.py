#!/usr/bin/env python3
"""Real-firmware preview test proving an accepted Reading-settings Save reopen
runs one reading-stats lease against the pre-save acknowledgement before
writing the deferred accepted-open checkpoint (#197), with a negative control.
"""
from pathlib import Path
import re
import tempfile

from preview_reader_cancel_test import rust_preview
from gate_tier import negative_controls
from preview_reader_save_timeout_test import Saves


# Observe the real mounted checkpoint at the call sites. These probes are
# compiled into a private preview binary and never run on firmware.
ACK_TRACE = (
    'reader_book_run.rs',
    '    let initialize = indexed.is_some();',
    """    fn trace_ack(label: &str, checkpoint: &ReaderCheckpoint, digest: &Digest) {
        extern crate std;
        use std::io::Write;
        let path = std::path::PathBuf::from(std::env::var_os("NEWT_PREVIEW_DIR").unwrap());
        let mut trace = std::fs::OpenOptions::new().create(true).append(true)
            .open(path.join("serial.log")).unwrap();
        let seq = checkpoint.acknowledged_for(digest).map_or(0, |ack| ack.sequence);
        writeln!(trace, "Accepted-open {label} {seq}").unwrap();
    }
    let initialize = indexed.is_some();""",
)
TRACE_LEASE = (
    'reader_book_run.rs',
    '                        let admitted = checkpoint.stats(',
    """                        if step == BookStep::Save {
                            trace_ack("lease", checkpoint.checkpoint, &opened_digest);
                        }
                        let admitted = checkpoint.stats(""",
)
TRACE_SAVE = (
    'reader_book_run.rs',
    '                        if admission.deferred { continue; }',
    """                        if step == BookStep::Save {
                            trace_ack("saved", checkpoint.checkpoint, &opened_digest);
                        } else if reflow.is_some() {
                            trace_ack("reflow", checkpoint.checkpoint, &opened_digest);
                        }
                        if admission.deferred { continue; }""",
)
DROP_ACCEPTED_OPEN = (
    'reader_image_app.rs',
    'Some(BookStep::Save), false, None, None)',
    'None, false, None, None)',
)


def accepted_open_problem(binary):
    with tempfile.TemporaryDirectory(prefix='newt-accepted-open-') as td:
        saves = Saves(binary, Path(td), 'text size')
        log = saves.play(saves.verified)
        events = re.findall(r'^Accepted-open (\w+) (\d+)$', log, re.M)
        if [event for event, _ in events] != ['reflow', 'lease', 'saved']:
            return f'expected one lease and save after reflow, got {events}'
        reflow, leased, saved = (int(seq) for _, seq in events)
        if not reflow or leased != reflow or saved != reflow + 1:
            return f'lease missed the pre-save acknowledgement: {events}'


def main():
    probes = [ACK_TRACE, TRACE_LEASE, TRACE_SAVE]
    if problem := accepted_open_problem(rust_preview.control(probes, optimize=False)):
        raise SystemExit(f'FAIL accepted open: {problem}')
    print('PASS accepted-open lease sees the reflow acknowledgement exactly once')
    if not negative_controls(__file__):
        return
    problem = accepted_open_problem(rust_preview.control([*probes, DROP_ACCEPTED_OPEN], optimize=False))
    if not problem or 'expected one lease and save after reflow' not in problem:
        raise SystemExit(f'FAIL control drop-accepted-open: {problem}')
    print(f'PASS control drop-accepted-open: {problem}')


if __name__ == '__main__':
    main()
