//! N0120 only. Based on Epsilon ea4d93bac83ccdf2ab7bc562e994408f3be11d60.
//! These constants must not be used to probe a different model.

pub const USB_BASE: u32 = 0x4004_0000;
pub const CORE_ID: u32 = 0x4f54_330a;
pub const STACK_LOW: u32 = 0x2403_7000;
pub const STACK_HIGH: u32 = 0x2403_f000;
pub const EP0_PACKET_BYTES: u8 = 64;
pub const ENDPOINT_COUNT: usize = 9;
/// Maximum normal 64-byte endpoint profile: 272 RX + 9 × 16 TX words.
/// ISO profiles use checked dynamic allocation up to PHYSICAL_FIFO_WORDS.
pub const MAX_FIFO_BUDGET: usize = 416;
// Stock-style 128-word RX FIFO + 16-word EP0 TX FIFO.
pub const EP0_FIFO_BUDGET: usize = 144;
// Confirmed by GHWCFG3 on the qualified N0120. Validate before use.
pub const PHYSICAL_FIFO_WORDS: usize = 952;
// Exact AHB frequency is unknown. Timing is inherited from stock firmware.
// Zero is the telemetry sentinel for an unspecified clock frequency.
pub const DRIVER_AHB_HZ: u32 = 0;
pub const USB_PLUGGED_SVC: u8 = 52;
pub const TIMING_MILLIS_SVC: u8 = 48;

/// Snapshot of the registers required for preflight.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Preflight {
    pub core_id: u32,
    pub hwcfg2: u32,
    pub hwcfg3: u32,
    pub hwcfg4: u32,
    pub gusbcfg: u32,
    pub dcfg: u32,
    pub dctl: u32,
    pub gahbcfg: u32,
    pub gintsts: u32,
    pub sp: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreflightError {
    CableConnected,
    WrongCore,
    NotDetached,
    HostMode,
    DmaEnabled,
    InsufficientFifo,
    InsufficientEndpoints,
    WrongPhy,
    StackRange,
    NoDedicatedTxFifos,
}
impl PreflightError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::CableConnected => "unplug USB before initialization",
            Self::WrongCore => "unexpected USB core ID",
            Self::NotDetached => "controller is not soft-disconnected",
            Self::HostMode => "controller is in host mode",
            Self::DmaEnabled => "DMA is enabled",
            Self::InsufficientFifo => "insufficient controller FIFO",
            Self::InsufficientEndpoints => "insufficient endpoints",
            Self::WrongPhy => "internal full-speed PHY not selected",
            Self::StackRange => "stack pointer outside expected range",
            Self::NoDedicatedTxFifos => "dedicated TX FIFO hardware required",
        }
    }
}
impl Preflight {
    pub const fn fifo_words(&self) -> u32 { self.hwcfg3 >> 16 }
    pub const fn endpoint_count(&self) -> u32 { ((self.hwcfg2 >> 10) & 15) + 1 }
    pub const fn stock_trdt(&self) -> u32 { (self.gusbcfg >> 10) & 15 }
    pub const fn as_words(&self) -> [u32; 8] {
        [self.hwcfg2, self.hwcfg3, self.hwcfg4, self.gusbcfg, self.dcfg,
         self.dctl, self.gahbcfg, self.sp]
    }
    pub fn validate(&self) -> Result<(), PreflightError> {
        use PreflightError::*;
        if self.core_id != CORE_ID { return Err(WrongCore); }
        if self.dctl & 2 == 0 { return Err(NotDetached); }
        if self.gintsts & 1 != 0 { return Err(HostMode); }
        if self.gahbcfg & (1 << 5) != 0 { return Err(DmaEnabled); }
        if self.fifo_words() < PHYSICAL_FIFO_WORDS as u32 { return Err(InsufficientFifo); }
        if self.hwcfg4 & (1 << 25) == 0 { return Err(NoDedicatedTxFifos); }
        if self.endpoint_count() < ENDPOINT_COUNT as u32 { return Err(InsufficientEndpoints); }
        if self.gusbcfg & (1 << 6) == 0 { return Err(WrongPhy); }
        if !(STACK_LOW..=STACK_HIGH).contains(&self.sp) { return Err(StackRange); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn valid() -> Preflight {
        Preflight { core_id: CORE_ID, hwcfg2: 0x229f_e190, hwcfg3: 0x03b8_d2e8,
            hwcfg4: 0xe3f0_0030, gusbcfg: 0x4000_1440, dcfg: 3, dctl: 2,
            gahbcfg: 0, gintsts: 0, sp: STACK_HIGH - 128 }
    }
    #[test]
    fn expected_configuration() {
        let p = valid();
        assert_eq!(p.validate(), Ok(()));
        assert_eq!(p.fifo_words(), 952);
        assert_eq!(p.endpoint_count(), 9);
        assert_eq!(p.stock_trdt(), 5);
    }
    #[test]
    fn refuses_invalid_configurations() {
        use PreflightError::*;
        let p = valid();
        assert_eq!(Preflight { core_id: 0, ..p }.validate(), Err(WrongCore));
        assert_eq!(Preflight { dctl: 0, ..p }.validate(), Err(NotDetached));
        assert_eq!(Preflight { gintsts: 1, ..p }.validate(), Err(HostMode));
        assert_eq!(Preflight { gahbcfg: 32, ..p }.validate(), Err(DmaEnabled));
        assert_eq!(Preflight { hwcfg3: 951 << 16, ..p }.validate(), Err(InsufficientFifo));
        assert_eq!(Preflight { gusbcfg: 0, ..p }.validate(), Err(WrongPhy));
        assert_eq!(Preflight { sp: STACK_LOW - 4, ..p }.validate(), Err(StackRange));
        assert_eq!(Preflight { sp: STACK_HIGH + 4, ..p }.validate(), Err(StackRange));
    }
}
