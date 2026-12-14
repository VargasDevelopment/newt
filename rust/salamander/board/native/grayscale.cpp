// SPDX-License-Identifier: MIT
// Existing SDK operations only. Rust selects planes, refreshes and fallbacks.
#include "board.h"
#include <FreeInkDisplay.h>
#if FREEINK_DEVICE_EEGO_A4
#include "a4_display.h"
#include "a4_peripherals.h"
#include "a4_wake_trace.h"
#endif
extern "C" const freeink::BinaryGrayRegion newt_stage_focus_regions[3];
namespace {
using Display = freeink::FreeInkDisplay;
using Region = freeink::BinaryGrayRegion;
static_assert(sizeof(Region) == 8 && alignof(Region) == 2);
static_assert(offsetof(Region, x) == 0 && offsetof(Region, y) == 2 &&
              offsetof(Region, width) == 4 && offsetof(Region, height) == 6);
// Refresh both bars together with the driver's neutral WW waveform in the gap.
constexpr bool kStageFocusNeutralGaps = true;
constexpr auto kStageFocusCount = sizeof(newt_stage_focus_regions) / sizeof(Region);
}

// Rust checks the immutable array in its const initializer. The SDK cannot
// inspect imported values at compile time and still validates before use.
template<>
struct freeink::BinaryGrayPlanBinding<newt_stage_focus_regions, kStageFocusCount, kStageFocusNeutralGaps> {
    inline static constexpr freeink::BinaryGrayRegionPlan plan{
        newt_stage_focus_regions, kStageFocusCount, kStageFocusNeutralGaps};
};
extern "C" {
int32_t nb_gray_encoding(void* pointer, uint32_t mode, uint32_t* out) {
    if (!pointer || !out) return NB_NULL;
    if (mode > 2) return NB_MODE;
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    if (!lock.owns(pointer)) return NB_IO;
#endif
    // The UC8279 panels use absolute planes. Their differential overlay
    // modes need separate optical qualification.
    const auto controller = BoardConfig::ACTIVE.displayController;
    if (mode == static_cast<uint32_t>(freeink::GrayscaleMode::Overlay) &&
        (controller == BoardConfig::DisplayController::UC8279
#if FREEINK_DEVICE_EEGO_A4
         || controller == BoardConfig::DisplayController::UC8279C
#endif
        )) {
        *out = static_cast<uint32_t>(freeink::GrayscaleEncoding::Unsupported);
        return NB_OK;
    }
    *out = static_cast<uint32_t>(static_cast<Display*>(pointer)->grayscaleCapabilities(static_cast<freeink::GrayscaleMode>(mode)).encoding);
    return NB_OK;
}
int32_t nb_gray_base(void* pointer, uint32_t mode, uint32_t binary, uint32_t refresh, uint32_t off, uint32_t* accepted) {
    if (!pointer || !accepted) return NB_NULL;
    if (mode > 2 || binary > 1 || refresh > 2 || off > 1) return NB_MODE;
    auto& display = *static_cast<Display*>(pointer);
    const auto selected = static_cast<freeink::GrayscaleMode>(mode);
#if FREEINK_DEVICE_EEGO_A4
    if (selected == freeink::GrayscaleMode::Overlay) {
        *accepted = false;
        return NB_OK;
    }
    salamander::a4::DisplayLock lock;
    if (!lock.owns(pointer)) return NB_IO;
#endif
    const auto fallback = static_cast<Display::RefreshMode>(refresh);
    // A failed controller transaction needs the caller's B/W repaint path.
    *accepted = display.displayCommitted() &&
        (binary ? display.displayGrayscaleBaseWithBinaryRegions<newt_stage_focus_regions, kStageFocusCount, kStageFocusNeutralGaps>(selected, fallback, off != 0)
                : display.displayGrayscaleBase(selected, fallback, off != 0));
    return NB_OK;
}
int32_t nb_gray_copy(void* pointer, uint32_t plane, const uint8_t* bytes, size_t length) {
    if (!pointer) return NB_NULL;
    if (plane > 1) return NB_MODE;
    auto& display = *static_cast<Display*>(pointer);
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    if (!lock.owns(pointer)) return NB_IO;
#endif
    if (!bytes) { bytes = display.getFrameBuffer(); length = display.getBufferSize(); }
    if (!bytes || !length || length != display.getBufferSize()) return NB_LENGTH;
    if (plane == 0) display.copyGrayscaleLsbBuffers(bytes);
    else display.copyGrayscaleMsbBuffers(bytes);
    return display.displayCommitted() ? NB_OK : NB_IO;
}
int32_t nb_gray_display(void* pointer, uint32_t off) {
    if (!pointer) return NB_NULL;
    if (off > 1) return NB_MODE;
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    if (!lock.owns(pointer)) return NB_IO;
    salamander::a4::wake_trace::Paint paint{salamander::a4::wake_trace::GrayPaint};
    // A4 stages absolute planes in memory. Only this call refreshes the panel.
    salamander::a4::discard_boot_clock();
    salamander::a4::start_touch();
    return paint.done(static_cast<Display*>(pointer)->displayGrayBuffer(off != 0)) ? NB_OK : NB_IO;
#else
    return static_cast<Display*>(pointer)->displayGrayBuffer(off != 0) ? NB_OK : NB_IO;
#endif
}
int32_t nb_gray_binary_focus(void* pointer, uint32_t mask, uint32_t off, uint32_t* accepted) {
    if (!pointer || !accepted) return NB_NULL;
    if (off > 1) return NB_MODE;
    auto& display = *static_cast<Display*>(pointer);
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    if (!lock.owns(pointer)) return NB_IO;
#endif
    *accepted = display.displayBinaryGrayRegions<newt_stage_focus_regions, kStageFocusCount, kStageFocusNeutralGaps>(display.getFrameBuffer(), mask, off != 0);
    return NB_OK;
}
int32_t nb_gray_cleanup_frame(void* pointer) {
    if (!pointer) return NB_NULL;
    auto& display = *static_cast<Display*>(pointer);
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    if (!lock.owns(pointer)) return NB_IO;
#endif
    display.cleanupGrayscaleBuffers(display.getFrameBuffer());
    return display.displayCommitted() ? NB_OK : NB_IO;
}
}
