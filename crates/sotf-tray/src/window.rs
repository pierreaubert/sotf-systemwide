//! GPUI configuration window for `sotf-tray` (Linux / Windows / macOS dev).

use crate::client::{DaemonClient, DaemonOverview};
use gpui::{
    App, AppContext, Bounds, Context, InteractiveElement, IntoElement, ParentElement, Point,
    Render, SharedString, Size, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, px, rgb,
};
use std::path::PathBuf;
use std::time::Duration;

const BG_WINDOW: u32 = 0x131720;
const BG_CARD: u32 = 0x1c2230;
const BG_ROW: u32 = 0x242c3d;
const BG_ROW_ACTIVE: u32 = 0x1f3a34;
const BORDER_SUBTLE: u32 = 0x2d3748;
const BORDER_ACCENT: u32 = 0x34d399;
const TEXT_PRIMARY: u32 = 0xf1f5f9;
const TEXT_MUTED: u32 = 0x94a3b8;
const ACCENT_GREEN: u32 = 0x34d399;
const ACCENT_AMBER: u32 = 0xfbbf24;
const ACCENT_RED: u32 = 0xf87171;
const ACCENT_BLUE: u32 = 0x60a5fa;

struct ConfigWindow {
    client: DaemonClient,
    overview: DaemonOverview,
    feedback: Option<String>,
    busy: bool,
}

impl ConfigWindow {
    fn new(client: DaemonClient, cx: &mut Context<Self>) -> Self {
        let initial = client.fetch_overview();
        let mut this = Self {
            client,
            overview: initial,
            feedback: None,
            busy: false,
        };
        this.start_polling(cx);
        this
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(1500))
                    .await;
                let poll_client = client.clone();
                let next = cx
                    .background_executor()
                    .spawn(async move { poll_client.fetch_overview() })
                    .await;
                let updated = this.update(cx, |view, cx| {
                    view.overview = next;
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn run_action(
        &mut self,
        cx: &mut Context<Self>,
        label: &'static str,
        action: impl FnOnce(&DaemonClient) -> Result<(), String> + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.feedback = Some(format!("{label}..."));
        cx.notify();

        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let outcome = action(&client);
                    let refreshed = client.fetch_overview();
                    (outcome, refreshed)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.busy = false;
                view.overview = result.1;
                view.feedback = match result.0 {
                    Ok(()) => Some(format!("{label}: OK")),
                    Err(err) => Some(format!("{label} failed: {err}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (badge_color, badge_label) = if !self.overview.connected {
            (ACCENT_RED, "Daemon Offline")
        } else if !self.overview.driver_installed {
            (ACCENT_AMBER, "Setup Needed")
        } else if self.overview.is_playing() {
            (ACCENT_GREEN, "Running")
        } else {
            (ACCENT_AMBER, self.overview.state.as_str())
        };

        let subtitle = if self.overview.connected {
            format!(
                "{} • {} Hz • {} ch • {} frames",
                self.overview.driver_name,
                self.overview.sample_rate,
                self.overview.channel_count,
                self.overview.buffer_frames
            )
        } else {
            self.overview
                .error
                .clone()
                .unwrap_or_else(|| "Unable to reach sotf-daemon".to_string())
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(14.0))
            .rounded(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h(px(10.0))
                                    .rounded(px(5.0))
                                    .bg(rgb(badge_color)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .child("SotF Systemwide"),
                            )
                            .child(
                                div()
                                    .px(px(8.0))
                                    .py(px(2.0))
                                    .rounded(px(6.0))
                                    .bg(rgb(BG_ROW))
                                    .text_xs()
                                    .text_color(rgb(badge_color))
                                    .child(SharedString::from(badge_label.to_string())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(self.action_button(
                                "btn-play-pause",
                                if self.overview.is_playing() {
                                    "Pause"
                                } else {
                                    "Play"
                                },
                                cx.listener(|this, _, _, cx| {
                                    if this.overview.is_playing() {
                                        this.run_action(cx, "Pause", |c| c.pause());
                                    } else {
                                        this.run_action(cx, "Play", |c| c.play());
                                    }
                                }),
                            ))
                            .child(self.action_button(
                                "btn-stop",
                                "Stop",
                                cx.listener(|this, _, _, cx| {
                                    this.run_action(cx, "Stop", |c| c.stop());
                                }),
                            ))
                            .child(self.action_button(
                                "btn-refresh",
                                "Refresh",
                                cx.listener(|this, _, _, cx| {
                                    this.run_action(cx, "Refresh", |_| Ok(()));
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(SharedString::from(subtitle)),
            )
    }

    fn render_setup_banner(&self) -> Option<impl IntoElement> {
        if !self.overview.connected || self.overview.driver_installed {
            return None;
        }
        #[cfg(target_os = "windows")]
        let guide = "Select a Virtual Audio Cable recording endpoint below (e.g. 'CABLE Output (VB-Audio Virtual Cable)'), set the matching virtual playback cable as Windows Default Output, and select your physical speakers under Output Device.";
        #[cfg(target_os = "linux")]
        let guide = "Select 'SotF Virtual' in your desktop Sound Settings as the system output, or choose an explicit PipeWire monitor source below.";
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let guide = "Select 'SotF Virtual Audio' in macOS Sound Output and pick your physical output device below.";

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(rgb(0x2b2416))
                .border_1()
                .border_color(rgb(ACCENT_AMBER))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(ACCENT_AMBER))
                        .child("Capture Setup Required"),
                )
                .child(div().text_xs().text_color(rgb(TEXT_PRIMARY)).child(guide)),
        )
    }

    fn render_volume(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pct = (self.overview.volume * 100.0).round() as u32;
        let fill_width = (self.overview.volume.clamp(0.0, 1.0) * 100.0).round();

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child("Master Output Volume"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(TEXT_PRIMARY))
                            .child(SharedString::from(format!("{pct}%"))),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .bg(rgb(BG_ROW))
                    .child(
                        div()
                            .h(px(8.0))
                            .rounded(px(4.0))
                            .bg(rgb(ACCENT_GREEN))
                            .w(gpui::relative(fill_width / 100.0)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(self.action_button(
                        "vol-mute",
                        "Mute",
                        cx.listener(|this, _, _, cx| {
                            this.run_action(cx, "Mute", |c| c.set_volume(0.0));
                        }),
                    ))
                    .child(self.action_button(
                        "vol-down",
                        "-10%",
                        cx.listener(|this, _, _, cx| {
                            let next = (this.overview.volume - 0.10).clamp(0.0, 1.0);
                            this.run_action(cx, "Volume", move |c| c.set_volume(next));
                        }),
                    ))
                    .child(self.action_button(
                        "vol-50",
                        "50%",
                        cx.listener(|this, _, _, cx| {
                            this.run_action(cx, "Volume 50%", |c| c.set_volume(0.50));
                        }),
                    ))
                    .child(self.action_button(
                        "vol-up",
                        "+10%",
                        cx.listener(|this, _, _, cx| {
                            let next = (this.overview.volume + 0.10).clamp(0.0, 1.0);
                            this.run_action(cx, "Volume", move |c| c.set_volume(next));
                        }),
                    ))
                    .child(self.action_button(
                        "vol-100",
                        "100%",
                        cx.listener(|this, _, _, cx| {
                            this.run_action(cx, "Volume 100%", |c| c.set_volume(1.0));
                        }),
                    )),
            )
    }

    fn render_output_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.overview.current_output_device.as_deref();
        let mut list = div().flex().flex_col().gap(px(4.0));

        if self.overview.output_devices.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("No output devices reported"),
            );
        } else {
            for (idx, dev) in self.overview.output_devices.iter().enumerate() {
                let is_active = active.is_some_and(|a| a.eq_ignore_ascii_case(&dev.name));
                let dev_name = dev.name.clone();
                let meta = match (dev.channels, dev.sample_rate) {
                    (Some(ch), Some(sr)) => format!("{ch}ch • {sr} Hz"),
                    (Some(ch), None) => format!("{ch}ch"),
                    _ => dev.class.clone(),
                };
                list = list.child(
                    div()
                        .id(("out-dev", idx))
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .bg(rgb(if is_active { BG_ROW_ACTIVE } else { BG_ROW }))
                        .border_1()
                        .border_color(rgb(if is_active {
                            BORDER_ACCENT
                        } else {
                            BORDER_SUBTLE
                        }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let target = dev_name.clone();
                            this.run_action(cx, "Switch Output", move |c| {
                                c.set_output_device(&target)
                            });
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(TEXT_PRIMARY))
                                .child(SharedString::from(dev.name.clone())),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(if is_active {
                                    ACCENT_GREEN
                                } else {
                                    TEXT_MUTED
                                }))
                                .child(SharedString::from(if is_active {
                                    format!("Active • {meta}")
                                } else {
                                    meta
                                })),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Physical Output Device"),
            )
            .child(list)
    }

    fn render_capture_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap(px(4.0));
        if self.overview.capture_devices.is_empty() {
            list = list.child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("No capture sources enumerated"),
            );
        } else {
            for (idx, dev) in self.overview.capture_devices.iter().enumerate() {
                let dev_name = dev.name.clone();
                let is_active = dev.is_selected;
                let badge = if is_active {
                    "Selected"
                } else if dev.is_virtual_candidate {
                    "Virtual Cable"
                } else {
                    dev.class.as_str()
                };
                list = list.child(
                    div()
                        .id(("cap-dev", idx))
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .bg(rgb(if is_active { BG_ROW_ACTIVE } else { BG_ROW }))
                        .border_1()
                        .border_color(rgb(if is_active {
                            BORDER_ACCENT
                        } else if dev.is_virtual_candidate {
                            ACCENT_BLUE
                        } else {
                            BORDER_SUBTLE
                        }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let target = dev_name.clone();
                            this.run_action(cx, "Switch Capture", move |c| {
                                c.set_capture_device(Some(&target))
                            });
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(TEXT_PRIMARY))
                                .child(SharedString::from(dev.name.clone())),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(if is_active {
                                    ACCENT_GREEN
                                } else if dev.is_virtual_candidate {
                                    ACCENT_BLUE
                                } else {
                                    TEXT_MUTED
                                }))
                                .child(SharedString::from(badge.to_string())),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child("System Capture Source (Virtual Cable / Monitor)"),
                    )
                    .child(self.action_button(
                        "cap-clear",
                        "Auto",
                        cx.listener(|this, _, _, cx| {
                            this.run_action(cx, "Reset Capture", |c| c.set_capture_device(None));
                        }),
                    )),
            )
            .child(list)
    }

    fn render_plugins_and_profiles(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut plugin_row = div().flex().flex_wrap().gap(px(6.0));
        if self.overview.plugins.is_empty() {
            plugin_row = plugin_row.child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Passthrough (no active DSP plugins)"),
            );
        } else {
            for plugin in &self.overview.plugins {
                plugin_row = plugin_row.child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(rgb(BG_ROW))
                        .text_xs()
                        .text_color(rgb(if plugin.bypassed {
                            TEXT_MUTED
                        } else {
                            ACCENT_GREEN
                        }))
                        .child(SharedString::from(if plugin.bypassed {
                            format!("{} (bypassed)", plugin.plugin_type)
                        } else {
                            plugin.plugin_type.clone()
                        })),
                );
            }
        }

        let mut profiles_row = div().flex().flex_wrap().gap(px(6.0));
        if let Some(current_out) = self.overview.current_output_device.clone() {
            for (idx, prof) in self.overview.profiles.iter().enumerate() {
                let dev = current_out.clone();
                let pid = prof.id.clone();
                profiles_row = profiles_row.child(
                    div()
                        .id(("profile-btn", idx))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(rgb(BG_ROW))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .cursor_pointer()
                        .text_xs()
                        .text_color(rgb(TEXT_PRIMARY))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let d = dev.clone();
                            let p = pid.clone();
                            this.run_action(cx, "Apply Profile", move |c| {
                                c.set_output_route(&d, &p)
                            });
                        }))
                        .child(SharedString::from(prof.name.clone())),
                );
            }
        }

        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Active DSP Chain"),
            )
            .child(plugin_row);

        if !self.overview.profiles.is_empty() {
            card = card
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(TEXT_MUTED))
                        .child("Output Profiles"),
                )
                .child(profiles_row);
        }
        card
    }

    fn action_button(
        &self,
        id: &'static str,
        label: &'static str,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        div()
            .id(id)
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .bg(rgb(BG_ROW))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .cursor_pointer()
            .text_xs()
            .text_color(rgb(TEXT_PRIMARY))
            .on_click(on_click)
            .child(label)
    }
}

impl Render for ConfigWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("sotf-tray-root")
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(16.0))
            .size_full()
            .bg(rgb(BG_WINDOW))
            .text_color(rgb(TEXT_PRIMARY))
            .overflow_y_scroll()
            .child(self.render_header(cx));

        if let Some(banner) = self.render_setup_banner() {
            root = root.child(banner);
        }

        root = root
            .child(self.render_volume(cx))
            .child(self.render_output_devices(cx))
            .child(self.render_capture_devices(cx))
            .child(self.render_plugins_and_profiles(cx));

        if let Some(msg) = &self.feedback {
            root = root.child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgb(BG_ROW))
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(SharedString::from(msg.clone())),
            );
        }

        root
    }
}

pub fn run_config_window(endpoint: PathBuf) {
    #[cfg(target_os = "macos")]
    let platform = std::rc::Rc::new(gpui_macos::MacPlatform::new(false));
    #[cfg(target_os = "linux")]
    let platform = gpui_linux::current_platform(false);
    #[cfg(target_os = "windows")]
    let platform = std::rc::Rc::new(match gpui_windows::WindowsPlatform::new(false) {
        Ok(p) => p,
        Err(err) => {
            log::error!("Failed to initialize GPUI Windows platform: {err}");
            return;
        }
    });

    gpui::Application::with_platform(platform).run(move |cx| {
        let client = DaemonClient::new(endpoint);
        let options = WindowOptions {
            app_id: Some("org.spinorama.sotf.tray".into()),
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::new(px(120.0), px(120.0)),
                size: Size {
                    width: px(540.0),
                    height: px(680.0),
                },
            })),
            titlebar: Some(TitlebarOptions {
                title: Some("SotF Systemwide".into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            app_owns_titlebar_drag: false,
            inactive_frame_interval: Some(Duration::from_micros(33_333)),
            display_id: None,
            is_minimizable: true,
            is_resizable: true,
            tabbing_identifier: None,
            window_decorations: None,
            window_min_size: Some(Size {
                width: px(420.0),
                height: px(480.0),
            }),
            icon: None,
        };

        let _ = cx.open_window(options, |_, cx| cx.new(|cx| ConfigWindow::new(client, cx)));
        cx.activate(true);
    });
}
