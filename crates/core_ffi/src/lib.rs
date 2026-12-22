//! C-ABI exports for Android Oboe C++ and Kotlin/JNI integration.

use std::ffi::{c_char, CString};
use std::slice;

use volhop_dsp::{Consumer, Producer, SpscRingBuffer};
use volhop_net::LiveUdpEngine;

/// Opaque handle holding a lock-free audio ring buffer and live UDP engine.
pub struct AudioCoreHandle {
    producer: Producer<f32>,
    consumer: Consumer<f32>,
    engine: LiveUdpEngine,
}

#[no_mangle]
pub extern "C" fn audio_core_create(ring_capacity_samples: usize) -> *mut AudioCoreHandle {
    let cap = ring_capacity_samples.max(960);
    let (producer, consumer) = SpscRingBuffer::<f32>::new(cap).split();
    let Ok(engine) = LiveUdpEngine::bind("127.0.0.1:0", None) else {
        return std::ptr::null_mut();
    };
    let handle = Box::new(AudioCoreHandle {
        producer,
        consumer,
        engine,
    });
    Box::into_raw(handle)
}

#[no_mangle]
pub unsafe extern "C" fn audio_core_destroy(handle: *mut AudioCoreHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

#[no_mangle]
pub unsafe extern "C" fn audio_core_push_f32(
    handle: *mut AudioCoreHandle,
    src: *const f32,
    sample_count: usize,
) -> usize {
    if handle.is_null() || src.is_null() || sample_count == 0 {
        return 0;
    }
    let slice = slice::from_raw_parts(src, sample_count);
    (*handle).producer.push_slice(slice)
}

#[no_mangle]
pub unsafe extern "C" fn audio_core_pop_f32(
    handle: *mut AudioCoreHandle,
    dst: *mut f32,
    sample_count: usize,
) -> usize {
    if handle.is_null() || dst.is_null() || sample_count == 0 {
        return 0;
    }
    let out = slice::from_raw_parts_mut(dst, sample_count);
    let read = (*handle).consumer.pop_slice(out);
    if read < sample_count {
        out[read..].fill(0.0);
    }
    read
}

#[no_mangle]
pub unsafe extern "C" fn audio_core_snapshot_json(handle: *mut AudioCoreHandle) -> *mut c_char {
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    let snap = (*handle).engine.snapshot(0.5);
    let json = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".into());
    CString::new(json)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn audio_core_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn ffi_ring_and_snapshot_roundtrip() {
        unsafe {
            let h = audio_core_create(2048);
            assert!(!h.is_null());
            let src = [0.25f32, -0.25, 0.5, -0.5];
            assert_eq!(audio_core_push_f32(h, src.as_ptr(), src.len()), 4);
            let mut dst = [9.0f32; 6];
            assert_eq!(audio_core_pop_f32(h, dst.as_mut_ptr(), dst.len()), 4);
            assert_eq!(&dst[..4], &src);
            assert_eq!(&dst[4..], &[0.0, 0.0]); // zero-fill underrun tail

            let ptr = audio_core_snapshot_json(h);
            assert!(!ptr.is_null());
            let s = CStr::from_ptr(ptr).to_str().unwrap();
            assert!(s.contains("wifi_score"));
            audio_core_free_string(ptr);
            audio_core_destroy(h);
        }
    }
}
