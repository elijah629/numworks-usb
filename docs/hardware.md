# Hardware and firmware evidence

Reference Epsilon commit: [ea4d93b](https://github.com/numworks/epsilon/tree/ea4d93bac83ccdf2ab7bc562e994408f3be11d60).

| Item | N0120 implementation | Evidence |
| --- | --- | --- |
| USB base | 0x40040000 | [N0120 OTG config](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/include/n0120/config/otg.h), physical access observed |
| Controller ID | 0x4f54330a | observed on one device |
| FIFO | 952 words observed (3,808 bytes); EP0 budget 62 words | upstream allocation 30+16+16 |
| PHY | internal FS | stock GUSBCFG and host speed code 2 (12 Mbit/s) |
| Endpoint count | one allocated, nine reported including EP0 | no bulk endpoint validation |
| Stack | expected 0x24037000–0x2403f000 | [board.h](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/include/n0120/config/board.h); SP samples only |
| Clock | supplied 120 MHz, selects >=32 MHz timing class | [upstream bus.rs](https://github.com/stm32-rs/synopsys-usb-otg/blob/v0.5.0/src/bus.rs); actual AHB unknown; stock TRDT=5, driver TRDT=6 |
| VBUS query | SVC 52 | [svcall.h](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/shared/drivers/svcall.h) |

Stock Epsilon [USB device polling](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/shared/ion/src/device/shared/usb/stack/device_otg.cpp) uses EP0; its [external app dispatcher](https://github.com/numworks/epsilon/blob/ea4d93bac83ccdf2ab7bc562e994408f3be11d60/epsilon/apps/apps_container.cpp) calls the application synchronously. This is evidence for the polling approach but not a guarantee of controller ownership. Epsilon's timing configuration mentions a reduced D1 clock during sleep. Do not assume clocks persist through sleep.

N0110 and N0115 use 0x50000000 in the pinned source; do not attempt those addresses on N0120 or vice versa. No implementation for those models is provided.

Previous observations on one N0120: USB MMIO read/write and custom enumeration worked; the hand-written EP0 state machine returned stale packets. The upstream stack completed 10,000 verified arithmetic exchanges according to the owner, with an intermittent startup reset still unresolved. This is reported physical evidence, not a reproduction by CI. Exact installed firmware/commit and raw logs are not yet recorded.

## N0120 qualification report — 2026-12-07

Owner-supplied output after the standalone library extraction (exact installed firmware/build not independently verified):

| Register | Value |
| --- | --- |
| GSNPSID | 0x4f54330a |
| GHWCFG2 | 0x229fe190 |
| GHWCFG3 | 0x03b8d2e8 |
| GHWCFG4 | 0xe3f00030 |
| Stock GUSBCFG | 0x40001440 |
| Driver GUSBCFG | 0x40001840 |
| GRXFSIZ | 0x0000002e (46 words) |
| GNPTXFSIZ | 0x0010002e (16 words at offset 46) |

Physical FIFO depth decodes to 952 words, not the earlier 904-word estimate. GHWCFG2 reports nine device endpoints including EP0; only EP0 is validated. Host negotiated full speed. Global IRQ output and DMA were disabled during the session. Lowest sampled SP 0x2403e118, 28,952 bytes above the expected stack lower boundary; no guard corruption or sampled register changes. This is not a peak-stack or concurrency proof.

All 13 payload lengths (0,1,7,8,15,16,31,32,63,64,65,127,128 bytes) passed 16 trials each: 192 nonempty round-trip echoes and 16 zero-length writes verified via telemetry. Total payload 17,824 bytes in 0.166 s; median 710 us, p95 1,081 us, p99 1,181 us, maximum 17,646 us. Expected unsupported-request STALL and subsequent valid echo passed.

**Open regression:** polling with no deliberate delay passed; a deliberate 1 ms firmware sleep between polls caused LIBUSB_ERROR_OVERFLOW on request 0x58 (8-byte echo IN). Normal polling was restored and subsequent telemetry/audit reads succeeded. This is a single observed failure, not a measured universal maximum safe poll interval. Prior observed maximum gap 18 ms occurred under normal operation. One reported control error is consistent with the intentionally rejected request. Root cause is unverified: do not infer FIFO corruption, clock frequency, or timing causality solely from this result. A separate host-paced versus active-pause versus firmware-sleep test has been added to the qualification application. Restoration was not exercised (prior_sessions=0); host reopen was skipped after the sweep failed.
