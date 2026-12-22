// C++ Oboe/AAudio JNI bridge skeleton wired to libaudio_core's C-ABI (`audio_core.h`).
//
// Link against `libaudio_core.so` (built via `cargo-ndk`) and Google's `oboe` library
// when real low-latency audio playback is enabled in Milestone M1.

#include <cstdint>
#include <cstring>

#include "../../../../../crates/core_ffi/include/audio_core.h"

namespace volhop_android {

class OboeBridge {
public:
    bool init(std::size_t ring_capacity_samples = 48000 / 2 * 2) {
        if (handle_ != nullptr) {
            return true;
        }
        handle_ = audio_core_create(ring_capacity_samples);
        return handle_ != nullptr;
    }

    void shutdown() {
        if (handle_ != nullptr) {
            audio_core_destroy(handle_);
            handle_ = nullptr;
        }
    }

    // Called from Oboe's real-time `onAudioReady` thread: zero heap allocations, zero JNI calls.
    std::size_t fill_playback_f32(float* out_interleaved, std::size_t num_frames) {
        if (handle_ == nullptr || out_interleaved == nullptr) {
            return 0;
        }
        const std::size_t samples = num_frames * 2;
        const std::size_t popped = audio_core_pop_f32(handle_, out_interleaved, samples);
        if (popped < samples) {
            std::memset(out_interleaved + popped, 0, (samples - popped) * sizeof(float));
        }
        return popped / 2;
    }

private:
    AudioCoreHandle* handle_ = nullptr;
};

} // namespace volhop_android
