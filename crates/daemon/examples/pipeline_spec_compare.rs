//! Compare synthetic pipeline specs the way the daemon compares applied state.
//!
//! Two specs match only when the output device, channel geometry, and the
//! ordered user plugin list all match. This uses string plugin types as a
//! stand-in for the daemon's `PluginConfig` values.

#[derive(Clone, Debug, PartialEq, Eq)]
struct PipelineSpec {
    output_device: Option<String>,
    user_plugins: Vec<String>,
    input_channels: usize,
    output_channels: usize,
}

fn pipeline_specs_match(first: &PipelineSpec, second: &PipelineSpec) -> bool {
    first == second
}

fn main() {
    let base = PipelineSpec {
        output_device: Some("Built-in Output".to_string()),
        user_plugins: vec!["gain".to_string(), "eq".to_string()],
        input_channels: 2,
        output_channels: 2,
    };
    let identical = base.clone();
    assert!(pipeline_specs_match(&base, &identical));

    let different_device = PipelineSpec {
        output_device: Some("USB DAC".to_string()),
        ..base.clone()
    };
    assert!(!pipeline_specs_match(&base, &different_device));

    let different_channels = PipelineSpec {
        input_channels: 8,
        ..base.clone()
    };
    assert!(!pipeline_specs_match(&base, &different_channels));

    let reordered = PipelineSpec {
        user_plugins: vec!["eq".to_string(), "gain".to_string()],
        ..base.clone()
    };
    assert!(!pipeline_specs_match(&base, &reordered));

    println!("spec comparison: identical matches, device/channel/order changes do not");
}
