//! Clamp synthetic volume values and encode `set_volume` commands.
//!
//! Mirrors the tray volume handler and the `sotf-ctl volume` range of
//! 0.0 through 1.0.

fn clamp_volume(volume: f32) -> f32 {
    volume.clamp(0.0, 1.0)
}

fn set_volume_command(volume: f32) -> String {
    format!(
        "{{\"command\":\"set_volume\",\"volume\":{}}}",
        clamp_volume(volume)
    )
}

fn main() {
    for (input, expected) in [(0.5f32, 0.5f32), (-0.25, 0.0), (1.75, 1.0), (1.0, 1.0)] {
        assert_eq!(clamp_volume(input), expected);
        println!("{input} -> {}", clamp_volume(input));
    }
    println!("{}", set_volume_command(0.8));
    println!("volume clamp passes");
}
