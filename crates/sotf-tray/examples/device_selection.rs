//! Pick a synthetic output device by name the way the tray does.
//!
//! Virtual and loopback device names are rejected so a virtual device can
//! never be selected as a physical output. `is_default` marks the device
//! the OS currently reports as the default.

#[derive(Clone, Debug, PartialEq, Eq)]
struct OutputDevice {
    name: String,
    is_default: bool,
    is_virtual: bool,
}

fn is_virtual_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("sotf") || lower.contains("virtual") || lower.contains("loopback")
}

fn select_device<'a>(devices: &'a [OutputDevice], requested: &str) -> Option<&'a OutputDevice> {
    if is_virtual_name(requested) {
        return None;
    }
    devices.iter().find(|device| device.name == requested)
}

fn main() {
    let devices = vec![
        OutputDevice {
            name: "Built-in Output".to_string(),
            is_default: true,
            is_virtual: false,
        },
        OutputDevice {
            name: "USB DAC".to_string(),
            is_default: false,
            is_virtual: false,
        },
        OutputDevice {
            name: "SotF Input".to_string(),
            is_default: false,
            is_virtual: true,
        },
    ];

    assert_eq!(
        select_device(&devices, "USB DAC").map(|device| device.name.as_str()),
        Some("USB DAC")
    );
    assert!(select_device(&devices, "SotF Input").is_none());
    assert!(select_device(&devices, "Missing Device").is_none());
    let default = devices.iter().find(|device| device.is_default).unwrap();
    println!("selected default: {}", default.name);
    println!("device selection passes");
}
