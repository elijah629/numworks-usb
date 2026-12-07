//! Local exclusion for bus-owned data; never installs a global backend.
use core::sync::atomic::{AtomicBool, Ordering};
use critical_section::CriticalSection;
pub struct BusLock(AtomicBool);
struct Guard<'a>(&'a AtomicBool);
impl Drop for Guard<'_> {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}
impl BusLock {
    pub const fn new() -> Self { Self(AtomicBool::new(false)) }
    pub fn with<R>(&self, f: impl for<'cs> FnOnce(CriticalSection<'cs>) -> R) -> R {
        assert!(self.0.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_ok(),
            "concurrent or reentrant NumWorks USB bus access");
        let _guard = Guard(&self.0);
        // SAFETY: only private bus-owned mutexes are accessed through this
        // token, with every shared access serialized by this instance lock.
        // This is not a general interrupt-masking critical section.
        f(unsafe { CriticalSection::new() })
    }
}
