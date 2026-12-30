//! Shared by ryukazed and its clients: the daemon's D-Bus names, the status
//! it reports, the sysfs it reads (msi-ec, power supplies, the dGPU, the
//! CPU's energy-performance preference), the
//! EC RAM behind ec_sys for what msi-ec lacks (the fan curves, USB Power
//! Share, the GPU MUX, Apex, local dimming), MSI's EFI variable and the
//! lighting controllers, the keyboard's and the light bar's, and the
//! keyboard pictures' layout files.

pub mod apex;
pub mod dgpu;
pub mod efivar;
pub mod epp;
pub mod fans;
pub mod gpu_mux;
pub mod keyboard;
pub mod layout;
pub mod lightbar;
pub mod lighting;
pub mod local_dimming;
pub mod msi_ec;
pub mod power_supply;
pub mod raw_ec;
mod status;
pub mod steelseries;
pub mod usb_share;

pub use status::{AvailableSensor, FanSensor, Status, UNKNOWN_TEMP};

/// ryukazed's well-known name on the system bus.
pub const BUS_NAME: &str = "io.github.kontonkara.ryukaze";

/// Where ryukazed serves its interface.
pub const OBJECT_PATH: &str = "/io/github/kontonkara/ryukaze";

/// Where the temperatures cooler boost comes on at by itself may sit, °C:
/// lower, it would come on at everyday loads.
pub const COOLER_BOOST_MARKS: std::ops::RangeInclusive<u8> = 60..=100;
