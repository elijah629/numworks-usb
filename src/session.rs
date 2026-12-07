//! Scoped experimental controller ownership and best-effort restoration.
use crate::{diagnostics::{self, Restoration, SAVE_REGS}, model::*, peripheral::{self, Bus, N0120Usb}};
use synopsys_usb_otg::UsbBus;
use usb_device::bus::UsbBusAllocator;

const GUARD: u32 = 0x51a7_c0de;
#[repr(C)]
struct GuardedMemory {
    low: [u32; 4],
    words: [u32; ENDPOINT_BUFFER_WORDS],
    high: [u32; 4],
}
/// Guard observations, not a proof of memory safety.
pub struct EndpointGuards<'a> { low: &'a [u32; 4], high: &'a [u32; 4] }
impl EndpointGuards<'_> {
    pub fn intact(&self) -> bool {
        self.low.iter().chain(self.high.iter()).all(|v| unsafe {
            core::ptr::read_volatile(v) == GUARD
        })
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitStage { SaveRegister(u32), DisableInterruptOutput, AllocateBus }

/// Owns a temporary session and restores saved global registers on drop.
/// Not a guaranteed firmware USB handoff.
pub struct Session {
    saved: [u32; 12],
    pre: Preflight,
    restored: bool,
    // Do not send or share the session across contexts.
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}
impl Session {
    /// Check the known board and save global configuration, then mask IRQ output.
    ///
    /// # Safety
    /// Caller must establish the exact supported N0120/Epsilon ABI, available
    /// USB clock and mapped registers, detached cable, exclusive access to the
    /// controller and one execution context. A preflight match does NOT prove
    /// ownership. No other code may use this hardware during the session.
    #[inline(never)]
    pub unsafe fn begin(mut progress: impl FnMut(InitStage)) -> Result<Self, PreflightError> {
        if unsafe { peripheral::is_plugged() } { return Err(PreflightError::CableConnected); }
        let pre = diagnostics::preflight();
        pre.validate()?;
        let mut saved = [0; 12];
        for (i, offset) in SAVE_REGS.iter().copied().enumerate() {
            progress(InitStage::SaveRegister(offset));
            saved[i] = peripheral::read(offset);
        }
        progress(InitStage::DisableInterruptOutput);
        // Recheck after any diagnostic UI delay.
        if unsafe { peripheral::is_plugged() } { return Err(PreflightError::CableConnected); }
        diagnostics::preflight().validate()?;
        peripheral::modify(0x008, 1, 0);
        Ok(Self { saved, pre, restored: false, _not_send_sync: core::marker::PhantomData })
    }
    pub const fn preflight(&self) -> Preflight { self.pre }

    /// Create the upstream allocator and endpoint storage within one scope.
    ///
    /// # Safety
    /// Upstream v0.5.0 requires static endpoint storage; this temporary
    /// extension of its lifetime relies on every dependent object and access
    /// ending inside the callback. The callback must not leak storage or a
    /// pointer/reference to it, allow interrupts/concurrency/DMA to access it,
    /// or construct another allocator. Call once per session. This workaround
    /// remains experimental pending a lifetime-correct upstream implementation.
    #[inline(never)]
    pub unsafe fn with_bus<R>(
        &mut self,
        run: impl for<'a> FnOnce(&'a UsbBusAllocator<Bus>, &'a EndpointGuards<'a>) -> R,
    ) -> R {
        let mut memory = GuardedMemory { low: [GUARD; 4], words: [0; ENDPOINT_BUFFER_WORDS], high: [GUARD; 4] };
        let guards = EndpointGuards { low: &memory.low, high: &memory.high };
        let ep_memory = unsafe {
            core::slice::from_raw_parts_mut(memory.words.as_mut_ptr(), memory.words.len())
        };
        let bus = UsbBus::new(N0120Usb::new(), ep_memory);
        run(&bus, &guards)
    }

    /// Restore global registers and return an observational comparison.
    /// Endpoint state and FIFO contents are not restored.
    pub fn finish(mut self) -> Restoration {
        self.restore();
        diagnostics::compare(self.saved)
    }

    fn restore(&mut self) {
        if self.restored { return; }
        peripheral::modify(0x804, 0, 2); // soft disconnect
        peripheral::modify(0x008, 1, 0);
        for i in 1..SAVE_REGS.len() {
            if SAVE_REGS[i] == 0 {
                peripheral::modify(0, 3 << 6, self.saved[i] & (3 << 6));
            } else {
                peripheral::write(SAVE_REGS[i], self.saved[i]);
            }
        }
        peripheral::write(0x008, self.saved[0]);
        self.restored = true;
    }
}
impl Drop for Session {
    fn drop(&mut self) { self.restore(); }
}
