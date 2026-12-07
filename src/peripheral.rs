//! Hardware adapter. Never access arbitrary peripheral addresses.
use crate::model::*;
use synopsys_usb_otg::{UsbBus, UsbPeripheral};
use usb_device::{class::UsbClass, bus::UsbBusAllocator, device::{UsbDevice, UsbDeviceBuilder, UsbRev, UsbVidPid}};

/// Sealed construction: only the scoped session creates this peripheral.
pub struct N0120Usb { _private: () }
impl N0120Usb {
    pub(crate) const fn new() -> Self { Self { _private: () } }
}
unsafe impl UsbPeripheral for N0120Usb {
    const REGISTERS: *const () = USB_BASE as *const ();
    const HIGH_SPEED: bool = true; // HS core, internal FS PHY
    const FIFO_DEPTH_WORDS: usize = EP0_FIFO_BUDGET;
    const ENDPOINT_COUNT: usize = ENDPOINT_COUNT;
    fn enable() {} // Epsilon already initialized the clock and pins.
    fn ahb_frequency_hz(&self) -> u32 { DRIVER_AHB_HZ }
}
pub type Bus = UsbBus<N0120Usb>;

pub(crate) fn read(offset: u32) -> u32 {
    // All callers use fixed, known USB offsets on the selected board.
    unsafe { core::ptr::read_volatile((USB_BASE + offset) as *const u32) }
}
pub(crate) fn write(offset: u32, value: u32) {
    unsafe { core::ptr::write_volatile((USB_BASE + offset) as *mut u32, value) }
}
pub(crate) fn modify(offset: u32, clear: u32, set: u32) {
    write(offset, (read(offset) & !clear) | set);
}

/// Read VBUS state using the pinned Epsilon SVC ABI.
///
/// # Safety
/// The caller must be executing on N0120 Epsilon with SVC 52 matching the
/// pinned USB-is-plugged ABI. This does not claim compatibility with every
/// firmware or third-party operating system.
pub unsafe fn is_plugged() -> bool {
    let value: u32;
    unsafe {
        core::arch::asm!("svc {number}", number = const USB_PLUGGED_SVC,
            lateout("r0") value, clobber_abi("C"));
    }
    value & 0xff == 1
}

/// Build the standard USB 2.0 EP0 device after allocating its classes.
/// The upstream driver briefly enables the peripheral IRQ during build;
/// this adapter disables the output immediately afterwards.
///
/// # Safety
/// Must be called exactly once per live scoped session with its allocator.
/// The caller owns the peripheral and must provide an appropriate VID/PID.
pub unsafe fn build_device(bus: &UsbBusAllocator<Bus>, vid_pid: UsbVidPid) -> UsbDevice<'_, Bus> {
    let device = UsbDeviceBuilder::new(bus, vid_pid)
        .usb_rev(UsbRev::Usb200)
        .max_packet_size_0(EP0_PACKET_BYTES)
        .expect("valid EP0 packet size")
        .build();
    modify(0x008, 1, 0);
    device
}

/// Maximum number of upstream poll calls per service turn. This bounds
/// iteration count, not time spent inside upstream hardware wait loops.
pub const SERVICE_BUDGET: u8 = 32;

// GINTSTS bits that upstream poll consumes (not SOF or permanently
// asserted TX FIFO-empty bits). RXFLVL may remain set even when
// UsbDevice::poll returns false after consuming a status-only entry.
const PENDING_EVENTS: u32 = (1 << 4) | (1 << 11) | (1 << 12)
    | (1 << 13) | (1 << 18) | (1 << 31);

/// Outcome of a bounded USB service turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServiceReport {
    pub polls: u8,
    pub activity: bool,
    /// The budget expired with controller work still pending.
    pub pending: bool,
}

/// Service queued controller events before returning to application work.
///
/// Unlike a single `UsbDevice::poll`, this also drains status-only
/// RX FIFO entries, reset/suspend/resume events and IN completions.
/// This does not guarantee that the host cannot send a new request
/// immediately after returning; applications must call this frequently.
/// Do not block or enter firmware sleep while USB is active.
///
/// # Safety
/// The device and classes must belong to the same live N0120 session.
/// The caller must satisfy the session's ownership and clock contract.
pub unsafe fn service(
    device: &mut UsbDevice<'_, Bus>,
    classes: &mut [&mut dyn UsbClass<Bus>],
) -> ServiceReport {
    let mut activity = false;
    let mut polls = 0;
    loop {
        activity |= device.poll(classes);
        polls += 1;
        let pending = read(0x014) & PENDING_EVENTS != 0;
        if !pending || polls == SERVICE_BUDGET {
            return ServiceReport { polls, activity, pending };
        }
    }
}
