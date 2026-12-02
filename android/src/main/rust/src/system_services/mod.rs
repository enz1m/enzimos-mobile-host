//! System Services Module
//!
//! Consolidates all JNI-based Android system service monitoring (WiFi, Bluetooth,
//! Flashlight, Rotation, Airplane Mode, Brightness) into a single module.
//!
//! Each service receives updates from its Java controller via JNI callbacks into
//! a crossbeam channel, ready to be exposed over the Unix socket bridge in Step 4.

pub mod airplane;
pub mod bluetooth;
pub mod brightness;
pub mod flashlight;
pub mod rotation;
pub mod wifi;

/// Initialize all system service channels.
/// Call this once at startup before any Java callbacks arrive.
pub fn init_all_channels() {
    wifi::init_channel();
    log::info!("WiFi callback channel initialized");

    bluetooth::init_channel();
    log::info!("Bluetooth callback channel initialized");

    flashlight::init_channel();
    log::info!("Flashlight callback channel initialized");

    rotation::init_channel();
    log::info!("Rotation callback channel initialized");

    airplane::init_channel();
    log::info!("Airplane mode callback channel initialized");

    brightness::init_channel();
    log::info!("Brightness callback channel initialized");
}
