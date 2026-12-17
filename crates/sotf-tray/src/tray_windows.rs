//! Windows system tray host using native Win32 `Shell_NotifyIconW` (`tray-icon`).

#![cfg(target_os = "windows")]

use crate::client::{DaemonClient, DaemonOverview};
use crate::icon::{ICON_SIZE, TrayStatusTone, render_rgba};
use crate::spawn_config_window;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};

enum MenuAction {
    OpenWindow,
    TogglePlay(bool),
    SetVolume(f32),
    SetOutputDevice(String),
    SetCaptureDevice(String),
    Quit,
}

fn build_menu(overview: &DaemonOverview) -> (Menu, HashMap<String, MenuAction>) {
    let menu = Menu::new();
    let mut actions: HashMap<String, MenuAction> = HashMap::new();

    let status_item = MenuItem::new(overview.tray_tooltip(), false, None);
    let _ = menu.append(&status_item);
    let _ = menu.append(&PredefinedMenuItem::separator());

    let open_item = MenuItem::new("Open Configuration Window...", true, None);
    actions.insert(open_item.id().0.clone(), MenuAction::OpenWindow);
    let _ = menu.append(&open_item);

    if overview.connected {
        let playing = overview.is_playing();
        let toggle = MenuItem::new(
            if playing {
                "Pause Processing"
            } else {
                "Resume Processing"
            },
            true,
            None,
        );
        actions.insert(toggle.id().0.clone(), MenuAction::TogglePlay(playing));
        let _ = menu.append(&toggle);

        if !overview.output_devices.is_empty() {
            let sub = Submenu::new("Output Device", true);
            for dev in &overview.output_devices {
                let checked = overview
                    .current_output_device
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&dev.name));
                let item = CheckMenuItem::new(&dev.name, true, checked, None);
                actions.insert(
                    item.id().0.clone(),
                    MenuAction::SetOutputDevice(dev.name.clone()),
                );
                let _ = sub.append(&item);
            }
            let _ = menu.append(&sub);
        }

        if !overview.capture_devices.is_empty() {
            let sub = Submenu::new("Capture Source (Virtual Cable)", true);
            for dev in &overview.capture_devices {
                let label = if dev.is_virtual_candidate {
                    format!("{} [Virtual]", dev.name)
                } else {
                    dev.name.clone()
                };
                let item = CheckMenuItem::new(&label, true, dev.is_selected, None);
                actions.insert(
                    item.id().0.clone(),
                    MenuAction::SetCaptureDevice(dev.name.clone()),
                );
                let _ = sub.append(&item);
            }
            let _ = menu.append(&sub);
        }

        let vol_sub = Submenu::new(
            format!("Volume ({}%)", (overview.volume * 100.0).round() as u32),
            true,
        );
        for (label, level) in [
            ("Mute (0%)", 0.0_f32),
            ("25%", 0.25),
            ("50%", 0.50),
            ("75%", 0.75),
            ("100%", 1.00),
        ] {
            let item = MenuItem::new(label, true, None);
            actions.insert(item.id().0.clone(), MenuAction::SetVolume(level));
            let _ = vol_sub.append(&item);
        }
        let _ = menu.append(&vol_sub);
    }

    let _ = menu.append(&PredefinedMenuItem::separator());
    let quit_item = MenuItem::new("Quit Tray", true, None);
    actions.insert(quit_item.id().0.clone(), MenuAction::Quit);
    let _ = menu.append(&quit_item);

    (menu, actions)
}

fn tone_for(overview: &DaemonOverview) -> TrayStatusTone {
    if !overview.connected {
        TrayStatusTone::Offline
    } else if !overview.driver_installed || !overview.is_playing() {
        TrayStatusTone::Warning
    } else {
        TrayStatusTone::Active
    }
}

fn build_icon(tone: TrayStatusTone) -> Icon {
    Icon::from_rgba(render_rgba(tone), ICON_SIZE, ICON_SIZE).expect("valid 32x32 tray RGBA icon")
}

pub fn run_tray(endpoint: PathBuf) {
    let client = DaemonClient::new(endpoint);
    let mut overview = client.fetch_overview();
    let (menu, mut actions) = build_menu(&overview);
    let mut current_tone = tone_for(&overview);

    let tray = match TrayIconBuilder::new()
        .with_tooltip(overview.tray_tooltip())
        .with_icon(build_icon(current_tone))
        .with_menu(Box::new(menu))
        .build()
    {
        Ok(tray) => tray,
        Err(err) => {
            log::warn!("Win32 tray icon unavailable ({err}); opening GPUI window directly");
            crate::window::run_config_window(client.endpoint().to_path_buf());
            return;
        }
    };

    let mut last_poll = Instant::now();
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if let Ok(TrayIconEvent::Click {
            button: MouseButton::Left,
            ..
        }) = TrayIconEvent::receiver().try_recv()
        {
            spawn_config_window(client.endpoint());
        }

        let mut needs_refresh = false;
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if let Some(action) = actions.get(&event.id.0) {
                match action {
                    MenuAction::OpenWindow => spawn_config_window(client.endpoint()),
                    MenuAction::TogglePlay(playing) => {
                        let _ = if *playing {
                            client.pause()
                        } else {
                            client.play()
                        };
                        needs_refresh = true;
                    }
                    MenuAction::SetVolume(v) => {
                        let _ = client.set_volume(*v);
                        needs_refresh = true;
                    }
                    MenuAction::SetOutputDevice(dev) => {
                        let _ = client.set_output_device(dev);
                        needs_refresh = true;
                    }
                    MenuAction::SetCaptureDevice(dev) => {
                        let _ = client.set_capture_device(Some(dev));
                        needs_refresh = true;
                    }
                    MenuAction::Quit => return,
                }
            }
        }

        if needs_refresh || last_poll.elapsed() >= Duration::from_secs(2) {
            last_poll = Instant::now();
            let next = client.fetch_overview();
            if next != overview {
                overview = next;
                let (next_menu, next_actions) = build_menu(&overview);
                actions = next_actions;
                tray.set_menu(Some(Box::new(next_menu)));
                let _ = tray.set_tooltip(Some(overview.tray_tooltip()));
                let next_tone = tone_for(&overview);
                if next_tone != current_tone {
                    current_tone = next_tone;
                    let _ = tray.set_icon(Some(build_icon(current_tone)));
                }
            }
        }

        std::thread::sleep(Duration::from_millis(50));
    }
}
