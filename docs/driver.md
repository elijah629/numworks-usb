# Native N0120 controller

This revision replaces the generic Synopsys backend with a small N0120-specific implementation of the standard usb-device 0.3.2 UsbBus trait. No custom descriptors, USB request parser or control-transfer protocol stack. EP0, bulk and interrupt endpoints are implemented; ISO is experimental.

The DWC2 register interface and sequences are informed by the earlier verified hardware observations, the upstream [synopsys-usb-otg v0.5.0](https://github.com/stm32-rs/synopsys-usb-otg/tree/v0.5.0) driver and the public [Epsilon source](https://github.com/numworks/epsilon/tree/ea4d93bac83ccdf2ab7bc562e994408f3be11d60). The previous vendored implementation remains in Git history under its MIT license. No upstream controller source is compiled now.

- Own one 64-byte RX packet with separate setup/out and empty states; guard checks and short-buffer handling.
- Drain receive status FIFO with bounded work; suppress old IN completions when a new SETUP aborts the previous transfer.
- Track outstanding IN packets and return WouldBlock rather than overwriting the FIFO.
- Keep IRQ output and DMA disabled, use local atomic exclusion, and bound reset/FIFO waits. Faults detach the device and are observable via the bus and service report.
- Use observed stock turnaround timing, 128 RX words and 16 TX words. No claim about actual AHB frequency.
- Keep standard usb-device address quirk, stall handling, descriptors, classes and control-transfer processing.

Native controller implementation is **not hardware-qualified**. The previous backend is available through Git history. No arbitrary sleep or polling gap is guaranteed. Check enumeration, zero-length and multi-packet transfers, delayed polling, detach, and Epsilon coexistence before enabling additional endpoints.

## Multi-endpoint extension

EP0 control plus endpoint numbers 1–8, independent IN/OUT allocation where the hardware direction map permits. Full-speed bulk MPS 8/16/32/64 and interrupt MPS 1–64. One owned RX packet per endpoint, per-endpoint IN completion masks, dedicated TX FIFO allocation, shared RX capacity scaled by allocated OUT endpoints. Normal 64-byte profile reservation at most 416 of 952 words. Device descriptors use the standard usb-device 256-byte control buffer feature. Nonzero control endpoints are not reported by hardware. ISO is opt-in and limited to one-frame intervals. GHWCFG1 is read before allocation; dedicated FIFO support is required. Nonzero TX FIFO configuration registers are saved/restored, but endpoint transfer state restoration remains unverified. No physical transfer success claimed yet.

The latest allocation planner supports larger packets with the opt-in ISO feature and a compact RX arena. The normal endpoint profile remains control/bulk/interrupt. ISO frame parity, missed-frame abort/rearm, and dynamic FIFO sizes need hardware qualification.

Configuration state is synchronized with `UsbDevice` by `service()`: nonzero endpoints are not armed before configuration, and unconfiguration disables endpoints without resetting EP0 or the address. Session cleanup now attempts a bounded detached core reset before restoring saved global/FIFO configuration. `Restoration::matches()` includes quiescence and nonzero TX FIFO mismatch. This is not restoration of volatile endpoint traffic or proof of Epsilon ownership.
