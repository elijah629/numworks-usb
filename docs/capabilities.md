# N0120 capability boundaries

The owner measured GHWCFG2=0x229fe190, GHWCFG3=0x03b8d2e8, GHWCFG4=0xe3f00030. Decode definitions follow the [DWC2 hardware register definitions](https://codebrowser.dev/linux/linux/drivers/usb/dwc2/hw.h.html).

The core advertises nine endpoint numbers, eight additional IN endpoints, zero additional device control endpoints, 952 FIFO words, an internal DMA architecture, descriptor DMA, dedicated full-speed PHY and an external ULPI high-speed PHY interface. The latter does NOT establish that an external PHY exists on the board. It also advertises OTG role capability and LPM/charging logic, not proof of a VBUS source, USB-C role-switch controller, safe DMA address range, or firmware handoff.

Device support: EP0 at 8/16/32/64, bulk/interrupt, polling, bounded hardware waits, software disconnect/re-enumeration, suspend/resume observation, opt-in remote wakeup (host permission and suspend check). No USB-C power or role changes, no DMA register writes, no IRQ-vector manipulation. LPM/BC/host/HS require separate board/firmware evidence and implementation. No nonzero control endpoints reported. The new features require physical validation. No claim of electrical or USB-IF compliance.

SVC 48 timing follows Epsilon's [svcall.h](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/shared/drivers/svcall.h). It is used only for bounded device timing.

Experimental full-speed isochronous transfers are available under `experimental-isochronous` (1–1023 bytes, bInterval=1). Other interval exponents, LPM, battery charger negotiation, DMA, IRQ-driven service, high-speed PHY and host/OTG remain unimplemented pending separate qualification. Synchronous polling is the supported application model.
