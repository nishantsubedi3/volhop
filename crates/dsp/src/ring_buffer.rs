//! Zero-dependency wait-free Single-Producer Single-Consumer (SPSC) ring buffer.
//!
//! Designed to isolate OS real-time audio callbacks (PipeWire / Oboe AAudio) from
//! networking and codec threads with zero heap allocations on push/pop.

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[repr(align(64))]
struct CachePadded<T>(T);

struct Inner<T> {
    buffer: Box<[UnsafeCell<MaybeUninit<T>>]>,
    capacity: usize,
    mask: usize,
    head: CachePadded<AtomicUsize>, // Written by Producer, read by Consumer
    tail: CachePadded<AtomicUsize>, // Written by Consumer, read by Producer
}

unsafe impl<T: Send> Sync for Inner<T> {}
unsafe impl<T: Send> Send for Inner<T> {}

impl<T> Drop for Inner<T> {
    fn drop(&mut self) {
        let mut tail = *self.tail.0.get_mut();
        let head = *self.head.0.get_mut();
        while tail != head {
            unsafe {
                let slot = self.buffer[tail & self.mask].get();
                (*slot).assume_init_drop();
            }
            tail = tail.wrapping_add(1);
        }
    }
}

/// Owned SPSC ring buffer container. Call [`SpscRingBuffer::split`] to get handles.
pub struct SpscRingBuffer<T> {
    inner: Arc<Inner<T>>,
}

/// Producer endpoint (send to capture/decode thread).
pub struct Producer<T> {
    inner: Arc<Inner<T>>,
}

/// Consumer endpoint (send to encode/playback RT thread).
pub struct Consumer<T> {
    inner: Arc<Inner<T>>,
}

impl<T> SpscRingBuffer<T> {
    /// Allocate a ring buffer rounded up to the next power of two (minimum 2).
    pub fn new(requested_capacity: usize) -> Self {
        let capacity = requested_capacity.max(2).next_power_of_two();
        let mut vec = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            vec.push(UnsafeCell::new(MaybeUninit::uninit()));
        }
        Self {
            inner: Arc::new(Inner {
                buffer: vec.into_boxed_slice(),
                capacity,
                mask: capacity - 1,
                head: CachePadded(AtomicUsize::new(0)),
                tail: CachePadded(AtomicUsize::new(0)),
            }),
        }
    }

    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    pub fn split(self) -> (Producer<T>, Consumer<T>) {
        (
            Producer {
                inner: Arc::clone(&self.inner),
            },
            Consumer { inner: self.inner },
        )
    }
}

impl<T> Producer<T> {
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    pub fn len(&self) -> usize {
        let head = self.inner.head.0.load(Ordering::Relaxed);
        let tail = self.inner.tail.0.load(Ordering::Acquire);
        head.wrapping_sub(tail)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn free_slots(&self) -> usize {
        self.inner.capacity.saturating_sub(self.len())
    }

    /// Push one item without blocking; returns `Err(value)` when full.
    pub fn push(&self, value: T) -> Result<(), T> {
        let head = self.inner.head.0.load(Ordering::Relaxed);
        let tail = self.inner.tail.0.load(Ordering::Acquire);
        if head.wrapping_sub(tail) == self.inner.capacity {
            return Err(value);
        }
        unsafe {
            let slot = self.inner.buffer[head & self.inner.mask].get();
            (*slot).write(value);
        }
        self.inner
            .head
            .0
            .store(head.wrapping_add(1), Ordering::Release);
        Ok(())
    }
}

impl<T: Copy> Producer<T> {
    /// Push as many samples from `src` as fit; returns the number written.
    pub fn push_slice(&self, src: &[T]) -> usize {
        let head = self.inner.head.0.load(Ordering::Relaxed);
        let tail = self.inner.tail.0.load(Ordering::Acquire);
        let free = self.inner.capacity - head.wrapping_sub(tail);
        let count = src.len().min(free);
        for (i, item) in src.iter().take(count).enumerate() {
            unsafe {
                let slot = self.inner.buffer[head.wrapping_add(i) & self.inner.mask].get();
                (*slot).write(*item);
            }
        }
        self.inner
            .head
            .0
            .store(head.wrapping_add(count), Ordering::Release);
        count
    }
}

impl<T> Consumer<T> {
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    pub fn len(&self) -> usize {
        let head = self.inner.head.0.load(Ordering::Acquire);
        let tail = self.inner.tail.0.load(Ordering::Relaxed);
        head.wrapping_sub(tail)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Pop one item without blocking; returns `None` when empty.
    pub fn pop(&self) -> Option<T> {
        let tail = self.inner.tail.0.load(Ordering::Relaxed);
        let head = self.inner.head.0.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let value = unsafe {
            let slot = self.inner.buffer[tail & self.inner.mask].get();
            (*slot).assume_init_read()
        };
        self.inner
            .tail
            .0
            .store(tail.wrapping_add(1), Ordering::Release);
        Some(value)
    }
}

impl<T: Copy> Consumer<T> {
    /// Pop up to `dst.len()` samples into `dst`; returns the number read.
    pub fn pop_slice(&self, dst: &mut [T]) -> usize {
        let tail = self.inner.tail.0.load(Ordering::Relaxed);
        let head = self.inner.head.0.load(Ordering::Acquire);
        let avail = head.wrapping_sub(tail);
        let count = dst.len().min(avail);
        for (i, out) in dst.iter_mut().take(count).enumerate() {
            unsafe {
                let slot = self.inner.buffer[tail.wrapping_add(i) & self.inner.mask].get();
                *out = (*slot).assume_init_read();
            }
        }
        self.inner
            .tail
            .0
            .store(tail.wrapping_add(count), Ordering::Release);
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn wrap_around_and_bounds() {
        let rb = SpscRingBuffer::<u32>::new(4);
        let (p, c) = rb.split();
        assert_eq!(p.push_slice(&[1, 2, 3, 4, 5]), 4);
        assert_eq!(p.push(99), Err(99));
        let mut out = [0u32; 2];
        assert_eq!(c.pop_slice(&mut out), 2);
        assert_eq!(out, [1, 2]);
        assert_eq!(p.push_slice(&[5, 6]), 2);
        let mut rest = [0u32; 4];
        assert_eq!(c.pop_slice(&mut rest), 4);
        assert_eq!(rest, [3, 4, 5, 6]);
        assert!(c.is_empty());
    }

    #[test]
    fn threaded_spsc_integrity() {
        let total = 50_000usize;
        let (p, c) = SpscRingBuffer::<usize>::new(1024).split();
        let prod = thread::spawn(move || {
            for i in 0..total {
                while p.push(i).is_err() {
                    thread::yield_now();
                }
            }
        });
        let cons = thread::spawn(move || {
            for expected in 0..total {
                loop {
                    if let Some(v) = c.pop() {
                        assert_eq!(v, expected);
                        break;
                    }
                    thread::yield_now();
                }
            }
        });
        prod.join().unwrap();
        cons.join().unwrap();
    }
}
