//! Linux system tray host using pure-Rust D-Bus StatusNotifierItem (`ksni`).
//!
//! Zero GTK / AppIndicator C library dependencies; works across KDE Plasma,
//! GNOME (AppIndicator extension), Sway/Waybar, Hyprland, and XFCE.

#![cfg(target_os = "linux")]

use crate::client::{DaemonClient, DaemonOverview};
use crate::icon::{ICON_SIZE, TrayStatusTone, render_argb32};
use crate::spawn_config_window;
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem, SubMenu};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

struct SotfLinuxTray {
    client: DaemonClient,
    overview: DaemonOverview,
    quit_flag: Arc<AtomicBool>,
}

impl SotfLinuxTray {
    fn tone(&self) -> TrayStatusTone {
        if !self.overview.connected {
            TrayStatusTone::Offline
        } else if !self.overview.driver_installed || !self.overview.is_playing() {
            TrayStatusTone::Warning
        } else {
            TrayStatusTone::Active
        }
    }
}

impl ksni::Tray for SotfLinuxTray {
    fn id(&self) -> String {
        "org.spinorama.sotf.systemwide".to_string()
    }

    fn title(&self) -> String {
        "SotF Systemwide".to_string()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: ICON_SIZE as i32,
            height: ICON_SIZE as i32,
            data: render_argb32(self.tone()),
        }]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "SotF Systemwide".to_string(),
            description: self.overview.tray_tooltip(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        spawn_config_window(self.client.endpoint());
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::new();

        items.push(MenuItem::Standard(StandardItem {
            label: self.overview.tray_tooltip(),
            enabled: false,
            ..Default::default()
        }));
        items.push(MenuItem::Separator);

        items.push(MenuItem::Standard(StandardItem {
            label: "Open Configuration Window...".to_string(),
            activate: Box::new(|this: &mut Self| {
                spawn_config_window(this.client.endpoint());
            }),
            ..Default::default()
        }));

        if self.overview.connected {
            let playing = self.overview.is_playing();
            items.push(MenuItem::Standard(StandardItem {
                label: if playing {
                    "Pause Processing".to_string()
                } else {
                    "Resume Processing".to_string()
                },
                activate: Box::new(move |this: &mut Self| {
                    let _ = if playing {
                        this.client.pause()
                    } else {
                        this.client.play()
                    };
                    this.overview = this.client.fetch_overview();
                }),
                ..Default::default()
            }));

            // Output device submenu
            let current_out = self.overview.current_output_device.clone();
            let output_submenu: Vec<MenuItem<Self>> = self
                .overview
                .output_devices
                .iter()
                .map(|dev| {
                    let name = dev.name.clone();
                    let checked = current_out
                        .as_deref()
                        .is_some_and(|cur| cur.eq_ignore_ascii_case(&name));
                    MenuItem::Checkmark(CheckmarkItem {
                        label: name.clone(),
                        checked,
                        activate: Box::new(move |this: &mut Self| {
                            let _ = this.client.set_output_device(&name);
                            this.overview = this.client.fetch_overview();
                        }),
                        ..Default::default()
                    })
                })
                .collect();
            if !output_submenu.is_empty() {
                items.push(MenuItem::SubMenu(SubMenu {
                    label: "Output Device".to_string(),
                    submenu: output_submenu,
                    ..Default::default()
                }));
            }

            // Capture source submenu
            let capture_submenu: Vec<MenuItem<Self>> = self
                .overview
                .capture_devices
                .iter()
                .map(|dev| {
                    let name = dev.name.clone();
                    let label = if dev.is_virtual_candidate {
                        format!("{name} [Virtual]")
                    } else {
                        name.clone()
                    };
                    MenuItem::Checkmark(CheckmarkItem {
                        label,
                        checked: dev.is_selected,
                        activate: Box::new(move |this: &mut Self| {
                            let _ = this.client.set_capture_device(Some(&name));
                            this.overview = this.client.fetch_overview();
                        }),
                        ..Default::default()
                    })
                })
                .collect();
            if !capture_submenu.is_empty() {
                items.push(MenuItem::SubMenu(SubMenu {
                    label: "Capture Source".to_string(),
                    submenu: capture_submenu,
                    ..Default::default()
                }));
            }

            // Volume presets
            let vol_items: Vec<MenuItem<Self>> = [
                ("Mute (0%)", 0.0_f32),
                ("25%", 0.25),
                ("50%", 0.50),
                ("75%", 0.75),
                ("100%", 1.00),
            ]
            .into_iter()
            .map(|(label, level)| {
                MenuItem::Standard(StandardItem {
                    label: label.to_string(),
                    activate: Box::new(move |this: &mut Self| {
                        let _ = this.client.set_volume(level);
                        this.overview = this.client.fetch_overview();
                    }),
                    ..Default::default()
                })
            })
            .collect();
            items.push(MenuItem::SubMenu(SubMenu {
                label: format!(
                    "Volume ({}%)",
                    (self.overview.volume * 100.0).round() as u32
                ),
                submenu: vol_items,
                ..Default::default()
            }));
        }

        items.push(MenuItem::Separator);
        items.push(MenuItem::Standard(StandardItem {
            label: "Quit Tray".to_string(),
            activate: Box::new(|this: &mut Self| {
                this.quit_flag.store(true, Ordering::Release);
            }),
            ..Default::default()
        }));
        items
    }
}

pub fn run_tray(endpoint: PathBuf) {
    let client = DaemonClient::new(endpoint);
    let initial = client.fetch_overview();
    let quit_flag = Arc::new(AtomicBool::new(false));
    let tray = SotfLinuxTray {
        client: client.clone(),
        overview: initial,
        quit_flag: Arc::clone(&quit_flag),
    };

    let handle = match tray.spawn() {
        Ok(handle) => handle,
        Err(err) => {
            log::warn!("StatusNotifierItem tray unavailable ({err}); opening GPUI window directly");
            crate::window::run_config_window(client.endpoint().to_path_buf());
            return;
        }
    };

    log::info!("SotF Systemwide Linux tray running");
    while !quit_flag.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_secs(2));
        let next = client.fetch_overview();
        handle.update(|tray| {
            tray.overview = next;
        });
    }
    handle.shutdown();
}
