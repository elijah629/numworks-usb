# Qualification plan

## Available in numworks-memory-test

- Unplugged initialization/cleanup cycles, explicit EXE key.
- Controller fingerprint and negotiated speed, stock versus driver timing.
- Deterministic random EP0 echo at 0–128 byte boundaries, verified round-trip latency.
- Unsupported request STALL and subsequent valid transfer.
- Polling-delay sweep with automatic timeout; register stability observations.
- Repeated host close/reopen; next-session comparison of saved/restored registers.
- Sampled stack bounds and endpoint buffer guards (not full stack watermark).

After backup, run the linked project's install and qualification instructions. Record firmware revision, hardware model, exact commits, output, and any crash. A failed test is evidence; do not repeatedly attempt a crashing initialization.

## Manual or future

Physical hot-plug/re-enumeration, official Epsilon discovery after exit, repeated cold launches, suspend/resume, one-hour endurance, workload latency, actual clock class, endpoint allocation/bulk/CDC, cross-platform host compatibility.

## Release gates (not satisfied)

Hardware validation of the native controller, owned buffers and per-bus lock; exclusive firmware ownership contract; bounded-wait fault behavior; verified cleanup/coexistence; model-specific clock and power state validation; hardware test results; assigned public VID/PID. No finite stress test establishes Rust soundness.

## Latest controller suite

Desktop tests cover hardware configuration decode, endpoint direction maps, FIFO budget rejection, packet-bank allocation, independent packets, zero-length packets, and full-size ISO storage. Hardware profiles and instructions are maintained in numworks-memory-test. Physical wakeup/suspend, electrical signaling, USB-IF compliance, and firmware coexistence are separate manual gates; no hardware pass is implied by CI.
