// SPDX-License-Identifier: MIT
// Bench-only A4 wake-to-read trace. Built only with NEWT_A4_WAKE_TRACE=1
// (tools/firmware-build-a4.py --wake-trace); every call below is an empty
// inline function otherwise, so shipping images carry no trace code or data.
#pragma once

#include <cstddef>
#include <cstdint>

namespace salamander::a4::wake_trace {

// IDs are a wire format shared with tools/a4_wake_trace.py, which reads this
// list, and with newt_c3_board::wake_trace::Event for the Rust-owned range.
// The ID picks the ring: 0x20..0x2f the touch loader's, 0x30..0x3f the input
// producer's, any other the UI task's. One writer per ring: the first task to
// record claims it, and a record from any other marks the ring foreign.
#define NEWT_A4_WAKE_EVENTS(X) \
    X(Setup, 0x01)          /* arg: reset reason << 8 | wake cause */ \
    X(BoardBus, 0x02)       /* arg: 1 GPIO6 drives the SD rail */ \
    X(PanelBegin, 0x03) \
    X(PanelReady, 0x04) \
    X(MountBegin, 0x05) \
    X(MountEnd, 0x06)       /* arg: NB status */ \
    X(ClockBegin, 0x07)     /* nb_clock_read: boot snapshot, or Stats inside 0x45..0x46 */ \
    X(ClockLeaseWait, 0x08) /* arg: RTOS ticks the read waited behind the touch lease */ \
    X(ClockEnd, 0x09)       /* arg: 1 valid time */ \
    X(Loan, 0x0a)           /* first successful build-storage loan only */ \
    X(GslStart, 0x0b)       /* touch lease taken */ \
    X(PaintBegin, 0x0c)     /* arg: B/W refresh mode 0..2, or 0x10 gray */ \
    X(BusyBegin, 0x0d)      /* SDK hook, about 20 ms into a BUSY wait */ \
    X(BusyEnd, 0x0e) \
    X(PaintEnd, 0x0f)       /* arg: 1 committed */ \
    X(TargetPublish, 0x10)  /* arg: touch target generation, low 16 bits */ \
    X(VcomSample, 0x11)     /* the controller was begun again */ \
    X(GslLoadBegin, 0x20)   /* arg: 1 own task, 0 inline on the UI task */ \
    X(GslLoadEnd, 0x21)     /* lease released; arg: 1 Ready, 0 failed */ \
    X(TouchDown, 0x30)      /* arg: 0 panel, 1 Home key */ \
    X(TouchUp, 0x31) \
    X(ButtonDown, 0x32)     /* arg: button mask */ \
    X(ButtonUp, 0x33)       /* arg: button mask */ \
    X(Destination, 0x40)    /* Rust from here on; arg: 0 Home, 1 reader, 2 Books, 3 Quick Start */ \
    X(OpenRoute, 0x41)      /* arg: ReaderOpenRoute bit index */ \
    X(CacheMiss, 0x42)      /* arg: CacheMissReason */ \
    X(RoleBegin, 0x43)      /* arg: 1 working (slow work << 8), 2 page, 3 picture */ \
    X(RoleEnd, 0x44) \
    X(StatsClockBegin, 0x45) \
    X(StatsClockEnd, 0x46) \
    X(ActionAccepted, 0x47) /* arg: button code, or 0x100 for touch */ \
    X(Composed, 0x48)       /* arg: 1 the reader page, 0 its unavailable or error screen */ \
    X(PictureCheck, 0x49)   /* arg: resume_picture::Check, 2 Differs */ \
    X(ActionSettled, 0x4a)  /* recorded only when it drops an action no paint answered */

enum class Event : uint16_t {
#define NEWT_A4_WAKE_EVENT(name, id) name = id,
    NEWT_A4_WAKE_EVENTS(NEWT_A4_WAKE_EVENT)
#undef NEWT_A4_WAKE_EVENT
};

constexpr uint16_t GrayPaint = 0x10;
// Returns false when the transport is not ready; the dump is retried later.
using Writer = bool (*)(const char* line, size_t length);

#if NEWT_A4_WAKE_TRACE
void begin();
void mark(Event event, uint16_t arg = 0);
// Records only the boot's first successful build-storage loan.
void first_loan();
void buttons(uint8_t stable, uint8_t sample);
void gsl_load_begin();
// FreeInkDisplay::setBusyWaitHooks targets. Only waits inside a Paint on the
// UI task are recorded: idle power-off, VCOM sampling and region refreshes
// are outside the attributed paints.
void busy_begin();
void busy_end();
// Display idle task. The freeze after the first answered action's paint
// schedules idle; from then on this writes every ring about every 5 s, after
// the measured window (tools/a4_wake_trace.py: capture with USB detached).
void dump_settled(Writer write);

// Brackets one panel refresh. Declare it after DisplayLock, so it closes
// before the lock opens. done() passes the refresh's result through.
class Paint {
public:
    explicit Paint(uint16_t kind) { mark(Event::PaintBegin, kind); }
    ~Paint() { mark(Event::PaintEnd, committed); }
    bool done(bool ok) { return committed = ok; }
    Paint(const Paint&) = delete;
    Paint& operator=(const Paint&) = delete;

private:
    bool committed = false;
};
#else
inline void begin() {}
inline void mark(Event, uint16_t = 0) {}
inline void first_loan() {}
inline void buttons(uint8_t, uint8_t) {}
inline void gsl_load_begin() {}
inline void dump_settled(Writer) {}
class Paint {
public:
    explicit Paint(uint16_t) {}
    bool done(bool ok) { return ok; }
    Paint(const Paint&) = delete;
    Paint& operator=(const Paint&) = delete;
};
#endif

}  // namespace salamander::a4::wake_trace

#if NEWT_A4_WAKE_TRACE
// newt_c3_board::wake_trace::mark, for the Rust-owned events.
extern "C" void nb_a4_wake_mark(uint16_t event, uint16_t arg);
#endif
