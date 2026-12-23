// SPDX-License-Identifier: MIT
// The SDK's wire bytes are the ledger. Decode each activated bank and each
// plane independently of the SDK's LUT declarations.
#include "driver/Uc8279cA4Driver.h"
#include "driver/UcVcom.h"
#include "a4_power.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <cstdio>
#include <vector>

namespace {
using freeink::EpdBus;
using freeink::GrayscaleMode;
using freeink::RefreshMode;
using freeink::Uc8279cA4Driver;
using Bytes = std::vector<uint8_t>;
constexpr size_t Stride = 96;
constexpr size_t Height = 552;
constexpr size_t RamHeight = 600;
constexpr uint8_t Pof = 0x02, Dslp = 0x07, Old = 0x10, Drf = 0x12, New = 0x13;

struct Row {
    int net = 0;
    int whiteward = 0;
    std::array<unsigned, 7> groups{};
};

Row decode(const Bytes& data) {
    assert((data.size() == 49 || data.size() == 42) && "LUT record size");
    Row row;
    for (size_t at = 0; at < data.size(); at += 7) {
        int net = 0;
        unsigned frames = 0;
        for (size_t phase = at + 1; phase < at + 5; ++phase) {
            const unsigned rail = data[phase] >> 6;
            const int ticks = data[phase] & 63;
            assert(rail < 3 && "illegal source rail");
            net += rail == 1 ? ticks : rail == 2 ? -ticks : 0;
            row.whiteward += rail == 2 ? ticks : 0;
            frames += ticks;
        }
        if (frames) {
            assert(data[at] == 1 && data[at + 5] == 1 && data[at + 6] == 1 &&
                   "active seven-byte LUT framing");
        }
        row.groups[at / 7] = frames;
        row.net += net;
    }
    return row;
}

struct Paint {
    std::array<Row, 5> bank{};
    Bytes old;
    Bytes next;
    size_t command;
    uint8_t interval;  // CDI; its reset value is not documented, so 0 = unsent.

    const Row& drive(size_t byte, unsigned bit) const {
        const bool was = (old[byte] >> bit) & 1;
        const bool is = (next[byte] >> bit) & 1;
        return bank[was ? (is ? 1 : 3) : (is ? 2 : 4)];
    }
    int pixel(size_t byte, unsigned bit) const { return drive(byte, bit).net; }
};

struct Fixture {
    EpdBus bus;
    Uc8279cA4Driver panel;
    Bytes frame = Bytes(Stride * Height);
    std::array<Bytes, 5> bank;
    Bytes old;
    Bytes next;
    uint8_t interval = 0;
    size_t scanned = 0;

    Fixture() {
        fakePowered = false;
        for (size_t i = 0; i < frame.size(); ++i) {
            frame[i] = uint8_t((i / Stride) ^ (i % Stride) ^ 0x55);
        }
        panel.begin(bus);
    }

    std::vector<Paint> paints() {
        std::vector<Paint> result;
        for (; scanned < bus.writes.size(); ++scanned) {
            const auto& write = bus.writes[scanned];
            const auto c = write.command;
            if (c >= 0x20 && c <= 0x24) bank[c - 0x20] = write.bytes;
            if (c == Old) old = write.bytes;
            if (c == New) next = write.bytes;
            if (c == 0x00) interval = 0;
            if (c == 0x50) interval = write.bytes.at(0);
            if (c != Drf) continue;
            Paint paint{{}, old, next, scanned, interval};
            assert(old.size() == RamHeight * Stride && next.size() == old.size());
            for (size_t row = 0; row < bank.size(); ++row) {
                paint.bank[row] = decode(bank[row]);
                assert(paint.bank[row].groups == paint.bank[0].groups && "group differs from VCOM");
            }
            assert(paint.bank[0].net == 0 && "VCOM source drive");
            result.push_back(std::move(paint));
        }
        return result;
    }

    Bytes wire(const Bytes& input) const {
        Bytes result(RamHeight * Stride, 0xff);
        for (size_t y = 0; y < Height; ++y) {
            std::copy_n(input.data() + (Height - 1 - y) * Stride, Stride, result.data() + y * Stride);
        }
        return result;
    }

    void check_mirror(const Paint& paint) {
        assert(paint.next == wire(frame) && "new plane wire order or white padding");
        const auto& mirror = bus.writes[paint.command + 1];
        assert(mirror.command == Old && mirror.bytes == paint.next && "missing post-DRF DTM1 mirror");
    }

    std::vector<Paint> bw(RefreshMode mode) {
        panel.display(bus, frame.data(), nullptr, mode, false);
        auto result = paints();
        assert(!result.empty() && "required B/W refresh skipped");
        check_mirror(result.back());
        return result;
    }

    std::vector<Paint> direct(const Bytes& lsb, const Bytes& msb) {
        panel.beginGrayscale(bus, msb.data(), GrayscaleMode::Direct, RefreshMode::Full, false);
        panel.copyGrayscaleLsb(bus, lsb.data());
        panel.copyGrayscaleMsb(bus, msb.data());
        panel.displayGray(bus, msb.data(), false, nullptr, true);
        auto result = paints();
        assert(result.size() == 3 && "Home or Sleep DRF count");
        for (const auto& clear : {result[0], result[1]}) {
            assert(clear.interval == 0x97 && "pre-clear B/W selectors");
            // The stock half-GC cancels its black drive only over existing black.
            for (size_t byte = 0; byte < clear.next.size(); ++byte) {
                for (unsigned bit = 0; bit < 8; ++bit) {
                    const auto& row = clear.drive(byte, bit);
                    const bool paper = (clear.old[byte] >> bit) & 1;
                    assert(row.net == (paper ? 12 : 0) && row.whiteward == (paper ? 0 : 12) &&
                           "stock pre-clear over paper and ink");
                }
            }
        }
        return result;
    }
};

void init_contract(const EpdBus& bus, uint8_t vcom) {
    unsigned init_count = 0, rail_count = 0, vcom_count = 0, gate_count = 0;
    for (const auto& w : bus.writes) {
        if (w.command == 0) ++init_count;
        if (w.command == 1) {
            assert(w.bytes == Bytes({0x03, 0x00, 0x72, 0x72}) && "stock rails");
            ++rail_count;
        }
        if (w.command == 0x65) {
            assert(w.bytes == Bytes(4, 0) && "stock GSST");
            ++gate_count;
        }
        if (w.command == 0x82) {
            assert(w.bytes == Bytes({vcom}) && "restored VCOM");
            ++vcom_count;
        }
    }
    assert(init_count && rail_count == init_count && gate_count == init_count && vcom_count >= init_count);
}

void fast_bank(const Fixture& f, bool dark) {
    const auto& bank = f.bank;
    const unsigned frames = 36 + unsigned(dark);
    assert(bank[0][1] == frames && "Fast VCOM duration");
    assert(bank[1][1] == 36 && bank[2][1] == 0xa4 && bank[3][1] == 0x64);
    assert(bank[4][1] == 0x64 && "Fast BB pulse");
    if (!dark) assert(bank[4] == bank[3] && "both paths to black must match");
    for (unsigned i = 1; i <= 4; ++i) {
        const auto& row = bank[i];
        assert(row[2] == (i == 3 && dark ? 0x81 : 0));
        assert(row[3] == frames - (row[1] & 63) - (row[2] & 63) && "Fast ground pad");
    }
}

void fast_ledger() {
    for (bool dark : {false, true}) {
        Fixture f;
        f.panel.setBackgroundHint(dark);
        f.bw(RefreshMode::Full);
        for (unsigned i = 0; i < 5; ++i) {
            auto prior = f.frame;
            f.frame[Stride + i] ^= 0xff;
            const auto start = f.bus.writes.size();
            const auto paints = f.bw(RefreshMode::Fast);
            assert(paints.size() == 1 && "one DRF per change");
            if (i == 4) {
                assert(paints[0].bank[3].net == 24 && "Fast cleanup cadence");
            } else {
                fast_bank(f, dark);
                assert(paints[0].old == f.wire(prior));
                assert(f.bus.writes.size() == start + 9 && "unexpected Fast SPI work");
            }
        }
    }
}

void bw_ledger() {
    Fixture f;
    init_contract(f.bus, 0x32);
    assert(!f.bus.powered && "boot leaves booster parked");
    const auto cold = f.bw(RefreshMode::Fast);
    assert(cold.size() == 2 && "cold B/W conditioning pair");
    assert(cold[0].bank[3].net == 24 && cold[1].bank[3].net == 24 && "cold requires GC");
    int cold_drive[2]{};
    for (size_t byte = 0; byte < cold.back().next.size(); ++byte) {
        for (unsigned bit = 0; bit < 8; ++bit) {
            const int total = cold[0].pixel(byte, bit) + cold[1].pixel(byte, bit);
            assert(total == 0 && "cold B/W net charge");
            cold_drive[(cold[1].next[byte] >> bit) & 1] += cold[1].pixel(byte, bit);
        }
    }
    assert(cold_drive[0] > 0 && cold_drive[1] < 0 && "cold pair drives both polarities");
    f.frame[0] ^= 0xff;
    for (auto mode : {RefreshMode::Full, RefreshMode::Half}) {
        const auto full = f.bw(mode);
        assert(full.size() == 1 && full[0].old == full[0].next && "full refresh OLD = NEW");
        assert(full[0].bank[1].net == 0 && full[0].bank[4].net == 0 && "full refresh bipolar rows");
    }

    for (unsigned i = 0; i < 12; ++i) {
        const auto paint = f.bw(RefreshMode::Fast);
        const bool full = i % 5 == 4;
        const auto& result = paint.front();
        assert(paint.size() == 1 && result.old == result.next);
        assert(result.bank[4].net == (full ? 0 : 36) && "stationary black Fast cadence");
        assert(result.bank[1].net == 0);
    }
    f.panel.setBackgroundHint(true);
    const auto dark = f.bw(RefreshMode::Fast);
    assert(dark[0].bank[4].net == 36);
}

void bank_file(const std::array<Bytes,5>& bank, const char* name) {
    auto* file = std::fopen(name, "wb");
    assert(file);
    for (const auto& row : bank) assert(std::fwrite(row.data(), row.size(), 1, file) == 1);
    assert(std::fclose(file) == 0);
}

void reading_wake() {
    for (unsigned pins : {0u, 128u, 256u, 257u}) {
        for (bool charging : {false, true}) for (bool connected : {false, true}) {
            const bool eligible = salamander::a4::battery_power_wake(pins, 8, charging, connected);
            assert(eligible == (pins == 256 && !charging && !connected));
        }
    }
    Fixture f;
    const auto paints = f.bw(RefreshMode::ReadingWake);
    assert(paints.size() == 1 && "wake DRF count");
    const auto& wake = paints.front();
    assert(wake.old == wake.next && wake.bank[3].net == 24 && "wake needs full GC with OLD = NEW");
    for (size_t byte = 0; byte < wake.next.size(); ++byte)
        for (unsigned bit = 0; bit < 8; ++bit) assert(wake.pixel(byte, bit) == 0);
    bank_file(f.bank, "gc.lut");
    for (unsigned i = 0; i < 5; ++i) {
        f.frame[i] ^= 0xff;
        assert(f.bw(RefreshMode::Fast).front().bank[3].net == (i < 4 ? 36 : 24));
    }

    for (int mode : {0, 1, 2}) {
        Fixture cold;
        if (mode == 0) cold.panel.measureVcom(cold.bus);
        if (mode == 1) cold.panel.setBackgroundHint(true);
        if (mode == 2) cold.panel.begin(cold.bus);
        assert(cold.bw(RefreshMode::ReadingWake).size() == 2 && "ineligible wake");
    }
    for (int fault : {4, int(Drf), int(Pof)}) for (bool stuck : {false, true}) {
        Fixture failed;
        failed.bus.fail = fault;
        failed.bus.stuck = stuck;
        failed.panel.display(failed.bus, failed.frame.data(), nullptr, RefreshMode::ReadingWake, false);
        if (fault == Pof) { fakeMillis += 500; failed.panel.controllerIdle(failed.bus); }
        assert(!failed.panel.displayCommitted() && "BUSY fault accepted");
        const auto n = failed.bus.writes.size();
        failed.panel.display(failed.bus, failed.frame.data(), nullptr, RefreshMode::Full, false);
        assert(n == failed.bus.writes.size() && "drive after BUSY fault");
    }
}

void gray_ledger(bool dark, bool afterWake) {
    Fixture f;
    f.panel.setVcom(f.bus, 0x3a);
    f.bw(afterWake ? RefreshMode::ReadingWake : RefreshMode::Full);
    if (dark) for (auto& byte : f.frame) byte = ~byte;
    f.panel.setBackgroundHint(dark);
    f.bus.writes.clear();
    f.scanned = 0;
    auto lsb = f.frame;
    std::reverse(lsb.begin(), lsb.end());
    const auto gray = f.direct(lsb, f.frame);
    assert(gray[0].next == Bytes(Stride * RamHeight, 0) && gray[0].next == gray[1].next);
    assert(gray[0].command + 1 == gray[1].command);
    std::array<Bytes, 5> half;
    for (unsigned i = 0; i < half.size(); ++i) {
        const auto& w = f.bus.writes[gray[0].command - 6 + i];
        assert(w.command == 0x20 + i);
        half[i] = w.bytes;
    }
    bank_file(half, "half.lut");
    bank_file(f.bank, "gray.lut");
    assert(f.bus.writes[gray[2].command + 1].bytes == Bytes(Stride * RamHeight, 255));
    assert(f.bus.writes[gray[2].command + 2].command == Pof);
    f.panel.setBackgroundHint(false);
    assert(gray[2].old == f.wire(f.frame) && gray[2].next == f.wire(lsb) && "MSB/LSB selector order");
    for (const auto& row : gray[2].bank) assert(row.net == 0 && "Factory B source balance");
    assert(!f.bus.powered && "FourGray leaves booster off");
    const auto restored = f.bw(RefreshMode::Fast);
    assert(restored.size() == 1 && restored[0].old == restored[0].next &&
           restored[0].bank[1].net == 0 && restored[0].bank[4].net == 0 &&
           restored[0].bank[3].net == 24 && "gray-to-B/W is a full bipolar refresh");
    // Home drawer toggle and both slider releases after the opening pass.
    for (unsigned i = 0; i < 3; ++i) {
        f.frame[i] ^= 0xff;
        const auto change = f.bw(RefreshMode::Fast);
        assert(change.size() == 1 && change[0].bank[3].net == 36 && change[0].bank[4].net == 36 && "drawer change needs one DU pass");
    }
    init_contract(f.bus, 0x3a);
}

// Overlapping dither, a solid button over text, then Back. The first byte
// on the wire contains both old ink and paper at each cover transition.
void books_to_details() {
    Fixture f;
    auto& pixels = f.frame[Stride * (Height - 1)];
    pixels = 0x55;
    f.bw(RefreshMode::Full);
    for (uint8_t target : {0x33, 0x00, 0x33, 0x55}) {
        const auto prior = pixels;
        pixels = target;
        const auto paints = f.bw(RefreshMode::Fast);
        assert(paints.size() == 1 && "Books should use one differential paint");
        const auto& paint = paints.front();
        assert(paint.interval == 0xd7 && paint.old[0] == prior && paint.next[0] == target);
        assert(paint.bank[0].groups[0] == 36 && "Books Fast duration");
        for (unsigned bit = 0; bit < 8; ++bit) {
            const unsigned mask = 1u << bit;
            const int expected = !(target & mask) ? 36 : (prior & mask) ? 0 : -36;
            assert(paint.pixel(0, bit) == expected && "Books ink overlap or clearing");
        }
    }
}

void book_to_home() {
    constexpr size_t Footer = Stride * (Height - 1);  // First row on the wire.
    for (unsigned turns = 0; turns <= 5; ++turns) {
        Fixture f;
        std::fill(f.frame.begin(), f.frame.end(), 0xff);
        std::fill_n(f.frame.begin() + Footer, 8, 0x00);
        f.bw(RefreshMode::Full);
        for (unsigned i = 0; i < turns; ++i) {
            f.frame[i] ^= 0xff;
            const auto turn = f.bw(RefreshMode::Fast);
            assert(turn.size() == 1 && turn[0].pixel(0, 0) == (i == 4 ? 0 : 36) && "static footer drive");
            assert(turn[0].bank[0].groups[0] == (i == 4 ? 52 : 36) && "page turn duration");
        }
        const Bytes white(Stride * Height, 0xff);
        const auto home = f.direct(white, white);
        for (const auto& clear : {home[0], home[1]})
            assert(clear.old[0] == 0 && clear.old[8] == 0xff && "Home clears over the retained page");
        f.direct(white, white);  // Home to Sleep clears over the white reseed.
    }
}

void idle_lifecycle() {
    Fixture f;
    f.bw(RefreshMode::Full);
    const auto start = fakeMillis;
    const auto writes = f.bus.writes.size();
    fakeMillis = start + 499;
    f.panel.controllerIdle(f.bus);
    assert(f.bus.writes.size() == writes && "POF before idle deadline");
    fakeMillis = start + 500;
    f.panel.controllerIdle(f.bus);
    assert(f.bus.writes.size() == writes + 1 && f.bus.writes.back().command == Pof && "missing idle POF");
    f.panel.controllerIdle(f.bus);
    assert(f.bus.writes.size() == writes + 1 && "parked controller was not idle");
    f.frame[0] ^= 0xff;
    const auto fast = f.bw(RefreshMode::Fast);
    assert(fast[0].bank[3].net == 36 && fast[0].bank[4].net == 36 && f.bus.powered);
    f.panel.begin(f.bus);  // Reset pin fake asserts rails are already off.
    f.bw(RefreshMode::Full);
    f.panel.deepSleep(f.bus);
    const auto& entries = f.bus.writes;
    assert(entries[entries.size() - 2].command == Pof && entries.back().command == Dslp &&
           entries.back().bytes == Bytes({0xa5}) && "powered deep sleep order");
}

void measurement() {
    using freeink::ucReadVcom;
    for (const auto& sample : {std::array<unsigned, 3>{9400, 0x3a, 0x3a},
                               {8000, 0x28, 0x28}, {11000, 0x46, 0x46},
                               {7999, 0x39, 0}, {11001, 0x39, 0}, {0, 0x39, 0},
                               {9400, 0x00, 0}, {9400, 0x04, 0}, {9400, 0xff, 0}}) {
        Fixture f;
        f.bus.measure_duration = sample[0];
        f.bus.measure_value = uint8_t(sample[1]);
        assert(ucReadVcom(f.bus) == sample[2] && "invalid AMV sample validated");
        assert(f.bus.writes[f.bus.reads ? f.bus.writes.size() - 2 : f.bus.writes.size() - 1].bytes ==
               Bytes({0x11}) && "AMV duration selection");
    }
    Fixture f;
    f.bus.measure_duration = 9400;
    f.bus.measure_value = 0x3a;
    assert(f.panel.measureVcom(f.bus) == 0x3a && !f.bus.powered);
}

}  // namespace

int main() {
    books_to_details();
    bw_ledger();
    fast_ledger();
    for (bool dark : {false, true}) for (bool afterWake : {false, true}) gray_ledger(dark, afterWake);
    book_to_home();
    idle_lifecycle();
    measurement();
    reading_wake();
    std::puts("PASS UC8279C rail, waveform, RAM, idle, sleep and AMV ledger");
}
