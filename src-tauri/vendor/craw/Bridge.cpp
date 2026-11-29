#include "Clip.h"

#include <array>
#include <cstdio>
#include <cstring>
#include <exception>
#include <memory>
#include <stdexcept>

namespace {
thread_local std::array<char, 512> error{};
using craw::tools::Clip;

template <class T, class F>
T attempt(F run, T failure) noexcept {
    try {
        return run();
    } catch (const std::exception& e) {
        std::snprintf(error.data(), error.size(), "%s", e.what());
    } catch (...) {
        std::snprintf(error.data(), error.size(), "Unexpected CRAW decoder error");
    }
    return failure;
}
}

extern "C" {
struct CrawInfo {
    uint32_t width, height;
    uint64_t frames, wavBytes;
    double fps;
};

const char* rapidraw_craw_error() noexcept { return error.data(); }

Clip* rapidraw_craw_open(const char* path, CrawInfo* out) noexcept {
    return attempt([&] {
        auto clip = std::make_unique<Clip>(path);
        auto [width, height] = clip->imageSize();
        const auto& info = clip->info();
        if (info.orientationDeg % 180 == 90 || info.orientationDeg % 180 == -90)
            std::swap(width, height);
        *out = {width, height, clip->frameCount(), clip->wavSize(), info.fpsNum / info.fpsDen};
        return clip.release();
    }, static_cast<Clip*>(nullptr));
}

void rapidraw_craw_close(Clip* clip) noexcept { delete clip; }

void rapidraw_craw_timestamps(const Clip* clip, int64_t* timestamps, size_t count) noexcept {
    size_t index = 0;
    for (const auto& chunk : clip->reader().chunks()) {
        if (index == count) break;
        if (std::memcmp(chunk.fourcc.data(), "FRAM", 4) == 0)
            timestamps[index++] = chunk.timestampNs;
    }
}

std::vector<uint8_t>* rapidraw_craw_frame(const Clip* clip, size_t index,
                                        const uint8_t** data, size_t* size) noexcept {
    return attempt([&] {
        if (index >= clip->frameCount()) throw std::out_of_range("CRAW frame index");
        auto frame = std::make_unique<std::vector<uint8_t>>(clip->frameDng(index));
        *data = frame->data();
        *size = frame->size();
        return frame.release();
    }, static_cast<std::vector<uint8_t>*>(nullptr));
}

void rapidraw_craw_free_frame(std::vector<uint8_t>* frame) noexcept { delete frame; }

size_t rapidraw_craw_read_wav(const Clip* clip, uint64_t offset,
                             uint8_t* data, size_t size) noexcept {
    return attempt([&] { return clip->readWav(offset, data, size); }, size_t{0});
}
}
