use super::*;
use driver_common::AudioDriver;
use std::io::{Seek, Write};
use std::process::{Child, Command, Stdio};

fn play_tagged_stereo() -> Child {
    let mut pcm = tempfile::tempfile().unwrap();
    let mut bytes = Vec::with_capacity(48_000 * 8);
    for frame in 0..48_000 {
        for hz in [600.0, 1200.0] {
            let phase = std::f64::consts::TAU * hz * frame as f64 / 48_000.0;
            bytes.extend_from_slice(&((0.25 * phase.sin()) as f32).to_le_bytes());
        }
    }
    pcm.write_all(&bytes).unwrap();
    pcm.rewind().unwrap();
    Command::new("pw-cat")
        .args([
            "--playback",
            "--target",
            SOTF_VIRTUAL_SINK_NAME,
            "--rate",
            "48000",
            "--channels",
            "2",
            "--format",
            "f32",
            "-",
        ])
        .stdin(Stdio::from(pcm))
        .spawn()
        .expect("start pw-cat for the virtual sink")
}

fn matches_tagged_stereo(window: &[f32]) -> bool {
    [12_usize, 24].into_iter().enumerate().all(|(ch, cycles)| {
        let samples = window.iter().skip(ch).step_by(2).copied();
        let crossings = samples
            .clone()
            .zip(samples.clone().skip(1))
            .filter(|&(a, b)| a <= 0.0 && b > 0.0)
            .count();
        let energy: f32 = samples.map(|v| v * v).sum();
        crossings.abs_diff(cycles) <= 1 && energy / 960.0 > 0.01
    })
}

#[test]
#[ignore = "requires pw-cat and a PipeWire session with the SotF Virtual sink"]
fn captures_sink_monitor_samples() {
    let _ = env_logger::try_init();
    let mut driver = PipeWireCaptureDriver::new();
    driver.initialize().expect("initialize");
    let status = driver.status();
    assert!(status.driver_installed, "driver must find the virtual sink");
    driver.set_engine_ready(true);

    require_tagged_playback(&mut driver);
    driver.shutdown();
}

fn require_tagged_playback(driver: &mut PipeWireCaptureDriver) {
    let mut playback = play_tagged_stereo();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut captured = Vec::new();
    let mut buffer = vec![0.0_f32; 4096];
    let mut status = None;
    while Instant::now() < deadline {
        let frames = driver.read_audio(&mut buffer);
        captured.extend_from_slice(&buffer[..frames * 2]);
        status = playback.try_wait().unwrap();
        if status.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if status.is_none() {
        let _ = playback.kill();
        let _ = playback.wait();
    }
    assert!(
        status.is_some_and(|s| s.success()),
        "pw-cat playback failed or timed out"
    );
    let matches = captured
        .chunks_exact(960 * 2)
        .filter(|window| matches_tagged_stereo(window))
        .count();
    assert!(
        matches >= 3,
        "{matches} matching 20 ms windows in {} captured frames",
        captured.len() / 2
    );
    println!("Matched {matches} stereo windows at 48 kHz (600 Hz left, 1200 Hz right)");
}

struct Service(Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(message: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn start_private_services() -> (Service, Service) {
    let server = Service(Command::new("pipewire").spawn().expect("start PipeWire"));
    wait_for("private PipeWire sink did not appear", || {
        Command::new("pw-cli")
            .args(["ls", "Node"])
            .output()
            .is_ok_and(|r| {
                r.status.success()
                    && String::from_utf8_lossy(&r.stdout).contains(SOTF_VIRTUAL_SINK_NAME)
            })
    });
    let policy = Service(
        Command::new("wireplumber")
            .spawn()
            .expect("start WirePlumber"),
    );
    (policy, server)
}

#[test]
#[ignore = "requires Linux PipeWire, WirePlumber, pw-cat, pw-cli and dbus-run-session"]
fn recovers_after_private_server_restart() {
    const CHILD: &str = "SOTF_TEST_PRIVATE_PIPEWIRE";
    if std::env::var_os(CHILD).is_none() {
        let runtime = tempfile::tempdir().unwrap();
        let config = runtime.path().join("config");
        let dropins = config.join("pipewire/pipewire.conf.d");
        std::fs::create_dir_all(&dropins).unwrap();
        let sink = "10-sotf-virtual-sink.conf";
        std::fs::write(
            dropins.join(sink),
            include_bytes!("../../../../builds/linux/10-sotf-virtual-sink.conf"),
        )
        .unwrap();
        let status = Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "pipewire_capture::tests::recovers_after_private_server_restart",
                "--nocapture",
            ])
            .env(CHILD, runtime.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("PIPEWIRE_RUNTIME_DIR", runtime.path())
            .env("PIPEWIRE_REMOTE", "pipewire-0")
            .env("XDG_CONFIG_HOME", config)
            .env("XDG_STATE_HOME", runtime.path().join("state"))
            .env("XDG_CACHE_HOME", runtime.path().join("cache"))
            .env_remove("PIPEWIRE_CONFIG_DIR")
            .env_remove("PIPEWIRE_CONFIG_NAME")
            .env_remove(CAPTURE_DEVICE_ENV)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "private session test failed with {status}"
        );
        return;
    }
    assert_eq!(
        std::env::var_os(CHILD),
        std::env::var_os("PIPEWIRE_RUNTIME_DIR")
    );
    let _ = env_logger::try_init();
    let session = start_private_services();
    let mut driver = PipeWireCaptureDriver::new();
    driver.initialize().unwrap();
    assert!(driver.status().driver_ready);
    driver.set_engine_ready(true);
    require_tagged_playback(&mut driver);
    drop(session);
    wait_for(
        "driver still reports a disconnected PipeWire server as ready",
        || !driver.status().driver_ready,
    );
    assert!(driver.poll_config_change().is_none());
    let _session = start_private_services();
    wait_for(
        "driver failed to reconnect to the replacement PipeWire server",
        || driver.poll_config_change().is_some(),
    );
    assert!(driver.status().capture_active);
    require_tagged_playback(&mut driver);
    driver.shutdown();
}
