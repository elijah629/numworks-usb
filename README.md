# NumWorks USB

Experimental, allocation-free Rust USB device support for **stock Epsilon external applications**.

> **Status: alpha / hardware qualification.** Small EP0 transfers have worked on one N0120 (10,000 consecutive verified arithmetic exchanges reported by the owner). The current extraction and extended qualification suite still require physical validation. This is not a production safety guarantee.

## Compatibility

| Cargo feature | Model | Status |
| --- | --- | --- |
| `n0120` (default) | N0120 | Experimental EP0, internal full-speed PHY |
| `n0110` | N0110 | Reserved; compile-time error |
| `n0115` | N0115 | Reserved; compile-time error |

Select exactly one supported model. Do not use runtime MMIO probing to identify models. N0110/N0115 have a different USB base address and are not implemented. Hardware code is only compiled for bare-metal ARM; pure model checks run on desktop.

## Using the crate

```toml
numworks-usb = { git = "https://github.com/elijah629/numworks-usb", default-features = false, features = ["n0120"] }
```

Pin an audited commit for reproducible builds. The native N0120 controller uses per-bus atomic exclusion and owned packet storage. There is no global critical-section backend.

Example integration (inside an NWA application, after checking the hardware and safety contract):

```rust,ignore
use numworks_usb::{Session, build_device, service, usb_device::device::UsbVidPid};

// SAFETY: the application must meet every requirement in Session::begin
// and Session::with_bus, including exclusive ownership, correct firmware
// ABI, no DMA, no concurrent access, and an unplugged cable at startup.
let mut session = unsafe { Session::begin(|_| {}) }?;
unsafe {
    session.with_bus(|bus| {
        // Create your UsbClass using bus before building the device.
        // Supply your own assigned VID/PID.
        let mut class = MyClass::new(bus);
        let mut device = build_device(bus, UsbVidPid(my_vid, my_pid));
        while !should_exit() {
            let report = service(&mut device, &mut [&mut class]);
            if !device.bus().endpoint_guards_intact() { break; }
            if report.fault != numworks_usb::ControllerFault::None { break; }
            if report.pending { continue; }
            // Do only a small nonblocking application work unit here.
        }
    });
}
let report = session.finish();
```

This is an API sketch: `MyClass`, IDs and the exit condition are application-provided. The qualification app contains a complete integration. There is intentionally no automatic network, arbitrary memory, flash or firmware service.

## Architecture

- `model/n0120.rs`: model-specific addresses, expected stack, and pure preflight validation.
- `peripheral.rs`: upstream Synopsys adapter and device construction.
- `session.rs`: scoped controller ownership, endpoint storage and best-effort restoration.
- `diagnostics.rs`: allowlisted register observations, stack samples and restoration reports.
- `driver.rs`: native N0120 DWC2 controller implementing `usb_device::bus::UsbBus`.
- `packet.rs`: owned receive packet and desktop unit tests.
- `usb_device`: re-export of the standard USB stack for custom classes.

Uses a native N0120 controller backend and unmodified `usb-device 0.3.2`; no allocator, RCC/MPU access, or firmware modification. The N0120 controller is an HS core running with its internal **12 Mbit/s full-speed PHY**. Supports EP0 plus full-speed bulk and interrupt endpoints 1–8 as permitted by GHWCFG1/GHWCFG4. Isochronous and nonzero control endpoints are deliberately rejected. Nonzero endpoints require hardware validation.

## Safety and known limitations

This API is deliberately unsafe at the hardware ownership boundary. Back up calculator data before testing; stop on unexpected resets. Never select a model by trying arbitrary peripheral reads, and do not run this in exam mode.

1. Epsilon's public app API does not establish exclusive controller ownership. The observed synchronous app dispatch is not a proof that the kernel never accesses USB.
2. The native driver keeps IRQ output disabled throughout initialization and bounds reset/FIFO waits, reporting controller faults. A fault can hang/reset the calculator.
3. Endpoint buffers are owned by the bus and sized for full-speed control, bulk and interrupt packets. No artificial static reference is created.
4. Per-bus atomic exclusion serializes driver accesses and fails closed on reentry. It does not mask interrupts or authorize concurrent firmware access.
5. Normal cleanup restores selected global registers, not all endpoint/FIFO state. Verify normal Epsilon USB discovery after exiting.
6. The controller inherits stock turnaround timing (TRDT=5 observed); actual AHB frequency and power-state behavior remain unknown.
7. N0120 preflight checks the expected core, PHY, FIFO capacity, device mode and stack pointer; these cannot prove complete memory safety or compatibility.
8. Use legitimately assigned USB identifiers for distribution. The qualification project's development VID/PID is not a public product assignment.

## USB service contract

Use `service()` instead of a single raw `UsbDevice::poll()` before application work. It drains pending RX FIFO status, reset, suspend/resume and IN-completion events with a maximum of 32 calls per turn. A pending report means service again before nonessential UI work. Controller reset and FIFO waits also have finite iteration budgets, not calibrated wall-clock deadlines. Check `report.fault` and stop on failure. Keep polling during application delays; never sleep the firmware or block for computation while a session is active. A new request can arrive at any moment. The earlier 1 ms raw-sleep overflow is an open regression and the scheduler change requires hardware validation; no arbitrary no-poll gap is promised.

## Qualification

Hardware test application: [numworks-memory-test](https://github.com/elijah629/numworks-memory-test). It exercises detached initialization cycles, randomized control transfers, polling tolerance, host reopen, register comparisons and endpoint guards. See [hardware notes](docs/hardware.md) and [qualification plan](docs/qualification.md). Physical hot-plug, suspend/resume, true stack high-water measurement, stock firmware coexistence, multiple firmware revisions and nonzero endpoint hardware operation remain unverified.

Desktop pure tests:

```sh
cargo test --locked
rustup target add thumbv7em-none-eabihf
cargo check --locked --target thumbv7em-none-eabihf --features n0120
```

For the actual NWA build and installation, use the qualification project's Nix pipeline. CI type-checks the library; it cannot demonstrate behavior on hardware.

## License

Dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Upstream dependencies retain their respective licenses.

## Device lifecycle and capabilities

See [capability boundaries](docs/capabilities.md). `DeviceOptions` allows 8/16/32/64-byte EP0 and opt-in remote wakeup. `UsbDevice::force_reset()` schedules a 100 ms soft detach; keep servicing until re-enumeration. The `remote_wakeup` wrapper requires host permission and suspended state. Both are experimental pending physical qualification.

### Experimental ISO transfers

Enable `experimental-isochronous` to allocate full-speed isochronous endpoints, 1–1023 bytes and `bInterval=1`. Shared RX storage and dedicated TX FIFO capacities are checked before allocation. Missed frames are counted by `Bus::isochronous_misses()`, not retransmitted. Other intervals are rejected, and timing/abort behavior needs physical qualification. Keep servicing and avoid display refresh/sleep during streaming.

`service()` must be used to synchronize nonzero endpoint activation with the standard USB device state. `Restoration::matches()` reports bounded core quiescence and saved configuration comparison, including additional TX FIFOs; it does not prove full firmware state restoration.
