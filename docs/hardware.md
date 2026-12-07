# Hardware and firmware evidence

Reference Epsilon commit: [ea4d93b](https://github.com/numworks/epsilon/tree/ea4d93bac83ccdf2ab7bc562e994408f3be11d60).

| Item | N0120 implementation | Evidence |
| --- | --- | --- |
| USB base | 0x40040000 | [N0120 OTG config](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/include/n0120/config/otg.h), physical access observed |
| Controller ID | 0x4f54330a | observed on one device |
| FIFO | physical depth read at preflight; EP0 budget 62 words | upstream allocation 30+16+16 |
| PHY | internal FS | stock GUSBCFG and successful enumeration; host speed to verify |
| Endpoint count | one allocated, physical count decoded from GHWCFG2 | no bulk endpoint validation |
| Stack | expected 0x24037000–0x2403f000 | [board.h](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/include/n0120/config/board.h); SP samples only |
| Clock | supplied 120 MHz, selects >=32 MHz timing class | [upstream bus.rs](https://github.com/stm32-rs/synopsys-usb-otg/blob/v0.5.0/src/bus.rs); actual AHB unknown |
| VBUS query | SVC 52 | [svcall.h](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/shared/drivers/svcall.h) |

Stock Epsilon [USB device polling](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/shared/usb/stack/device_otg.cpp) uses EP0; its [external app dispatcher](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/epsilon/apps/apps_container.cpp) calls the application synchronously. This is evidence for the polling approach but not a guarantee of controller ownership. Epsilon's timing configuration mentions a reduced D1 clock during sleep. Do not assume clocks persist through sleep.

N0110 and N0115 use 0x50000000 in the pinned source; do not attempt those addresses on N0120 or vice versa. No implementation for those models is provided.

Previous observations on one N0120: USB MMIO read/write and custom enumeration worked; the hand-written EP0 state machine returned stale packets. The upstream stack completed 10,000 verified arithmetic exchanges according to the owner, with an intermittent startup reset still unresolved. This is reported physical evidence, not a reproduction by CI. Exact installed firmware/commit and raw logs are not yet recorded.
