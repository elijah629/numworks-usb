//! Scoped experimental controller ownership and best-effort restoration.
use crate::{diagnostics::{self, Restoration, SAVE_REGS}, model::*, peripheral::{self, Bus}};
use crate::driver::{N0120Bus, ControllerInitStage};
use usb_device::bus::UsbBusAllocator;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitStage { SaveRegister(u32), DisableInterruptOutput, AllocateBus }

/// Owns a temporary session and restores saved global registers on drop.
/// Not a guaranteed firmware USB handoff.
pub struct Session {
    saved: [u32; 12],
    saved_tx: [u32; ENDPOINT_COUNT-1],
    pre: Preflight,
    restored: bool,
    quiesced:bool,
    bus_used:bool,
    // Do not send or share the session across contexts.
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}
impl Session {
    /// Check the known board and save global configuration, then mask IRQ output.
    ///
    /// # Safety
    /// Caller must establish the exact supported N0120/Epsilon ABI, available
    /// USB clock and mapped registers, detached cable, exclusive access to the
    /// controller and exactly one foreground execution context. The bus's
    /// reentry guard deliberately does not implement cross-context exclusion:
    /// do not share bus or endpoint references with interrupts, threads, or
    /// other execution contexts. A preflight match does NOT prove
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
        let saved_tx=core::array::from_fn(|i| peripheral::read(0x104+4*i as u32));
        peripheral::modify(0x008, 1, 0);
        Ok(Self { saved, saved_tx, pre, restored: false,quiesced:false,bus_used:false, _not_send_sync: core::marker::PhantomData })
    }
    pub const fn preflight(&self) -> Preflight { self.pre }

    /// Create the bus and its owned endpoint memory within one scope.
    /// No fabricated static lifetime or global critical-section backend.
    ///
    /// # Safety
    /// The callback must follow the session's exclusive hardware ownership
    /// and firmware contract, including single-context usage of every bus
    /// and endpoint reference. Before a second bus, call prepare_next_bus.
    #[inline(never)]
    pub unsafe fn with_bus<R>(
        &mut self,
        run: impl for<'a> FnOnce(&'a UsbBusAllocator<Bus>) -> R,
    ) -> R {
        unsafe { self.with_bus_traced(None, run) }
    }
    /// As with_bus, with a one-shot initialization trace. The hook must not
    /// access USB, sleep, or reenter the bus; it runs only on initial enable.
    /// # Safety
    /// Same ownership requirements as with_bus.
    #[inline(never)]
    pub unsafe fn with_bus_traced<R>(&mut self, trace:Option<fn(ControllerInitStage)>, run:impl for<'a> FnOnce(&'a UsbBusAllocator<Bus>)->R)->R {
        assert!(!self.bus_used,"previous USB bus must be quiesced before replacement");
        self.bus_used=true;
        let bus = N0120Bus::new(self.pre.stock_trdt(), peripheral::read(0x044), ((self.pre.hwcfg4>>26)&15) as usize,trace);
        run(&bus)
    }

    /// Replace the logical USB device while retaining the original firmware
    /// snapshot and exclusive peripheral ownership. The previous allocator
    /// and every endpoint have already been dropped by with_bus_traced.
    /// A bounded 250 ms detach interval permits host re-enumeration.
    /// # Safety
    /// Same foreground ownership and live-clock contract as begin. No bus
    /// or endpoint from the preceding closure may be used again.
    /// On failure, do not construct another bus; finish the session.
    pub unsafe fn prepare_next_bus(&mut self)->bool {
        if !self.bus_used || self.restored{return false;}
        if !crate::driver::quiesce(){return false;}
        let start=peripheral::uptime_ms();
        for _ in 0..20_000_000 {
            if peripheral::uptime_ms().wrapping_sub(start)>=250{
                self.bus_used=false;return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Restore global registers and return an observational comparison.
    /// Endpoint state and FIFO contents are not restored.
    pub fn finish(mut self) -> Restoration {
        self.restore();
        let mut report=diagnostics::compare(self.saved);
        report.quiesced=self.quiesced;
        for (i,&v) in self.saved_tx.iter().enumerate(){if peripheral::read(0x104+4*i as u32)!=v{report.tx_mismatch|=1<<i;}}
        report
    }

    fn restore(&mut self) {
        if self.restored { return; }
        self.quiesced=crate::driver::quiesce();
        if !self.quiesced{self.restored=true;return;}
        for i in 1..SAVE_REGS.len() {
            if SAVE_REGS[i] == 0 {
                peripheral::modify(0, 3 << 6, self.saved[i] & (3 << 6));
            } else {
                peripheral::write(SAVE_REGS[i], self.saved[i]);
            }
        }
        for (i,&v) in self.saved_tx.iter().enumerate(){peripheral::write(0x104+4*i as u32,v);}
        peripheral::write(0x008, self.saved[0]);
        self.restored = true;
    }
}
impl Drop for Session {
    fn drop(&mut self) { self.restore(); }
}
