#ifndef VOLHOP_AUDIO_CORE_H
#define VOLHOP_AUDIO_CORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct AudioCoreHandle AudioCoreHandle;

/* Create a new libaudio_core instance with a stereo f32 SPSC ring buffer and live UDP engine. */
AudioCoreHandle *audio_core_create(size_t ring_capacity_samples);

/* Destroy an instance created with audio_core_create. */
void audio_core_destroy(AudioCoreHandle *handle);

/* Push interleaved f32 stereo samples from capture thread (zero allocations). */
size_t audio_core_push_f32(AudioCoreHandle *handle, const float *src, size_t sample_count);

/* Pop interleaved f32 stereo samples into playback callback (zero-fills on underrun). */
size_t audio_core_pop_f32(AudioCoreHandle *handle, float *dst, size_t sample_count);

/* Return newly allocated UTF-8 JSON EngineSnapshot from live engine; free with audio_core_free_string. */
char *audio_core_snapshot_json(AudioCoreHandle *handle);

/* Free a string allocated by libaudio_core. */
void audio_core_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

#endif /* VOLHOP_AUDIO_CORE_H */
