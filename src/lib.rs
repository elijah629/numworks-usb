//! Experimental, allocation-free USB device adapter for N0120 external apps.
//!
//! Read the repository safety contract before enabling the hardware API.
//! Model selection is compile-time; unsupported hardware is never probed.
#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(any(feature = "n0110", feature = "n0115"))]
compile_error!("N0110/N0115 are reserved model features, not implemented; select n0120 only");
#[cfg(all(target_arch = "arm", target_os = "none", not(feature = "n0120")))]
compile_error!("select a supported calculator model: n0120");

#[cfg(feature = "n0120")]
pub mod model;
#[cfg(feature = "n0120")]
pub mod capabilities;

#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
mod peripheral;
#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
pub mod diagnostics;
#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
pub mod session;
#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
mod driver;
#[cfg(all(feature = "n0120", any(test, all(target_arch = "arm", target_os = "none"))))]
mod packet;
#[cfg(all(feature = "n0120", any(test, all(target_arch = "arm", target_os = "none"))))]
mod rx_bank;
#[cfg(all(feature = "n0120", any(test, all(target_arch = "arm", target_os = "none"))))]
mod fifo_plan;

#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
pub use peripheral::{build_device, build_device_with_options, DeviceOptions, remote_wakeup, is_plugged, service, Bus, ServiceReport, SERVICE_BUDGET};
#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
pub use driver::{ControllerFault,ControllerInitStage};
#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
pub use session::{InitStage, Session};
#[cfg(all(feature = "n0120", target_arch = "arm", target_os = "none"))]
pub use usb_device;
