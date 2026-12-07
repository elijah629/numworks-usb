# Controller driver adaptations

Derived from [synopsys-usb-otg v0.5.0](https://github.com/stm32-rs/synopsys-usb-otg/tree/v0.5.0); upstream MIT license retained in src/driver/upstream-LICENSE. HS register definitions and USB protocol stack retain the upstream implementation.

- Own RX packet buffers by value, with guards and checked capacity (16 words for 64-byte EP0). No fabricated static reference or overlapping allocator slice.
- Serialize bus methods with per-instance AtomicBool acquire/release exclusion. No process-wide critical-section provider. Concurrent/reentrant calls fail closed rather than deadlock; no interrupt-handler use is supported. Private critical-section tokens protect only bus-owned mutexes while the lock is held.
- Keep global interrupt output disabled throughout initialization while retaining event masks for polling.
- Validate the measured 952-word FIFO capacity; keep EP0 only and upstream timing selection (TRDT=6). Actual AHB frequency remains unknown.
- Retain bounded cooperative servicing. Raw sleep regression, firmware coexistence, shutdown and upstream unbounded hardware waits remain unresolved.

This revision changes controller internals and must be requalified physically; previous measurements do not prove this revision works on hardware.
