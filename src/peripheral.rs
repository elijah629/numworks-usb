//! Hardware adapter. Never access arbitrary peripheral addresses.
use crate::model::*;
use crate::driver::N0120Bus;
use usb_device::{UsbError, class::UsbClass, bus::UsbBusAllocator, device::{UsbDevice, UsbDeviceBuilder, UsbDeviceState, UsbRev, UsbVidPid}};

pub type Bus = N0120Bus;

// SVC 48 returns a uint64_t in r0/r1. Low 32 bits suffice for bounded
// wrap-safe intervals; the pinned Epsilon ABI is part of Session's contract.
pub(crate) fn uptime_ms()->u32 {
    let low:u32;
    unsafe{core::arch::asm!("svc {number}",number=const TIMING_MILLIS_SVC,lateout("r0") low,lateout("r1") _,clobber_abi("C"));}
    low
}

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
/// The adapted controller driver keeps global IRQ output masked throughout.
///
/// # Safety
/// Must be called exactly once per live scoped session with its allocator.
/// The caller owns the peripheral and must provide an appropriate VID/PID.
pub unsafe fn build_device(bus: &UsbBusAllocator<Bus>, vid_pid: UsbVidPid) -> UsbDevice<'_, Bus> {
    unsafe { build_device_with_options(bus,vid_pid,DeviceOptions::default()) }.expect("valid default device options")
}

/// Opt in to a different EP0 size or USB remote wakeup advertisement.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct DeviceOptions{pub ep0_packet_size:u8,pub remote_wakeup:bool}
impl Default for DeviceOptions{fn default()->Self{Self{ep0_packet_size:EP0_PACKET_BYTES,remote_wakeup:false}}}
/// # Safety
/// Same session, hardware ownership, and identifier contract as build_device.
pub unsafe fn build_device_with_options(bus:&UsbBusAllocator<Bus>,vid_pid:UsbVidPid,options:DeviceOptions)->usb_device::Result<UsbDevice<'_,Bus>> {
    let device = UsbDeviceBuilder::new(bus, vid_pid)
        .usb_rev(UsbRev::Usb200)
        .supports_remote_wakeup(options.remote_wakeup)
        .max_packet_size_0(options.ep0_packet_size)
        .map_err(|_|UsbError::Unsupported)?
        .build();
    // enable() already masks global IRQ output. Avoid a redundant MMIO
    // access after allocator freeze while the device is detached.
    Ok(device)
}

/// Signal remote wakeup only after the host has enabled the feature and
/// the device has entered USB suspend. The controller enforces >=5 ms
/// suspend and attempts a 2 ms resume pulse. Requires physical validation.
pub fn remote_wakeup(device:&UsbDevice<'_,Bus>)->usb_device::Result<()> {
    if device.state()!=UsbDeviceState::Suspend||!device.remote_wakeup_enabled(){return Err(UsbError::InvalidState);}
    device.bus().signal_remote_wakeup()
}

/// Maximum number of controller poll calls per service turn. Controller waits also use finite iteration budgets.
pub const SERVICE_BUDGET: u8 = 32;

// GINTSTS bits that controller poll consumes (not SOF or permanently
// asserted TX FIFO-empty bits). RXFLVL may remain set even when
// UsbDevice::poll returns false after consuming a status-only entry.


/// Outcome of a bounded USB service turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServiceReport {
    pub polls: u8,
    pub activity: bool,
    /// The budget expired with controller work still pending.
    pub pending: bool,
    pub fault: crate::driver::ControllerFault,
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
        match device.state(){UsbDeviceState::Configured=>device.bus().sync_configuration(true),UsbDeviceState::Default|UsbDeviceState::Addressed=>device.bus().sync_configuration(false),UsbDeviceState::Suspend=>{}}
        polls += 1;
        let fault = device.bus().fault();
        let pending = device.bus().pending_events();
        if !pending || polls == SERVICE_BUDGET {
            return ServiceReport { polls, activity, pending, fault };
        }
    }
}
