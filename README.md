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
numworks-usb = { git = "https://github.com/elijah629/numworks-usb", default-features = false, features = ["n0120", "poll-only-critical-section"] }
```

Pin an audited commit for reproducible builds. The optional critical-section feature installs a **global no-op backend**; omit it if your application supplies its own correct backend. It is only appropriate for a single-context polling program with no concurrent critical-section users.

Example integration (inside an NWA application, after checking the hardware and safety contract):

```rust,ignore
use numworks_usb::{Session, build_device, service, usb_device::device::UsbVidPid};

// SAFETY: the application must meet every requirement in Session::begin
// and Session::with_bus, including exclusive ownership, correct firmware
// ABI, no DMA, no concurrent access, and an unplugged cable at startup.
let mut session = unsafe { Session::begin(|_| {}) }?;
unsafe {
    session.with_bus(|bus, guards| {
        // Create your UsbClass using bus before building the device.
        // Supply your own assigned VID/PID.
        let mut class = MyClass::new(bus);
        let mut device = build_device(bus, UsbVidPid(my_vid, my_pid));
        while !should_exit() {
            let report = service(&mut device, &mut [&mut class]);
            if !guards.intact() { break; }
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
- `critical.rs`: explicitly opt-in polling-only critical-section backend.
- `usb_device`: re-export of the standard USB stack for custom classes.

Uses unmodified `synopsys-usb-otg 0.5.0` and `usb-device 0.3.2`; no allocator, RCC/MPU access, or firmware modification. The N0120 controller is an HS core running with its internal **12 Mbit/s full-speed PHY**. Only EP0 is allocated currently. CDC-ACM and bulk endpoints are future work.

## Safety and known limitations

This API is deliberately unsafe at the hardware ownership boundary. Back up calculator data before testing; stop on unexpected resets. Never select a model by trying arbitrary peripheral reads, and do not run this in exam mode.

1. Epsilon's public app API does not establish exclusive controller ownership. The observed synchronous app dispatch is not a proof that the kernel never accesses USB.
2. The upstream driver briefly enables its IRQ output during initialization and contains unbounded hardware waits. A fault can hang/reset the calculator.
3. The upstream endpoint-memory API requires static storage. Scoped stack storage is an explicitly unsafe workaround, not a lifetime-sound replacement. The callback must never allow dependent objects or access to escape.
4. The optional no-op critical-section implementation cannot mask CPU interrupts and is unsuitable for multi-context use.
5. Normal cleanup restores selected global registers, not all endpoint/FIFO state. Verify normal Epsilon USB discovery after exiting.
6. `120 MHz` is a timing-class input, not a measured AHB clock. At full speed the pinned driver selects TRDT=6 for AHB >=32 MHz. Sleep/clock changes remain unverified.
7. N0120 preflight checks the expected core, PHY, FIFO capacity, device mode and stack pointer; these cannot prove complete memory safety or compatibility.
8. Use legitimately assigned USB identifiers for distribution. The qualification project's development VID/PID is not a public product assignment.

## USB service contract

Use `service()` instead of a single raw `UsbDevice::poll()` before application work. It drains pending RX FIFO status, reset, suspend/resume and IN-completion events with a maximum of 32 upstream calls per turn. A pending report means service again before nonessential UI work. This is an iteration bound, not a wall-clock bound on upstream hardware waits. Keep polling during application delays; never sleep the firmware or block for computation while a session is active. A new request can arrive at any moment. The earlier 1 ms raw-sleep overflow is an open regression and the scheduler change requires hardware validation; no arbitrary no-poll gap is promised.

## Qualification

Hardware test application: [numworks-memory-test](https://github.com/elijah629/numworks-memory-test). It exercises detached initialization cycles, randomized control transfers, polling tolerance, host reopen, register comparisons and endpoint guards. See [hardware notes](docs/hardware.md) and [qualification plan](docs/qualification.md). Physical hot-plug, suspend/resume, true stack high-water measurement, stock firmware coexistence, multiple firmware revisions and nonzero endpoints remain unverified.

Desktop pure tests:

```sh
cargo test --locked
rustup target add thumbv7em-none-eabihf
cargo check --locked --target thumbv7em-none-eabihf --features poll-only-critical-section
```

For the actual NWA build and installation, use the qualification project's Nix pipeline. CI type-checks the library; it cannot demonstrate behavior on hardware.

## License

Dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Upstream dependencies retain their respective licenses.
