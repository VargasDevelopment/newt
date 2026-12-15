// SPDX-License-Identifier: MIT
#pragma once
#include <cassert>
#include <BoardConfig.h>
#include <GrayscaleCapabilities.h>
#include <freertos/semphr.h>
#include <freertos/task.h>

extern SemaphoreHandle_t display_mutex;
extern bool loader_live;

namespace freeink {
struct BinaryGrayRegion { uint16_t x, y, width, height; };
struct BinaryGrayRegionPlan { const BinaryGrayRegion* regions; uint8_t count; bool neutral; };
template<const BinaryGrayRegion*, uint8_t, bool> struct BinaryGrayPlanBinding;

class FreeInkDisplay {
public:
    enum RefreshMode { FULL_REFRESH, HALF_REFRESH, FAST_REFRESH, READING_WAKE };
    uint8_t frame[96 * 552]{};
    unsigned paints = 0;
    bool asleep = false;
    bool ready = false, no_frame = false, committed = true, sampled = false;
    void require_panel() { assert(ready && committed && !no_frame && "failed display used"); }
    void begin();
    void controllerIdle() { require_panel(); }
    void deepSleep() { assert(ready && !loader_live); asleep = true; }
    uint8_t measureA4Vcom() { assert(ready && "early VCOM"); sampled = true; return 0; }
    void setA4Vcom(uint8_t) { require_panel(); }
    uint8_t* getFrameBuffer() { assert(ready && "early frame"); return no_frame ? nullptr : frame; }
    uint32_t getBufferSize() { return sizeof(frame); }
    uint16_t getDisplayWidth() { return 768; }
    uint16_t getDisplayHeight() { return 552; }
    uint16_t getDisplayWidthBytes() { return 96; }
    uint8_t* lendBuildStorage(uint32_t* bytes) {
        assert(display_mutex->held && "unlocked storage loan");
        *bytes = sizeof(frame);
        return frame;
    }
    void returnBuildStorage() { require_panel(); }
    bool displayCommitted() { return committed; }
    void displayBuffer(RefreshMode, bool) {
        assert(display_mutex->held);
        if (++paints == 1) {
            assert(loader_live && "B/W paint missed touch start");
            vTaskDelay(1);  // Stall the loader mid-write beyond the refresh.
        }
    }
    GrayscaleCapabilities grayscaleCapabilities(GrayscaleMode) { return {}; }
    bool displayGrayscaleBase(GrayscaleMode, RefreshMode, bool) { return true; }
    template<const BinaryGrayRegion*, uint8_t, bool>
    bool displayGrayscaleBaseWithBinaryRegions(GrayscaleMode, RefreshMode, bool) { return false; }
    template<const BinaryGrayRegion*, uint8_t, bool>
    bool displayBinaryGrayRegions(const uint8_t*, uint32_t, bool) { return false; }
    void copyGrayscaleLsbBuffers(const uint8_t*) {}
    void copyGrayscaleMsbBuffers(const uint8_t*) {}
    void cleanupGrayscaleBuffers(const uint8_t*) {}
    bool displayGrayBuffer(bool) {
        assert(display_mutex->held && loader_live && "gray paint missed touch start");
        ++paints;
        // The longer gray refresh gives the loader time to finish.
        vTaskDelay(1);
        assert(loader_live);
        vTaskDelay(1);
        assert(!loader_live);
        return true;
    }
};
}
