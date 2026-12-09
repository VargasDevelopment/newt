// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander Wi-Fi memory leaves
//! (`newt_c3_board::wifi_memory::*`) and the real `rust/firmware/wifi_memory.rs`
//! over scripted C-ABI linker symbols and native fakes.
#[cfg(feature = "dev-usb")]
use core::ffi::c_void;
use std::sync::Mutex;

#[allow(dead_code)]
#[path = "../../firmware/wifi_memory.rs"]
pub mod firmware_wifi_memory;

use newt_c3_board::wifi_memory::{self, WifiLend};

const LENT_RANGE_BYTES: usize = 4096;
const LEND_ERROR_CODE: i32 = -0x0103;

/// C-ABI mirror matching `newt_c3_board::wifi_memory::WifiLend`.
#[repr(C)]
struct RawWifiLend {
    bytes: i32,
    error: i32,
}

const _: () = {
    assert!(core::mem::size_of::<RawWifiLend>() == 8);
    assert!(core::mem::align_of::<RawWifiLend>() == 4);
    assert!(core::mem::size_of::<WifiLend>() == core::mem::size_of::<RawWifiLend>());
    assert!(core::mem::align_of::<WifiLend>() == core::mem::align_of::<RawWifiLend>());
    assert!(core::mem::offset_of!(WifiLend, bytes) == 0);
    assert!(core::mem::offset_of!(WifiLend, error) == 4);
    assert!(core::mem::size_of::<firmware_wifi_memory::WifiLend>() == 8);
};

#[cfg(feature = "dev-usb")]
pub mod serial_console {
    use std::cell::RefCell;

    pub struct SerialConsole {
        pub lines: RefCell<Vec<String>>,
        pub allow_write: RefCell<bool>,
    }

    impl SerialConsole {
        pub fn new() -> Self {
            Self {
                lines: RefCell::new(Vec::new()),
                allow_write: RefCell::new(true),
            }
        }

        pub fn set_allow_write(&self, allow: bool) {
            *self.allow_write.borrow_mut() = allow;
        }

        pub fn take_lines(&self) -> Vec<String> {
            core::mem::take(&mut *self.lines.borrow_mut())
        }
    }
}

#[cfg(feature = "dev-usb")]
pub mod dev_usb {
    pub struct Bridge {
        pub output_pending: bool,
        pub request_pending: bool,
    }

    impl Bridge {
        pub fn quiet() -> Self {
            Self {
                output_pending: false,
                request_pending: false,
            }
        }

        pub fn output_pending(&self) -> bool {
            self.output_pending
        }

        pub fn request_pending(&self) -> bool {
            self.request_pending
        }
    }
}

#[cfg(feature = "dev-usb")]
pub mod app_runtime {
    pub mod trace {
        use crate::serial_console::SerialConsole;
        use std::fmt;

        pub fn row(log: &SerialConsole, maximum: usize, arguments: fmt::Arguments<'_>) -> bool {
            let text = fmt::format(arguments);
            assert!(
                !text.is_empty() && text.len() <= maximum,
                "formatted row length {} exceeded cap {}",
                text.len(),
                maximum
            );
            if !*log.allow_write.borrow() {
                return false;
            }
            log.lines.borrow_mut().push(text);
            true
        }
    }
}

#[cfg(feature = "dev-usb")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WalkEntry {
    start: usize,
    end: usize,
    block: usize,
    size: usize,
    used: u8,
}

struct FakeState {
    lend_calls: Vec<(usize, usize)>,
    lend_scripted_bytes: Option<i32>,
    lend_scripted_error: i32,
    #[cfg(feature = "wifi-update")]
    ctor_log: Vec<&'static str>,
    #[cfg(feature = "dev-usb")]
    walk_calls: usize,
    #[cfg(feature = "dev-usb")]
    walk_entries: Vec<WalkEntry>,
}

impl FakeState {
    const fn new() -> Self {
        Self {
            lend_calls: Vec::new(),
            lend_scripted_bytes: None,
            lend_scripted_error: 0,
            #[cfg(feature = "wifi-update")]
            ctor_log: Vec::new(),
            #[cfg(feature = "dev-usb")]
            walk_calls: 0,
            #[cfg(feature = "dev-usb")]
            walk_entries: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.lend_calls.clear();
        self.lend_scripted_bytes = None;
        self.lend_scripted_error = 0;
        #[cfg(feature = "wifi-update")]
        self.ctor_log.clear();
        #[cfg(feature = "dev-usb")]
        {
            self.walk_calls = 0;
            self.walk_entries.clear();
        }
    }
}

static STATE: Mutex<FakeState> = Mutex::new(FakeState::new());

// Reading-only and full builds always define the lent static range markers.
core::arch::global_asm!(
    ".data",
    ".balign 16",
    ".globl _newt_wifi_start",
    "_newt_wifi_start:",
    ".zero 4096",
    ".globl _newt_wifi_end",
    "_newt_wifi_end:",
);

#[cfg(all(feature = "wifi-update", not(empty_ctors)))]
unsafe extern "C" fn fake_ctor_first() {
    STATE.lock().unwrap().ctor_log.push("ctor_1");
}

#[cfg(all(feature = "wifi-update", not(empty_ctors)))]
unsafe extern "C" fn fake_ctor_second() {
    STATE.lock().unwrap().ctor_log.push("ctor_2");
}

#[cfg(all(feature = "wifi-update", not(empty_ctors)))]
unsafe extern "C" fn fake_ctor_sentinel() {
    // Record without panicking across the `extern "C"` boundary; the Rust
    // caller asserts this sentinel never appears in `ctor_log`.
    STATE.lock().unwrap().ctor_log.push("ctor_sentinel");
}

// Keep `_newt_wifi_init_{start,end}` absent in reading-only (`!wifi-update`)
// builds so linking proves the disabled update boot carries zero constructor
// table references.
#[cfg(all(feature = "wifi-update", not(empty_ctors)))]
core::arch::global_asm!(
    ".section .data.rel.ro,\"aw\",@progbits",
    ".balign 8",
    ".globl _newt_wifi_init_start",
    "_newt_wifi_init_start:",
    ".quad {ctor_first}",
    ".quad {ctor_second}",
    ".globl _newt_wifi_init_end",
    "_newt_wifi_init_end:",
    ".quad {ctor_sentinel}",
    ctor_first = sym fake_ctor_first,
    ctor_second = sym fake_ctor_second,
    ctor_sentinel = sym fake_ctor_sentinel,
);

// Valid empty constructor table: both markers share one address with no
// function-pointer storage at or after the boundary (zeroed non-pointer word).
#[cfg(all(feature = "wifi-update", empty_ctors))]
core::arch::global_asm!(
    ".section .data.rel.ro,\"aw\",@progbits",
    ".balign 8",
    ".globl _newt_wifi_init_start",
    ".globl _newt_wifi_init_end",
    "_newt_wifi_init_start:",
    "_newt_wifi_init_end:",
    ".quad 0",
);

unsafe extern "C" {
    static _newt_wifi_start: [u8; 0];
    static _newt_wifi_end: [u8; 0];
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_lend_memory(start: usize, end: usize, bytes: *mut i32) -> i32 {
    assert!(
        !bytes.is_null(),
        "newt_wifi_lend_memory must receive a non-null bytes output pointer"
    );
    // SAFETY: caller passes an exclusive initialized `i32` out-parameter.
    assert_eq!(
        unsafe { *bytes },
        0,
        "newt_wifi_lend_memory bytes out-parameter must start zeroed"
    );
    let mut state = STATE.lock().unwrap();
    state.lend_calls.push((start, end));
    let reported = state
        .lend_scripted_bytes
        .unwrap_or_else(|| end.wrapping_sub(start) as i32);
    // SAFETY: caller exclusively lent `bytes` for this synchronous call.
    unsafe {
        *bytes = reported;
    }
    state.lend_scripted_error
}

// Keep `newt_wifi_memory_report_walk` absent in non-`dev-usb` builds so linking
// proves the disabled DEV feature carries zero symbol reference to the walker.
#[cfg(feature = "dev-usb")]
#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_memory_report_walk(
    context: *mut c_void,
    visit: extern "C" fn(*mut c_void, usize, usize, usize, usize, u8),
) {
    assert!(
        !context.is_null(),
        "newt_wifi_memory_report_walk must receive a non-null context pointer"
    );
    let entries = {
        let mut state = STATE.lock().unwrap();
        state.walk_calls += 1;
        state.walk_entries.clone()
    };
    for entry in entries {
        visit(
            context,
            entry.start,
            entry.end,
            entry.block,
            entry.size,
            entry.used,
        );
    }
}

fn expected_range() -> (usize, usize) {
    let start = core::ptr::addr_of!(_newt_wifi_start) as usize;
    let end = core::ptr::addr_of!(_newt_wifi_end) as usize;
    assert_eq!(end.wrapping_sub(start), LENT_RANGE_BYTES);
    (start, end)
}

fn test_board_lend_contract() {
    STATE.lock().unwrap().reset();
    let (expected_start, expected_end) = expected_range();

    // SAFETY: host fake defines the aligned static range and native leaf.
    let ok = unsafe { wifi_memory::lend() };
    assert_eq!(
        ok,
        WifiLend {
            bytes: LENT_RANGE_BYTES as i32,
            error: 0
        },
        "newt_c3_board::wifi_memory::lend must forward [_newt_wifi_start, _newt_wifi_end) and return exact WifiLend"
    );
    assert_eq!(
        STATE.lock().unwrap().lend_calls,
        vec![(expected_start, expected_end)],
        "newt_c3_board::wifi_memory::lend must pass exact start and end linker addresses"
    );

    // Script a native failure and distinct reported byte count to prove verbatim propagation.
    {
        let mut state = STATE.lock().unwrap();
        state.reset();
        state.lend_scripted_bytes = Some(1024);
        state.lend_scripted_error = LEND_ERROR_CODE;
    }
    // SAFETY: host fake allows repeated testing of error propagation.
    let err = unsafe { wifi_memory::lend() };
    assert_eq!(
        err,
        WifiLend {
            bytes: 1024,
            error: LEND_ERROR_CODE
        },
        "newt_c3_board::wifi_memory::lend must propagate native error code and written byte count verbatim"
    );
    assert_eq!(
        STATE.lock().unwrap().lend_calls,
        vec![(expected_start, expected_end)],
        "newt_c3_board::wifi_memory::lend must invoke newt_wifi_lend_memory exactly once on error"
    );
}

fn test_firmware_lend_forwarding() {
    {
        let mut state = STATE.lock().unwrap();
        state.reset();
        state.lend_scripted_bytes = Some(22528);
        state.lend_scripted_error = LEND_ERROR_CODE;
    }
    let (expected_start, expected_end) = expected_range();
    // SAFETY: host fake defines the aligned static range and native leaf.
    let result = unsafe { firmware_wifi_memory::lend() };
    assert_eq!(
        result,
        WifiLend {
            bytes: 22528,
            error: LEND_ERROR_CODE
        },
        "firmware::wifi_memory::lend must forward through newt_c3_board::wifi_memory::lend"
    );
    assert_eq!(
        STATE.lock().unwrap().lend_calls,
        vec![(expected_start, expected_end)],
        "firmware::wifi_memory::lend must pass exact linker range through Salamander"
    );
}

#[cfg(feature = "wifi-update")]
fn test_constructors_contract() {
    STATE.lock().unwrap().reset();
    // SAFETY: host fake defines the deferred constructor table markers.
    unsafe { wifi_memory::run_constructors() };
    let board_log = core::mem::take(&mut STATE.lock().unwrap().ctor_log);
    assert!(
        !board_log.contains(&"ctor_sentinel"),
        "run_constructors must never call or read past _newt_wifi_init_end"
    );
    #[cfg(not(empty_ctors))]
    assert_eq!(
        board_log,
        vec!["ctor_1", "ctor_2"],
        "newt_c3_board::wifi_memory::run_constructors must call every deferred constructor in ascending order"
    );
    #[cfg(empty_ctors)]
    assert!(
        board_log.is_empty(),
        "newt_c3_board::wifi_memory::run_constructors must do nothing when start == end"
    );

    STATE.lock().unwrap().reset();
    // SAFETY: host fake defines the deferred constructor table markers.
    unsafe { firmware_wifi_memory::run_constructors() };
    let fw_log = core::mem::take(&mut STATE.lock().unwrap().ctor_log);
    assert!(
        !fw_log.contains(&"ctor_sentinel"),
        "run_constructors must never call or read past _newt_wifi_init_end"
    );
    #[cfg(not(empty_ctors))]
    assert_eq!(
        fw_log,
        vec!["ctor_1", "ctor_2"],
        "firmware::wifi_memory::run_constructors must forward through newt_c3_board::wifi_memory::run_constructors"
    );
    #[cfg(empty_ctors)]
    assert!(
        fw_log.is_empty(),
        "firmware::wifi_memory::run_constructors must handle empty constructor table"
    );
}

#[cfg(feature = "dev-usb")]
fn test_board_report_walk_forwarding() {
    // Fixed-capacity scalar recorder matching the no-allocation, no-panic
    // visitor contract under SDK heap locks.
    struct Recorder {
        rows: [(usize, usize, usize, usize, bool); 4],
        len: usize,
    }
    impl Recorder {
        const fn new() -> Self {
            Self {
                rows: [(0, 0, 0, 0, false); 4],
                len: 0,
            }
        }
    }
    impl wifi_memory::HeapWalkVisitor for Recorder {
        fn visit(&mut self, start: usize, end: usize, block: usize, size: usize, used: bool) {
            if self.len < self.rows.len() {
                self.rows[self.len] = (start, end, block, size, used);
            }
            self.len = self.len.wrapping_add(1);
        }
    }

    // Empty walk invokes visitor zero times.
    STATE.lock().unwrap().reset();
    let mut empty = Recorder::new();
    // SAFETY: host fake executes synchronous sequential walk without retaining pointers.
    unsafe { wifi_memory::report_walk(&mut empty) };
    assert_eq!(
        STATE.lock().unwrap().walk_calls,
        1,
        "newt_c3_board::wifi_memory::report_walk must call newt_wifi_memory_report_walk"
    );
    assert_eq!(empty.len, 0);

    // Multi-block walk verifies exact scalar projection and non-zero `used` conversion.
    {
        let mut state = STATE.lock().unwrap();
        state.reset();
        state.walk_entries = vec![
            WalkEntry {
                start: 0x3fc8_0000,
                end: 0x3fc9_0000,
                block: 0x3fc8_0100,
                size: 4096,
                used: 0,
            },
            WalkEntry {
                start: 0x3fc8_0000,
                end: 0x3fc9_0000,
                block: 0x3fc8_1100,
                size: 8192,
                used: 1,
            },
            WalkEntry {
                start: 0x3fc9_0000,
                end: 0x3fc9_5800,
                block: 0x3fc9_0020,
                size: 21504,
                used: 0xff,
            },
        ];
    }
    let mut recorded = Recorder::new();
    // SAFETY: host fake executes synchronous sequential walk without retaining pointers.
    unsafe { wifi_memory::report_walk(&mut recorded) };
    assert_eq!(recorded.len, 3);
    assert_eq!(
        &recorded.rows[..recorded.len],
        &[
            (0x3fc8_0000, 0x3fc9_0000, 0x3fc8_0100, 4096, false),
            (0x3fc8_0000, 0x3fc9_0000, 0x3fc8_1100, 8192, true),
            (0x3fc9_0000, 0x3fc9_5800, 0x3fc9_0020, 21504, true),
        ],
        "newt_c3_board::wifi_memory::report_walk must project exact fields and map used != 0 to bool"
    );
}

#[cfg(feature = "dev-usb")]
const REPORT_WALK_FIXTURE: &[WalkEntry] = &[
    // Heap 0: total 0x10000 (65536), free 1200 + 9000 + 3000 = 13200 (largest 9000);
    // used blocks: 8191 (<8192 -> excluded), 8192 (exact threshold -> included).
    WalkEntry { start: 0x3fc8_0000, end: 0x3fc9_0000, block: 0x3fc8_0020, size: 1200, used: 0 },
    WalkEntry { start: 0x3fc8_0000, end: 0x3fc9_0000, block: 0x3fc8_0500, size: 8191, used: 1 },
    WalkEntry { start: 0x3fc8_0000, end: 0x3fc9_0000, block: 0x3fc8_2500, size: 9000, used: 0 },
    WalkEntry { start: 0x3fc8_0000, end: 0x3fc9_0000, block: 0x3fc8_4900, size: 8192, used: 1 },
    WalkEntry { start: 0x3fc8_0000, end: 0x3fc9_0000, block: 0x3fc8_6900, size: 3000, used: 0 },
    // Heap 1: total 0x5800 (22528), one used block 21504 (included) and one free block 512.
    WalkEntry { start: 0x3fc9_0000, end: 0x3fc9_5800, block: 0x3fc9_0040, size: 21504, used: 2 },
    WalkEntry { start: 0x3fc9_0000, end: 0x3fc9_5800, block: 0x3fc9_5440, size: 512, used: 0 },
];

#[cfg(feature = "dev-usb")]
fn test_firmware_report_state_machine_and_walk_semantics() {
    use crate::{dev_usb::Bridge, serial_console::SerialConsole};
    use firmware_wifi_memory::report::WifiLendReport;

    assert_eq!(core::mem::size_of::<WifiLendReport>(), 16);

    {
        let mut state = STATE.lock().unwrap();
        state.reset();
        state.walk_entries.extend_from_slice(REPORT_WALK_FIXTURE);
    }

    let mut report = WifiLendReport::new(WifiLend {
        bytes: 22528,
        error: -7,
    });
    let mut log = SerialConsole::new();

    // (arm_first, allow_write, output_pending, request_pending, expected_walks, expected_line, witness)
    let steps: &[(bool, bool, bool, bool, usize, Option<&str>, &str)] = &[
        (false, true, false, false, 0, None, "unarmed report must neither log nor walk"),
        (true, true, true, false, 0, None, "bridge output_pending must defer report without walking"),
        (false, true, false, true, 0, None, "bridge request_pending must defer report without walking"),
        (false, false, false, false, 0, None, "backpressure on lent row must retry next pass without walking"),
        (false, true, false, false, 0, Some("Newt Wi-Fi memory lent: 22528 bytes, error -7\n"),
         "first quiet pass must emit the exact Wi-Fi lent summary row"),
        (false, false, false, false, 1, None, "backpressure on heap 0 must retry same heap index"),
        (false, true, false, false, 2, Some("Newt heap 0: at=0x3fc80000 size=65536 free=13200 largest=9000\n"),
         "heap summary must sum only free blocks and track largest free block"),
        (false, true, false, false, 3, Some("Newt heap 1: at=0x3fc90000 size=22528 free=512 largest=512\n"),
         "second heap summary must reflect heap 1 start/size/free/largest"),
        (false, true, false, false, 4, None, "pass past last heap must transition silently to block phase"),
        (false, false, false, false, 5, None, "backpressure on block 0 must retry same block index"),
        (false, true, false, false, 6, Some("Newt heap block 0: heap=0 at=0x3fc84900 size=8192\n"),
         "large block walk must include used blocks with size >= 8192 and skip free or <8192 blocks"),
        (false, true, false, false, 7, Some("Newt heap block 1: heap=1 at=0x3fc90040 size=21504\n"),
         "large block walk must report exact heap index and block address for subsequent heaps"),
        (false, true, false, false, 8, None, "pass past last large block must mark report done"),
        (false, true, false, false, 8, None, "completed report must neither log nor walk on later passes"),
        (false, true, false, false, 8, None, "completed report must stay idle on repeated passes"),
    ];

    for &(arm_first, allow_write, output_pending, request_pending, expected_walks, expected_line, witness) in steps {
        if arm_first {
            report.arm();
        }
        log.set_allow_write(allow_write);
        let bridge = Bridge { output_pending, request_pending };
        report.publish(&mut log, &bridge);
        let expected: Vec<String> = expected_line.into_iter().map(str::to_owned).collect();
        assert_eq!(log.take_lines(), expected, "{witness}");
        assert_eq!(STATE.lock().unwrap().walk_calls, expected_walks, "{witness}");
    }
}

#[cfg(feature = "dev-usb")]
fn test_firmware_report_empty_walk_and_wrapping() {
    use crate::{dev_usb::Bridge, serial_console::SerialConsole};
    use firmware_wifi_memory::report::WifiLendReport;

    // Empty walk transitions cleanly through lent -> heaps -> blocks -> done.
    STATE.lock().unwrap().reset();
    let mut report = WifiLendReport::new(WifiLend { bytes: 0, error: 0 });
    let mut log = SerialConsole::new();
    let quiet = Bridge::quiet();
    report.arm();
    report.publish(&mut log, &quiet);
    assert_eq!(
        log.take_lines(),
        vec!["Newt Wi-Fi memory lent: 0 bytes, error 0\n"]
    );
    report.publish(&mut log, &quiet); // heaps not found -> switches to blocks
    assert!(log.take_lines().is_empty());
    report.publish(&mut log, &quiet); // blocks not found -> done
    assert!(log.take_lines().is_empty());
    let walks = STATE.lock().unwrap().walk_calls;
    assert_eq!(walks, 2);
    report.publish(&mut log, &quiet); // done -> no walk
    assert_eq!(STATE.lock().unwrap().walk_calls, walks);

    // Inverted end < start must wrap cleanly without panicking.
    {
        let mut state = STATE.lock().unwrap();
        state.reset();
        state.walk_entries = vec![WalkEntry {
            start: 0x3fc9_0000,
            end: 0x3fc8_fff0,
            block: 0x3fc9_0000,
            size: 16,
            used: 0,
        }];
    }
    let mut wrapping_report = WifiLendReport::new(WifiLend { bytes: 0, error: 0 });
    wrapping_report.arm();
    wrapping_report.publish(&mut log, &quiet);
    let _ = log.take_lines();
    wrapping_report.publish(&mut log, &quiet);
    let expected_size = 0x3fc8_fff0usize.wrapping_sub(0x3fc9_0000usize);
    assert_eq!(
        log.take_lines(),
        vec![format!(
            "Newt heap 0: at=0x3fc90000 size={} free=16 largest=16\n",
            expected_size
        )]
    );
}

fn main() {
    test_board_lend_contract();
    test_firmware_lend_forwarding();
    #[cfg(feature = "wifi-update")]
    test_constructors_contract();
    #[cfg(feature = "dev-usb")]
    {
        test_board_report_walk_forwarding();
        test_firmware_report_state_machine_and_walk_semantics();
        test_firmware_report_empty_walk_and_wrapping();
    }
}
