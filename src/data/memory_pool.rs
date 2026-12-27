use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A memory pool for efficient allocation and reuse of typed buffers.
///
/// The pool stores empty vectors with preserved capacity. This avoids unsafe
/// uninitialized element handling while still reducing allocation churn.
pub struct MemoryPool<T> {
    /// Available buffers ready for reuse.
    available: VecDeque<Vec<T>>,
    in_use: Arc<ActiveBuffers>,
    /// Default chunk size for new allocations.
    chunk_size: usize,
    /// Maximum number of buffers to keep in the pool.
    max_pools: usize,
}

// A buffer from a standalone pool may be dropped or taken without access
// to the original pool. Track its lifetime independently of its address.
#[derive(Default)]
struct ActiveBuffers {
    count: AtomicUsize,
    capacity: AtomicUsize,
}

struct Lease {
    active: Arc<ActiveBuffers>,
    capacity: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.active.count.fetch_sub(1, Ordering::Relaxed);
        self.active
            .capacity
            .fetch_sub(self.capacity, Ordering::Relaxed);
    }
}

/// Buffers from [`SharedMemoryPool`] are recycled on drop. Standalone
/// [`MemoryPool`] buffers require [`MemoryPool::release`] for reuse.
pub struct PooledBuffer<T> {
    vec: Vec<T>,
    lease: Option<Lease>,
    pool: Option<Arc<Mutex<MemoryPool<T>>>>,
}

impl<T> MemoryPool<T> {
    /// Create a new memory pool with the specified initial capacity.
    pub fn new(initial_capacity: usize) -> Self {
        Self::with_config(initial_capacity, 10)
    }

    /// Create a memory pool with custom configuration.
    pub fn with_config(chunk_size: usize, max_pools: usize) -> Self {
        Self {
            available: VecDeque::new(),
            in_use: Arc::default(),
            chunk_size,
            max_pools,
        }
    }

    /// Acquire a buffer from the pool or allocate a new one.
    ///
    /// The returned vector has `len == 0` and `capacity >= min_capacity`.
    pub fn acquire(&mut self, min_capacity: usize) -> PooledBuffer<T> {
        let vec = self
            .take_buffer(min_capacity)
            .unwrap_or_else(|| Vec::with_capacity(min_capacity.max(self.chunk_size)));
        // Vec reports usize::MAX for zero-sized elements, which need no storage.
        let capacity = if size_of::<T>() == 0 {
            0
        } else {
            vec.capacity()
        };
        self.in_use.count.fetch_add(1, Ordering::Relaxed);
        self.in_use.capacity.fetch_add(capacity, Ordering::Relaxed);
        PooledBuffer {
            vec,
            lease: Some(Lease {
                active: self.in_use.clone(),
                capacity,
            }),
            pool: None,
        }
    }

    /// Release a buffer back to the pool for reuse.
    pub fn release(&mut self, buffer: PooledBuffer<T>) {
        self.release_vec(buffer.into_inner());
    }

    /// Adopt a raw vector for reuse if the pool has space.
    pub fn release_vec(&mut self, mut vec: Vec<T>) {
        if self.available.len() < self.max_pools {
            vec.clear();
            self.available.push_back(vec);
        }
    }

    /// Get the number of available buffers in the pool.
    pub fn available_count(&self) -> usize {
        self.available.len()
    }

    /// Element capacity of active and available allocations. Zero-sized types
    /// have no backing allocation and contribute zero.
    pub fn total_capacity(&self) -> usize {
        if size_of::<T>() == 0 {
            return 0;
        }
        self.in_use.capacity.load(Ordering::Relaxed)
            + self.available.iter().map(Vec::capacity).sum::<usize>()
    }

    /// Get the number of buffers currently in use.
    pub fn in_use_count(&self) -> usize {
        self.in_use.count.load(Ordering::Relaxed)
    }

    /// Shrink the pool by removing unused buffers.
    pub fn shrink_unused(&mut self) {
        self.available.truncate((self.available.len() / 2).max(1));
    }

    fn take_buffer(&mut self, min_capacity: usize) -> Option<Vec<T>> {
        for i in 0..self.available.len() {
            if self.available[i].capacity() >= min_capacity {
                return self.available.remove(i);
            }
        }
        None
    }
}

impl<T> Default for MemoryPool<T> {
    fn default() -> Self {
        Self::new(1000)
    }
}

impl<T> PooledBuffer<T> {
    /// Create a new unmanaged buffer from owned vector data.
    pub fn new_unmanaged(data: Vec<T>) -> Self {
        Self {
            vec: data,
            lease: None,
            pool: None,
        }
    }

    /// Create a managed buffer that will be returned to the pool on drop.
    ///
    /// This is crate-internal to keep managed construction on lock-order-safe paths.
    pub(crate) fn new_managed(
        mut buffer: PooledBuffer<T>,
        pool: Arc<Mutex<MemoryPool<T>>>,
    ) -> Self {
        buffer.pool = Some(pool);
        buffer
    }

    /// Callers must reserve through the pool before growing the vector.
    pub(super) fn vec_mut(&mut self) -> &mut Vec<T> {
        &mut self.vec
    }

    /// Get the length of the buffer.
    pub fn len(&self) -> usize {
        self.vec.len()
    }

    /// Check if the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Get the capacity of the buffer.
    pub fn capacity(&self) -> usize {
        self.vec.capacity()
    }

    /// Get a raw pointer to the buffer data.
    pub fn as_ptr(&self) -> *const T {
        self.vec.as_ptr()
    }

    /// Get a mutable raw pointer to the buffer data.
    ///
    /// Only access initialized elements while the buffer is exclusively held.
    /// Stop using the pointer before transferring or returning the allocation,
    /// dropping the buffer, or creating an overlapping reference.
    pub fn as_mut_ptr(&mut self) -> *mut T {
        self.vec.as_mut_ptr()
    }

    /// Resize the logical length of the buffer.
    pub fn resize(&mut self, new_len: usize, value: T)
    where
        T: Clone,
    {
        assert!(
            new_len <= self.capacity(),
            "requested length {new_len} exceeds pooled buffer capacity {}",
            self.capacity()
        );
        self.vec.resize(new_len, value);
    }

    /// Resize the logical length of the buffer, clamping to current capacity.
    pub fn resize_clamped(&mut self, new_len: usize, value: T)
    where
        T: Clone,
    {
        self.vec.resize(new_len.min(self.capacity()), value);
    }

    /// Convert to a slice.
    pub fn as_slice(&self) -> &[T] {
        self.vec.as_slice()
    }

    /// Convert to a mutable slice.
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        self.vec.as_mut_slice()
    }

    /// Transfer the vector out of the pool, ending its lease without recycling it.
    pub fn into_inner(mut self) -> Vec<T> {
        self.pool = None;
        std::mem::take(&mut self.vec)
    }
}

impl<T> Deref for PooledBuffer<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl<T> DerefMut for PooledBuffer<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}

impl<T> Drop for PooledBuffer<T> {
    fn drop(&mut self) {
        if let Some(pool) = &self.pool {
            self.vec.clear();
            let mut p = pool.lock().unwrap_or_else(|e| e.into_inner());
            self.lease = None;
            p.release_vec(std::mem::take(&mut self.vec));
        }
    }
}

impl<T: Clone> Clone for PooledBuffer<T> {
    fn clone(&self) -> Self {
        Self::new_unmanaged(self.as_slice().to_vec())
    }
}

/// Thread-safe wrapper for cross-thread pool sharing.
pub struct SharedMemoryPool<T> {
    inner: Arc<Mutex<MemoryPool<T>>>,
}

impl<T> Clone for SharedMemoryPool<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> SharedMemoryPool<T> {
    /// Create a new shared memory pool.
    pub fn new(initial_capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(MemoryPool::new(initial_capacity))),
        }
    }

    /// Acquire a buffer from the shared pool.
    pub fn acquire(&self, min_capacity: usize) -> PooledBuffer<T> {
        let buffer = {
            let mut pool = self.inner.lock().unwrap();
            pool.acquire(min_capacity)
        };
        PooledBuffer::new_managed(buffer, self.inner.clone())
    }

    /// Release a vector back to the shared pool.
    pub fn release_vec(&self, vec: Vec<T>) {
        let mut pool = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        pool.release_vec(vec);
    }

    /// Get pool statistics.
    pub fn statistics(&self) -> PoolStatistics {
        let pool = self.inner.lock().unwrap();
        PoolStatistics {
            available_count: pool.available_count(),
            in_use_count: pool.in_use_count(),
            total_capacity: pool.total_capacity(),
        }
    }

    /// Shrink the pool.
    pub fn shrink(&self) {
        let mut pool = self.inner.lock().unwrap();
        pool.shrink_unused();
    }
}

/// Statistics about memory pool usage.
#[derive(Debug, Clone)]
pub struct PoolStatistics {
    pub available_count: usize,
    pub in_use_count: usize,
    pub total_capacity: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn test_pool_creation() {
        let pool = MemoryPool::<f64>::new(1000);
        assert_eq!(pool.available_count(), 0);
        assert_eq!(pool.total_capacity(), 0);
        assert_eq!(pool.in_use_count(), 0);
    }

    #[test]
    fn plain_pool_tracks_drop_transfer_and_reuse() {
        let mut pool = MemoryPool::<u8>::with_config(8, 1);
        let first = pool.acquire(8);
        let second = pool.acquire(16);
        drop(first);
        assert_eq!(pool.in_use_count(), 1);
        assert_eq!(pool.total_capacity(), second.capacity());
        let taken = second.into_inner();
        assert_eq!(pool.in_use_count(), 0);
        assert_eq!(pool.total_capacity(), 0);
        let capacity = taken.capacity();
        pool.release_vec(taken);
        let reused = pool.acquire(16);
        let extra = pool.acquire(32);
        pool.release(reused);
        pool.release(extra);
        assert_eq!(pool.in_use_count(), 0);
        assert_eq!(pool.available_count(), 1);
        assert_eq!(pool.total_capacity(), capacity);
    }

    #[test]
    fn shared_buffer_transfer_and_readoption() {
        let pool = SharedMemoryPool::<u8>::new(8);
        let mut buffer = pool.acquire(8);
        buffer.resize(1, 1);
        assert_eq!(buffer.as_mut_ptr().cast_const(), buffer.as_ptr());
        let mut owned = buffer.into_inner();
        let stats = pool.statistics();
        assert_eq!(stats.in_use_count, 0);
        assert_eq!(stats.total_capacity, 0);
        assert_eq!(stats.available_count, 0);
        owned.reserve(64);
        let capacity = owned.capacity();
        pool.release_vec(owned);
        assert_eq!(pool.statistics().total_capacity, capacity);
        assert!(pool.acquire(capacity).is_empty());
    }

    #[test]
    fn simultaneous_empty_buffers_have_distinct_leases() {
        let pool = SharedMemoryPool::<u8>::new(0);
        let first = pool.acquire(0);
        let second = pool.acquire(0);
        assert_eq!(pool.statistics().in_use_count, 2);
        drop((first, second));
        assert_eq!(pool.statistics().in_use_count, 0);
        assert_eq!(pool.statistics().available_count, 2);
    }

    #[test]
    fn test_buffer_operations() {
        let data = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let buffer = PooledBuffer::new_unmanaged(data);

        assert_eq!(buffer.len(), 5);
        assert_eq!(buffer[0], 1.0);
        assert_eq!(buffer[4], 5.0);

        let slice = buffer.as_slice();
        assert_eq!(slice.len(), 5);
        assert_eq!(slice, &[1.0, 2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn test_shared_pool() {
        let shared_pool = SharedMemoryPool::<f64>::new(1000);
        let buffer = shared_pool.acquire(100);

        assert_eq!(buffer.len(), 0);
        assert!(buffer.capacity() >= 100);

        let stats = shared_pool.statistics();
        assert_eq!(stats.in_use_count, 1);
    }

    #[test]
    fn test_resize_clamped_to_capacity_without_reallocation() {
        let shared_pool = SharedMemoryPool::<u8>::new(8);
        let mut buffer = shared_pool.acquire(8);
        let ptr_before = buffer.as_ptr();
        let cap = buffer.capacity();

        buffer.resize_clamped(cap + 32, 7);

        assert_eq!(buffer.len(), cap);
        assert_eq!(buffer.as_ptr(), ptr_before);
    }

    #[test]
    fn test_resize_preserves_requested_len_within_capacity() {
        let shared_pool = SharedMemoryPool::<u8>::new(8);
        let mut buffer = shared_pool.acquire(8);

        buffer.resize(6, 3);

        assert_eq!(buffer.len(), 6);
        assert_eq!(buffer.as_slice(), &[3, 3, 3, 3, 3, 3]);
    }

    #[test]
    #[should_panic(expected = "requested length")]
    fn test_resize_panics_when_requested_len_exceeds_capacity() {
        let shared_pool = SharedMemoryPool::<u8>::new(8);
        let mut buffer = shared_pool.acquire(8);
        let cap = buffer.capacity();

        buffer.resize(cap + 1, 9);
    }

    #[test]
    fn test_drop_waits_for_lock_and_cleans_in_use() {
        let pool = Arc::new(Mutex::new(MemoryPool::<u8>::new(16)));
        let managed = {
            let mut guard = pool.lock().unwrap();
            let raw = guard.acquire(16);
            PooledBuffer::new_managed(raw, pool.clone())
        };

        let hold_lock = pool.lock().unwrap();
        let (tx, rx) = channel();
        let handle = thread::spawn(move || {
            drop(managed);
            tx.send(()).unwrap();
        });

        thread::sleep(Duration::from_millis(25));
        assert!(rx.try_recv().is_err());
        drop(hold_lock);

        rx.recv_timeout(Duration::from_secs(1)).unwrap();
        handle.join().unwrap();

        let stats = pool.lock().unwrap();
        assert_eq!(stats.in_use_count(), 0);
        assert!(stats.available_count() >= 1);
    }
}
