//! Restricted observational diagnostics, no arbitrary address access.
use crate::{model::*, peripheral::read};

pub const SAVE_REGS: [u32; 12] = [0x008,0x018,0x00c,0x038,0x024,0x028,
    0x800,0x810,0x814,0x81c,0x000,0xe00];
pub const WATCH_REGS: [u32; 8] = [0x008,0x018,0x00c,0x038,0x024,0x028,0x810,0x81c];

/// Read a fixed, non-destructive diagnostic register.
///
/// # Safety
/// Caller must be on the selected hardware with its USB registers mapped
/// and its peripheral clock available. No RX FIFO pop, memory or RCC access.
pub unsafe fn observed_register(offset: u32) -> Option<u32> {
    if matches!(offset, 0x000|0x008|0x00c|0x014|0x018|0x024|0x028|0x038|
        0x040|0x044|0x048|0x04c|0x050|0x800|0x804|0x808|0x810|0x814|0x81c|0xe00) {
        Some(read(offset))
    } else { None }
}
/// Sample the current stack pointer; not a stack watermark.
pub fn sample_sp() -> u32 {
    let sp: u32;
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags)); }
    sp
}

pub(crate) fn preflight() -> Preflight {
    Preflight { core_id: read(0x040), hwcfg2: read(0x048), hwcfg3: read(0x04c),
        hwcfg4: read(0x050), gusbcfg: read(0x00c), dcfg: read(0x800),
        dctl: read(0x804), gahbcfg: read(0x008), gintsts: read(0x014), sp: sample_sp() }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Restoration {
    pub before: [u32; 12],
    pub after: [u32; 12],
    pub compared: u32,
    pub mismatch: u32,
    pub tx_mismatch:u16,
    pub quiesced:bool,
}
impl Restoration {
    pub const fn matches(&self) -> bool { self.mismatch == 0 && self.tx_mismatch==0 && self.quiesced }
}
pub(crate) fn compare(before: [u32; 12]) -> Restoration {
    let after = core::array::from_fn(|i| read(SAVE_REGS[i]));
    let mut mismatch = 0;
    for i in 0..SAVE_REGS.len() {
        let mask = if SAVE_REGS[i] == 0 { 3 << 6 } else { u32::MAX };
        if (before[i] ^ after[i]) & mask != 0 { mismatch |= 1 << i; }
    }
    Restoration { before, after, compared: (1 << SAVE_REGS.len()) - 1, mismatch, tx_mismatch:0,quiesced:false }
}
