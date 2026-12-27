//! Check device-availability error markers used by smoke classification.
//!
//! Uses only synthetic error strings and `SmokeClass::as_str` values.

use sotf_ctl::smoke::{SmokeClass, is_device_availability_error};

fn main() {
    let cases = [
        ("Audio device 'USB DAC' not found", true),
        ("Device is not available right now", true),
        ("needs playback stream recovery", true),
        ("stream error reported by driver", true),
        ("device id changed", true),
        ("engine panicked", false),
        ("", false),
    ];

    for (text, expected) in cases {
        let actual = is_device_availability_error(Some(text));
        assert_eq!(actual, expected, "{text}");
        println!("{actual} <- {text}");
    }
    assert!(!is_device_availability_error(None));

    for class in [
        SmokeClass::Healthy,
        SmokeClass::MissingDevice,
        SmokeClass::Fault,
        SmokeClass::Settling,
    ] {
        println!("class name: {}", class.as_str());
    }
}
