mod theme;
mod tray;

use gpui::{
    div, prelude::*, px, relative, size, App, Bounds, Context, ElementId, FontWeight, QuitMode,
    SharedString, Window, WindowBounds, WindowOptions,
};
use safi_audio::{
    enumerate_devices, AudioEngine, DeviceInventory, MicTestRecorder, RecorderStatus,
};
use safi_core::{
    builtin_presets, delete_custom_preset, generate_unique_preset_id, load_custom_presets,
    AccentTheme, AppSettings, AtomicParams, AtomicTelemetry, DenoiserModel, DspConfig, LatencyMode,
    Preset, TelemetrySnapshot, TARGET_SAMPLE_RATE,
};
use std::sync::Arc;
use std::time::Duration;
use theme::{db_to_meter, Theme};
use tray::{SafiTray, TrayAction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Rack,
    Devices,
    Presets,
    Settings,
    Engine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
struct StatusNotice {
    kind: NoticeKind,
    text: String,
}

struct SafiApp {
    tab: ActiveTab,
    settings: AppSettings,
    theme: Theme,
    params: Arc<AtomicParams>,
    telemetry: Arc<AtomicTelemetry>,
    recorder: Arc<MicTestRecorder>,
    engine: AudioEngine,
    tray: Option<SafiTray>,
    snap: TelemetrySnapshot,
    rec_status: RecorderStatus,
    factory_presets: Vec<Preset>,
    custom_presets: Vec<Preset>,
    devices: DeviceInventory,
    notice: StatusNotice,
    show_notice: bool,
    apo_installed: bool,
}

/// Real check against the official Windows AudioEngine APO registration key.
fn is_apo_registered() -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Classes\AudioEngine\AudioProcessingObjects\{8B7E4E5A-9C12-4A4E-B71D-5AF1A0D10001}",
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

impl SafiApp {
    fn new(cx: &mut Context<Self>) -> Self {
        let (mut settings, load_warnings) = AppSettings::load_with_warnings();
        let theme = Theme::from_accent(settings.accent_theme);
        let params = Arc::new(AtomicParams::from_config(&settings.dsp_config));
        let telemetry = Arc::new(AtomicTelemetry::new());
        let recorder = Arc::new(MicTestRecorder::new(TARGET_SAMPLE_RATE));
        let mut engine = AudioEngine::new(
            Arc::clone(&params),
            Arc::clone(&telemetry),
            Arc::clone(&recorder),
        );

        let factory_presets = builtin_presets();
        let custom_presets = load_custom_presets();
        let devices = enumerate_devices();

        if settings.selected_input.is_none() {
            settings.selected_input = devices
                .inputs
                .iter()
                .find(|d| d.is_default)
                .or_else(|| devices.inputs.first())
                .map(|d| d.name.clone());
        }
        if settings.selected_output.is_none() {
            settings.selected_output = devices
                .outputs
                .iter()
                .find(|d| d.is_default)
                .or_else(|| devices.outputs.first())
                .map(|d| d.name.clone());
        }

        let notice = if let Some(first_warn) = load_warnings.first() {
            StatusNotice {
                kind: NoticeKind::Warn,
                text: first_warn.clone(),
            }
        } else if settings.auto_start_engine {
            match engine.start(
                settings.selected_input.as_deref(),
                settings.selected_output.as_deref(),
                settings.monitor_enabled,
                settings.latency_mode,
            ) {
                Ok(()) => StatusNotice {
                    kind: NoticeKind::Info,
                    text: format!(
                        "Live @ {} Hz ({}) · APO Sync Active",
                        engine.active_sample_rate(),
                        settings.latency_mode.label()
                    ),
                },
                Err(err) => StatusNotice {
                    kind: NoticeKind::Error,
                    text: format!("Auto-start failed: {err}"),
                },
            }
        } else {
            StatusNotice {
                kind: NoticeKind::Info,
                text: "Engine idle — ready to process".into(),
            }
        };

        let tray = match SafiTray::new() {
            Ok(t) => Some(t),
            Err(err) => {
                tracing::warn!("Tray icon unavailable: {err}");
                None
            }
        };

        // Smooth 30 Hz telemetry + system tray event loop (lock-free, zero allocations in audio path).
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(33))
                .await;
            let keep_going = this
                .update(cx, |app, cx| {
                    app.snap = app.telemetry.snapshot();
                    app.rec_status = app.recorder.status();

                    if let Some(actions) = app.tray.as_ref().map(|t| t.poll_actions()) {
                        for action in actions {
                            match action {
                                TrayAction::ShowWindow => cx.activate(true),
                                TrayAction::ToggleMute => {
                                    app.settings.dsp_config.muted = !app.settings.dsp_config.muted;
                                    app.params.set_muted(app.settings.dsp_config.muted);
                                    app.persist_settings();
                                }
                                TrayAction::ToggleMonitor => {
                                    app.settings.monitor_enabled = !app.settings.monitor_enabled;
                                    app.persist_settings();
                                    app.restart_if_running();
                                }
                                TrayAction::ToggleEngine => app.toggle_engine(cx),
                                TrayAction::Quit => {
                                    app.engine.stop();
                                    cx.quit();
                                }
                            }
                        }
                    }

                    cx.notify();
                })
                .is_ok();
            if !keep_going {
                break;
            }
        })
        .detach();

        Self {
            tab: ActiveTab::Rack,
            settings,
            theme,
            params,
            telemetry,
            recorder,
            engine,
            tray,
            snap: TelemetrySnapshot::default(),
            rec_status: RecorderStatus::default(),
            factory_presets,
            custom_presets,
            devices,
            show_notice: notice.kind != NoticeKind::Info,
            notice,
            apo_installed: is_apo_registered(),
        }
    }

    fn set_notice(&mut self, kind: NoticeKind, text: impl Into<String>) {
        self.notice = StatusNotice {
            kind,
            text: text.into(),
        };
        self.show_notice = kind != NoticeKind::Info;
    }

    fn persist_settings(&mut self) {
        if let Err(err) = self.settings.save() {
            self.set_notice(NoticeKind::Error, format!("Failed to save settings: {err}"));
        }
    }

    fn apply_dsp_config(&mut self, cfg: DspConfig) {
        self.settings.dsp_config = cfg;
        self.params.apply_config(&self.settings.dsp_config);
        self.persist_settings();
    }

    fn set_accent(&mut self, accent: AccentTheme) {
        self.settings.accent_theme = accent;
        self.theme = Theme::from_accent(accent);
        self.persist_settings();
        self.set_notice(NoticeKind::Info, "Theme updated & synced");
    }

    fn selected_input_sr(&self) -> Option<u32> {
        let target = self.settings.selected_input.as_deref()?;
        self.devices
            .inputs
            .iter()
            .find(|d| d.name == target)
            .map(|d| d.sample_rate)
    }

    fn toggle_engine(&mut self, cx: &mut Context<Self>) {
        if self.engine.is_running() {
            self.engine.stop();
            self.set_notice(NoticeKind::Info, "Engine stopped");
        } else {
            match self.engine.start(
                self.settings.selected_input.as_deref(),
                self.settings.selected_output.as_deref(),
                self.settings.monitor_enabled,
                self.settings.latency_mode,
            ) {
                Ok(()) => {
                    let sr = self.engine.active_sample_rate();
                    self.set_notice(
                        NoticeKind::Info,
                        format!(
                            "Live (hw {sr} Hz → DSP 48 kHz · {})",
                            self.settings.latency_mode.label()
                        ),
                    );
                }
                Err(err) => {
                    self.set_notice(NoticeKind::Error, format!("Audio error: {err}"));
                }
            }
        }
        cx.notify();
    }

    fn restart_if_running(&mut self) {
        if self.engine.is_running() {
            if let Err(err) = self.engine.start(
                self.settings.selected_input.as_deref(),
                self.settings.selected_output.as_deref(),
                self.settings.monitor_enabled,
                self.settings.latency_mode,
            ) {
                self.set_notice(NoticeKind::Error, format!("Restart error: {err}"));
            }
        }
    }

    fn start_mic_test_rec(&mut self) {
        if !self.engine.is_running() {
            if let Err(err) = self.engine.start(
                self.settings.selected_input.as_deref(),
                self.settings.selected_output.as_deref(),
                self.settings.monitor_enabled,
                self.settings.latency_mode,
            ) {
                self.set_notice(NoticeKind::Error, format!("Mic start failed: {err}"));
                return;
            }
        }
        self.engine.stop_playback();
        if !self.recorder.start_recording() {
            self.set_notice(NoticeKind::Error, "Failed to reset mic test recorder");
            return;
        }
        self.rec_status = self.recorder.status();
        self.set_notice(
            NoticeKind::Info,
            "Recording DRY + WET test take (max 15s)...",
        );
    }

    fn stop_mic_test(&mut self) {
        self.recorder.stop_recording();
        self.engine.stop_playback();
        self.rec_status = self.recorder.status();
        if self.rec_status.has_recording {
            self.set_notice(
                NoticeKind::Info,
                format!(
                    "Test ready ({:.1}s) — compare WET vs RAW",
                    self.rec_status.recorded_secs
                ),
            );
        } else {
            self.set_notice(NoticeKind::Info, "Mic test stopped");
        }
    }

    fn play_mic_test(&mut self, wet: bool) {
        match self
            .engine
            .play_test_take(self.settings.selected_output.as_deref(), wet)
        {
            Ok(()) => {
                self.rec_status = self.recorder.status();
                self.set_notice(
                    NoticeKind::Info,
                    if wet {
                        "Playing PROCESSED (WET) take..."
                    } else {
                        "Playing RAW (DRY) take..."
                    },
                );
            }
            Err(err) => self.set_notice(NoticeKind::Warn, format!("{err}")),
        }
    }

    fn save_mic_test_wavs(&mut self) {
        let dir = AppSettings::config_dir();
        let wet_path = dir.join("mic_test_wet.wav");
        let dry_path = dir.join("mic_test_dry.wav");
        match (
            self.recorder.export_wav(&wet_path, true),
            self.recorder.export_wav(&dry_path, false),
        ) {
            (Ok(()), Ok(())) => {
                self.set_notice(NoticeKind::Info, format!("Saved WAVs to {}", dir.display()));
            }
            _ => {
                self.set_notice(
                    NoticeKind::Warn,
                    "Record a mic test first before saving WAV",
                );
            }
        }
    }

    fn save_custom_preset(&mut self) {
        let idx = self.custom_presets.len() + 1;
        let id = generate_unique_preset_id();
        let name = format!("Custom Tone #{idx}");
        let preset = Preset {
            id: id.clone(),
            name: name.clone(),
            description: "User-saved studio DSP snapshot (auto-synced to APO).".into(),
            config: self.settings.dsp_config.clone(),
        };
        let path = AppSettings::presets_dir().join(format!("{id}.toml"));
        match preset.save_to_file(&path) {
            Ok(()) => {
                self.custom_presets = load_custom_presets();
                self.settings.active_preset_id = id;
                self.persist_settings();
                self.set_notice(NoticeKind::Info, format!("Saved {name}"));
            }
            Err(err) => self.set_notice(NoticeKind::Error, format!("Preset save failed: {err}")),
        }
    }

    fn pill_switch(
        &self,
        id: impl Into<ElementId>,
        on: bool,
        on_label: &'static str,
        off_label: &'static str,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        div()
            .id(id.into())
            .px(px(10.0))
            .py(px(4.0))
            .rounded(px(999.0))
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .bg(if on { t.accent_dim } else { t.control_bg })
            .border_1()
            .border_color(if on { t.accent } else { t.border })
            .text_color(if on { t.accent } else { t.text_secondary })
            .hover(|s| s.border_color(t.accent))
            .on_click(cx.listener(move |app, _, _, cx| {
                on_toggle(app, cx);
                app.persist_settings();
                cx.notify();
            }))
            .child(if on { on_label } else { off_label })
    }

    fn meter_bar(
        &self,
        label: &str,
        value_0_1: f32,
        readout: String,
        bar_color: gpui::Rgba,
        tall: bool,
    ) -> impl IntoElement {
        let t = self.theme;
        let h = if tall && !self.settings.compact_meters {
            px(10.0)
        } else {
            px(6.0)
        };
        let frac = value_0_1.clamp(0.0, 1.0);
        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(readout),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(h)
                    .rounded(px(999.0))
                    .bg(t.track_bg)
                    .border_1()
                    .border_color(t.border_soft)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(frac))
                            .rounded(px(999.0))
                            .bg(bar_color),
                    ),
            )
    }

    fn param_fader(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        value_text: String,
        norm_0_1: f32,
        on_dec: impl Fn(&mut Self) + 'static,
        on_inc: impl Fn(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let id = id.into();
        let dec_id: ElementId = format!("{id}-dec").into();
        let inc_id: ElementId = format!("{id}-inc").into();
        let frac = norm_0_1.clamp(0.0, 1.0);
        let filled_segs = (frac * 16.0).round() as usize;

        let mut seg_track = div()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(2.0))
            .h(px(14.0));
        for i in 0..16 {
            let active = i < filled_segs;
            seg_track = seg_track.child(
                div()
                    .flex_1()
                    .h(if active { px(8.0) } else { px(5.0) })
                    .rounded(px(2.0))
                    .bg(if active { t.accent } else { t.control_bg }),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .w_full()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child(value_text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .w_full()
                    .child(
                        div()
                            .id(dec_id)
                            .w(px(26.0))
                            .h(px(24.0))
                            .rounded(px(6.0))
                            .bg(t.control_bg)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(t.text_primary)
                            .cursor_pointer()
                            .hover(|s| s.border_color(t.accent))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                on_dec(app);
                                app.persist_settings();
                                cx.notify();
                            }))
                            .child("−"),
                    )
                    .child(seg_track)
                    .child(
                        div()
                            .id(inc_id)
                            .w(px(26.0))
                            .h(px(24.0))
                            .rounded(px(6.0))
                            .bg(t.control_bg)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(t.text_primary)
                            .cursor_pointer()
                            .hover(|s| s.border_color(t.accent))
                            .on_click(cx.listener(move |app, _, _, cx| {
                                on_inc(app);
                                app.persist_settings();
                                cx.notify();
                            }))
                            .child("+"),
                    ),
            )
    }

    fn render_sidebar(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let running = self.engine.is_running();
        let sb_w = if compact { px(180.0) } else { px(220.0) };

        let nav_item = |id: &'static str,
                        glyph: &'static str,
                        label: &'static str,
                        target: ActiveTab,
                        cx: &mut Context<Self>| {
            let active = self.tab == target;
            div()
                .id(id)
                .w_full()
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .bg(if active {
                    t.card_elevated
                } else {
                    t.sidebar_bg
                })
                .border_1()
                .border_color(if active { t.border } else { t.sidebar_bg })
                .text_sm()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    t.text_primary
                } else {
                    t.text_secondary
                })
                .hover(|s| s.bg(t.card_bg).text_color(t.text_primary))
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.tab = target;
                    if target == ActiveTab::Devices {
                        app.devices = enumerate_devices();
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(18.0))
                        .text_xs()
                        .text_color(if active { t.accent } else { t.text_muted })
                        .child(glyph),
                )
                .child(label)
        };

        div()
            .w(sb_w)
            .flex_shrink_0()
            .h_full()
            .bg(t.sidebar_bg)
            .border_r_1()
            .border_color(t.border_soft)
            .p(px(14.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(20.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .w(px(30.0))
                                            .h(px(30.0))
                                            .rounded(px(8.0))
                                            .bg(t.accent_dim)
                                            .border_1()
                                            .border_color(t.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(t.accent)
                                            .child("S"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(t.text_primary)
                                                    .child("SAFI"),
                                            )
                                            .child(div().text_xs().text_color(t.text_muted).child(
                                                concat!("صافي · v", env!("CARGO_PKG_VERSION")),
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .px(px(12.0))
                                    .pb(px(4.0))
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .child("STUDIO"),
                            )
                            .child(nav_item("nav-rack", "◉", "Rack", ActiveTab::Rack, cx))
                            .child(nav_item(
                                "nav-devices",
                                "⇄",
                                "Routing",
                                ActiveTab::Devices,
                                cx,
                            ))
                            .child(nav_item(
                                "nav-presets",
                                "◈",
                                "Presets",
                                ActiveTab::Presets,
                                cx,
                            ))
                            .child(
                                div()
                                    .px(px(12.0))
                                    .pt(px(12.0))
                                    .pb(px(4.0))
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .child("SYSTEM"),
                            )
                            .child(nav_item(
                                "nav-settings",
                                "⚙",
                                "Settings",
                                ActiveTab::Settings,
                                cx,
                            ))
                            .child(nav_item("nav-engine", "▣", "Engine", ActiveTab::Engine, cx)),
                    ),
            )
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(if running { t.accent_dim } else { t.border_soft })
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if running { t.accent } else { t.text_secondary })
                                    .child(if running { "● LIVE" } else { "○ IDLE" }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .child(format!("{} kHz", TARGET_SAMPLE_RATE / 1000)),
                            ),
                    )
                    .child(self.meter_bar(
                        "Mic",
                        db_to_meter(self.snap.input_peak_db),
                        format!("{:.0} dB", self.snap.input_peak_db),
                        if self.snap.input_peak_db > -2.0 {
                            t.red
                        } else {
                            t.accent
                        },
                        false,
                    ))
                    .child(
                        div()
                            .id("sidebar-engine-btn")
                            .w_full()
                            .h(px(32.0))
                            .rounded(px(7.0))
                            .bg(if running { t.red } else { t.accent })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent_text)
                            .cursor_pointer()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.toggle_engine(cx);
                            }))
                            .child(if running { "STOP" } else { "START" }),
                    ),
            )
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let bypassed = self.settings.dsp_config.master_bypass;
        let muted = self.settings.dsp_config.muted;
        let title = match self.tab {
            ActiveTab::Rack => "Studio Rack",
            ActiveTab::Devices => "Audio Routing",
            ActiveTab::Presets => "Presets Library",
            ActiveTab::Settings => "Settings",
            ActiveTab::Engine => "Engine & APO",
        };

        div()
            .h(px(56.0))
            .flex_shrink_0()
            .w_full()
            .px(px(20.0))
            .border_b_1()
            .border_color(t.border_soft)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(999.0))
                            .bg(if self.apo_installed {
                                t.accent_dim
                            } else {
                                t.control_bg
                            })
                            .border_1()
                            .border_color(if self.apo_installed {
                                t.accent
                            } else {
                                t.border
                            })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if self.apo_installed {
                                t.accent
                            } else {
                                t.text_muted
                            })
                            .child(if self.apo_installed {
                                "● APO SYNC"
                            } else {
                                "○ APO OFF"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("top-mute")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if muted { t.red_dim } else { t.card_bg })
                            .border_1()
                            .border_color(if muted { t.red } else { t.border })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if muted { t.red } else { t.text_secondary })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.settings.dsp_config.muted = !app.settings.dsp_config.muted;
                                app.params.set_muted(app.settings.dsp_config.muted);
                                app.persist_settings();
                                cx.notify();
                            }))
                            .child(if muted { "MUTED" } else { "MUTE" }),
                    )
                    .child(
                        div()
                            .id("top-ab")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if bypassed { t.amber } else { t.card_bg })
                            .border_1()
                            .border_color(if bypassed { t.amber } else { t.border })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if bypassed {
                                t.accent_text
                            } else {
                                t.text_secondary
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.settings.dsp_config.master_bypass =
                                    !app.settings.dsp_config.master_bypass;
                                app.params
                                    .set_master_bypass(app.settings.dsp_config.master_bypass);
                                app.persist_settings();
                                cx.notify();
                            }))
                            .child(if bypassed { "A/B: DRY" } else { "A/B: WET" }),
                    )
                    .child(
                        div()
                            .id("top-monitor")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if self.settings.monitor_enabled {
                                t.accent_dim
                            } else {
                                t.card_bg
                            })
                            .border_1()
                            .border_color(if self.settings.monitor_enabled {
                                t.accent
                            } else {
                                t.border
                            })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if self.settings.monitor_enabled {
                                t.accent
                            } else {
                                t.text_secondary
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.settings.monitor_enabled = !app.settings.monitor_enabled;
                                app.persist_settings();
                                app.restart_if_running();
                                cx.notify();
                            }))
                            .child(if self.settings.monitor_enabled {
                                "MON ON"
                            } else {
                                "MON OFF"
                            }),
                    ),
            )
    }

    fn render_notice_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let (bg, border, fg) = match self.notice.kind {
            NoticeKind::Info => (t.card_bg, t.border, t.text_secondary),
            NoticeKind::Warn => (t.card_elevated, t.amber, t.amber),
            NoticeKind::Error => (t.red_dim, t.red, t.red),
        };
        div()
            .w_full()
            .px(px(14.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(fg)
                    .child(self.notice.text.clone()),
            )
            .child(
                div()
                    .id("dismiss-notice")
                    .px(px(6.0))
                    .text_xs()
                    .text_color(t.text_muted)
                    .cursor_pointer()
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.show_notice = false;
                        cx.notify();
                    }))
                    .child("×"),
            )
    }

    fn module_card(
        &self,
        index: &'static str,
        title: &'static str,
        subtitle: &'static str,
        toggle_id: &'static str,
        enabled: bool,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let t = self.theme;
        div()
            .flex_1()
            .min_w(px(230.0))
            .p(px(16.0))
            .rounded(px(12.0))
            .bg(t.card_bg)
            .border_1()
            .border_color(if enabled { t.border } else { t.border_soft })
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .pb(px(10.0))
                    .border_b_1()
                    .border_color(t.border_soft)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(if enabled {
                                                t.accent
                                            } else {
                                                t.text_muted
                                            })
                                            .child(index),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if enabled {
                                                t.text_primary
                                            } else {
                                                t.text_secondary
                                            })
                                            .child(title),
                                    ),
                            )
                            .child(div().text_xs().text_color(t.text_muted).child(subtitle)),
                    )
                    .child(self.pill_switch(toggle_id, enabled, "ON", "OFF", on_toggle, cx)),
            )
    }

    fn render_rack(&self, wide_3col: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let cfg = self.settings.dsp_config.clone();
        let snap = self.snap;
        let rec = self.rec_status;

        // Live 32-bar responsive waveform visualizer
        let mut wave_strip = div()
            .flex_1()
            .min_w(px(150.0))
            .h(px(36.0))
            .px(px(6.0))
            .rounded(px(8.0))
            .bg(t.track_bg)
            .border_1()
            .border_color(t.border_soft)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(2.0));
        for &bar in &snap.waveform {
            let h_frac = bar.max(0.08).min(1.0);
            wave_strip = wave_strip.child(div().flex_1().h(relative(h_frac)).rounded(px(2.0)).bg(
                if bar > 0.85 {
                    t.red
                } else if bar > 0.15 {
                    t.accent
                } else {
                    t.control_bg
                },
            ));
        }

        let hero_strip = div()
            .w_full()
            .p(px(16.0))
            .rounded(px(12.0))
            .bg(t.card_bg)
            .border_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .gap(px(16.0))
            .child(div().flex_1().child(self.meter_bar(
                "INPUT",
                db_to_meter(snap.input_peak_db),
                format!("{:.1} dB", snap.input_peak_db),
                if snap.input_peak_db > -2.0 {
                    t.red
                } else {
                    t.accent
                },
                true,
            )))
            .child(wave_strip)
            .child(div().flex_1().child(self.meter_bar(
                "OUTPUT",
                db_to_meter(snap.output_peak_db),
                format!("{:.1} dB", snap.output_peak_db),
                if snap.clipping { t.red } else { t.accent },
                true,
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(t.track_bg)
                            .border_1()
                            .border_color(t.border_soft)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(div().text_xs().text_color(t.text_muted).child("NR"))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.amber)
                                    .child(format!("{:.1}", snap.denoise_reduction_db)),
                            ),
                    )
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(t.track_bg)
                            .border_1()
                            .border_color(t.border_soft)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(div().text_xs().text_color(t.text_muted).child("VAD"))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.accent)
                                    .child(format!("{:.0}%", snap.vad_probability * 100.0)),
                            ),
                    )
                    .child(
                        div()
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(t.track_bg)
                            .border_1()
                            .border_color(t.border_soft)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(div().text_xs().text_color(t.text_muted).child("DSP"))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.text_primary)
                                    .child(format!("{:.1}%", snap.cpu_load_pct)),
                            ),
                    ),
            );

        let mic_test_strip = div()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .rounded(px(12.0))
            .bg(t.card_bg)
            .border_1()
            .border_color(if rec.is_recording {
                t.red
            } else if rec.is_playing {
                t.accent
            } else {
                t.border
            })
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .w(px(210.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if rec.is_recording {
                                        t.red
                                    } else {
                                        t.text_primary
                                    })
                                    .child(if rec.is_recording {
                                        "● RECORDING"
                                    } else if rec.is_playing {
                                        if rec.playing_wet {
                                            "▶ PLAYING WET"
                                        } else {
                                            "▶ PLAYING RAW"
                                        }
                                    } else {
                                        "MIC TEST (A/B)"
                                    }),
                            )
                            .child(div().text_xs().text_color(t.text_secondary).child(
                                if rec.dropped_frames > 0 {
                                    format!(
                                        "{:.1} / 15s · {} drop",
                                        rec.recorded_secs, rec.dropped_frames
                                    )
                                } else {
                                    format!("{:.1} / 15s", rec.recorded_secs)
                                },
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded(px(999.0))
                            .bg(t.track_bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(rec.progress_0_1))
                                    .rounded(px(999.0))
                                    .bg(if rec.is_recording { t.red } else { t.accent }),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("mictest-rec")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .bg(if rec.is_recording { t.red } else { t.red_dim })
                            .border_1()
                            .border_color(t.red)
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if rec.is_recording {
                                t.text_primary
                            } else {
                                t.red
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.start_mic_test_rec();
                                cx.notify();
                            }))
                            .child("● REC"),
                    )
                    .child(
                        div()
                            .id("mictest-stop")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .bg(t.control_bg)
                            .border_1()
                            .border_color(t.border)
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.stop_mic_test();
                                cx.notify();
                            }))
                            .child("■ STOP"),
                    )
                    .child(
                        div()
                            .id("mictest-play-wet")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .bg(if rec.has_recording {
                                t.accent
                            } else {
                                t.control_bg
                            })
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if rec.has_recording {
                                t.accent_text
                            } else {
                                t.text_muted
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.play_mic_test(true);
                                cx.notify();
                            }))
                            .child("▶ WET"),
                    )
                    .child(
                        div()
                            .id("mictest-play-raw")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .bg(t.control_bg)
                            .border_1()
                            .border_color(if rec.has_recording { t.amber } else { t.border })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if rec.has_recording {
                                t.amber
                            } else {
                                t.text_muted
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.play_mic_test(false);
                                cx.notify();
                            }))
                            .child("▶ RAW"),
                    )
                    .child(
                        div()
                            .id("mictest-live-hear")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .bg(if self.settings.monitor_enabled {
                                t.accent_dim
                            } else {
                                t.control_bg
                            })
                            .border_1()
                            .border_color(if self.settings.monitor_enabled {
                                t.accent
                            } else {
                                t.border
                            })
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if self.settings.monitor_enabled {
                                t.accent
                            } else {
                                t.text_secondary
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.settings.monitor_enabled = !app.settings.monitor_enabled;
                                app.persist_settings();
                                app.restart_if_running();
                                cx.notify();
                            }))
                            .child(if self.settings.monitor_enabled {
                                "● LIVE HEAR"
                            } else {
                                "○ LIVE HEAR"
                            }),
                    )
                    .child(
                        div()
                            .id("mictest-save-wav")
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .cursor_pointer()
                            .bg(t.control_bg)
                            .border_1()
                            .border_color(t.border)
                            .text_xs()
                            .text_color(t.text_secondary)
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.save_mic_test_wavs();
                                cx.notify();
                            }))
                            .child("↓ WAV"),
                    ),
            );

        let eq_bar = |label: &'static str, db: f32| {
            let norm = ((db + 12.0) / 24.0).clamp(0.05, 1.0);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(3.0))
                .child(
                    div()
                        .w_full()
                        .h(px(36.0))
                        .rounded(px(4.0))
                        .bg(t.track_bg)
                        .border_1()
                        .border_color(t.border_soft)
                        .flex()
                        .items_end()
                        .p(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .h(relative(norm))
                                .rounded(px(2.0))
                                .bg(if db >= 0.0 { t.accent } else { t.amber }),
                        ),
                )
                .child(div().text_xs().text_color(t.text_muted).child(label))
        };

        let c_input = self
            .module_card(
                "01",
                "Input & Trim",
                "Microphone preamp & output trim",
                "mod-in",
                !cfg.muted,
                |app, _| {
                    app.settings.dsp_config.muted = !app.settings.dsp_config.muted;
                    app.params.set_muted(app.settings.dsp_config.muted);
                },
                cx,
            )
            .child(self.param_fader(
                "in-gain",
                "Input Gain",
                format!("{:+.1} dB", cfg.input_gain_db),
                (cfg.input_gain_db + 24.0) / 48.0,
                |app| {
                    app.settings.dsp_config.input_gain_db =
                        (app.settings.dsp_config.input_gain_db - 0.5).max(-24.0);
                    app.params
                        .set_input_gain_db(app.settings.dsp_config.input_gain_db);
                },
                |app| {
                    app.settings.dsp_config.input_gain_db =
                        (app.settings.dsp_config.input_gain_db + 0.5).min(24.0);
                    app.params
                        .set_input_gain_db(app.settings.dsp_config.input_gain_db);
                },
                cx,
            ))
            .child(self.param_fader(
                "out-gain",
                "Output Trim",
                format!("{:+.1} dB", cfg.output_gain_db),
                (cfg.output_gain_db + 24.0) / 48.0,
                |app| {
                    app.settings.dsp_config.output_gain_db =
                        (app.settings.dsp_config.output_gain_db - 0.5).max(-24.0);
                    app.params
                        .set_output_gain_db(app.settings.dsp_config.output_gain_db);
                },
                |app| {
                    app.settings.dsp_config.output_gain_db =
                        (app.settings.dsp_config.output_gain_db + 0.5).min(24.0);
                    app.params
                        .set_output_gain_db(app.settings.dsp_config.output_gain_db);
                },
                cx,
            ));

        let c_hpf = self
            .module_card(
                "02",
                "High-Pass",
                "2nd-order Butterworth rumble cut",
                "mod-hpf",
                cfg.hpf_enabled,
                |app, _| {
                    app.settings.dsp_config.hpf_enabled = !app.settings.dsp_config.hpf_enabled;
                    app.params
                        .set_hpf_enabled(app.settings.dsp_config.hpf_enabled);
                },
                cx,
            )
            .child(self.param_fader(
                "hpf-fc",
                "Cutoff",
                format!("{:.0} Hz", cfg.hpf_cutoff_hz),
                (cfg.hpf_cutoff_hz - 20.0) / 280.0,
                |app| {
                    app.settings.dsp_config.hpf_cutoff_hz =
                        (app.settings.dsp_config.hpf_cutoff_hz - 5.0).max(20.0);
                    app.params
                        .set_hpf_cutoff_hz(app.settings.dsp_config.hpf_cutoff_hz);
                },
                |app| {
                    app.settings.dsp_config.hpf_cutoff_hz =
                        (app.settings.dsp_config.hpf_cutoff_hz + 5.0).min(300.0);
                    app.params
                        .set_hpf_cutoff_hz(app.settings.dsp_config.hpf_cutoff_hz);
                },
                cx,
            ))
            .child(
                div()
                    .mt_auto()
                    .text_xs()
                    .text_color(t.text_muted)
                    .child("Removes AC hum, wind, and desk rumble."),
            );

        let c_denoise = self
            .module_card(
                "03",
                "AI Denoise",
                "Pure Rust nnnoiseless neural core",
                "mod-denoise",
                cfg.denoise_enabled,
                |app, _| {
                    app.settings.dsp_config.denoise_enabled =
                        !app.settings.dsp_config.denoise_enabled;
                    app.params
                        .set_denoise_enabled(app.settings.dsp_config.denoise_enabled);
                },
                cx,
            )
            .border_color(if cfg.denoise_enabled && !cfg.master_bypass {
                t.accent_dim
            } else {
                t.border_soft
            })
            .child(self.meter_bar(
                "Voice Detection",
                snap.vad_probability,
                format!("{:.0}%", snap.vad_probability * 100.0),
                t.accent,
                false,
            ))
            .child(self.param_fader(
                "denoise-mix",
                "Strength",
                format!("{:.0}%", cfg.denoise_strength * 100.0),
                cfg.denoise_strength,
                |app| {
                    app.settings.dsp_config.denoise_strength =
                        (app.settings.dsp_config.denoise_strength - 0.05).max(0.0);
                    app.params
                        .set_denoise_strength(app.settings.dsp_config.denoise_strength);
                },
                |app| {
                    app.settings.dsp_config.denoise_strength =
                        (app.settings.dsp_config.denoise_strength + 0.05).min(1.0);
                    app.params
                        .set_denoise_strength(app.settings.dsp_config.denoise_strength);
                },
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(div().flex().items_center().gap(px(4.0)).children(
                        DenoiserModel::ALL.into_iter().map(|model| {
                            let selected = cfg.denoiser_model == model;
                            let id =
                                ElementId::Name(format!("denoise-model-{}", model.as_u8()).into());
                            div()
                                .id(id)
                                .flex_1()
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(if selected { t.accent } else { t.border })
                                .bg(if selected { t.accent_dim } else { t.control_bg })
                                .text_xs()
                                .text_color(if selected { t.accent } else { t.text_muted })
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.settings.dsp_config.denoiser_model = model;
                                    app.params.set_denoiser_model(model);
                                    app.persist_settings();
                                    let st = safi_dsp::dpdfnet::check_model_status(model);
                                    if !st.is_ready() {
                                        app.set_notice(
                                            NoticeKind::Warn,
                                            format!(
                                                "{}: {} — run scripts/download_dpdfnet.ps1",
                                                model.short_label(),
                                                st.short_text()
                                            ),
                                        );
                                    }
                                    cx.notify();
                                }))
                                .child(model.short_label())
                        }),
                    ))
                    .child(div().text_xs().text_color(t.text_muted).child(
                        safi_dsp::dpdfnet::check_model_status(cfg.denoiser_model).short_text(),
                    )),
            )
            .child(
                div()
                    .mt_auto()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_muted)
                            .child(if cfg.denoise_ultra {
                                "2-Pass Cascaded"
                            } else {
                                "1-Pass Natural"
                            }),
                    )
                    .child(self.pill_switch(
                        "toggle-denoise-ultra",
                        cfg.denoise_ultra,
                        "ULTRA 2x",
                        "STD 1x",
                        |app, _| {
                            app.settings.dsp_config.denoise_ultra =
                                !app.settings.dsp_config.denoise_ultra;
                            app.params
                                .set_denoise_ultra(app.settings.dsp_config.denoise_ultra);
                        },
                        cx,
                    )),
            );

        let c_gate = self
            .module_card(
                "04",
                "Expander & Gate",
                "EasyEffects soft expander + optional gate",
                "mod-expander",
                cfg.expander_enabled,
                |app, _| {
                    app.settings.dsp_config.expander_enabled =
                        !app.settings.dsp_config.expander_enabled;
                    app.params
                        .set_expander_enabled(app.settings.dsp_config.expander_enabled);
                },
                cx,
            )
            .child(self.param_fader(
                "exp-th",
                "Exp Threshold",
                format!("{:.0} dB", cfg.expander_threshold_db),
                (cfg.expander_threshold_db + 70.0) / 58.0,
                |app| {
                    app.settings.dsp_config.expander_threshold_db =
                        (app.settings.dsp_config.expander_threshold_db - 2.0).max(-70.0);
                    app.params
                        .set_expander_threshold_db(app.settings.dsp_config.expander_threshold_db);
                },
                |app| {
                    app.settings.dsp_config.expander_threshold_db =
                        (app.settings.dsp_config.expander_threshold_db + 2.0).min(-12.0);
                    app.params
                        .set_expander_threshold_db(app.settings.dsp_config.expander_threshold_db);
                },
                cx,
            ))
            .child(self.param_fader(
                "exp-ratio",
                "Exp Ratio",
                format!("{:.1}:1", cfg.expander_ratio),
                (cfg.expander_ratio - 1.0) / 7.0,
                |app| {
                    app.settings.dsp_config.expander_ratio =
                        (app.settings.dsp_config.expander_ratio - 0.2).max(1.0);
                    app.params
                        .set_expander_ratio(app.settings.dsp_config.expander_ratio);
                },
                |app| {
                    app.settings.dsp_config.expander_ratio =
                        (app.settings.dsp_config.expander_ratio + 0.2).min(8.0);
                    app.params
                        .set_expander_ratio(app.settings.dsp_config.expander_ratio);
                },
                cx,
            ))
            .child(
                div()
                    .mt_auto()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(t.text_muted).child("Hard Gate"))
                    .child(self.pill_switch(
                        "mod-gate",
                        cfg.gate_enabled,
                        "ON",
                        "OFF",
                        |app, _| {
                            app.settings.dsp_config.gate_enabled =
                                !app.settings.dsp_config.gate_enabled;
                            app.params
                                .set_gate_enabled(app.settings.dsp_config.gate_enabled);
                        },
                        cx,
                    )),
            );

        let c_eq = self
            .module_card(
                "05",
                "Voice EQ",
                "4-band speech clarity sculpting",
                "mod-eq",
                cfg.eq_enabled,
                |app, _| {
                    app.settings.dsp_config.eq_enabled = !app.settings.dsp_config.eq_enabled;
                    app.params
                        .set_eq_enabled(app.settings.dsp_config.eq_enabled);
                },
                cx,
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(eq_bar("110", cfg.eq_low_db))
                    .child(eq_bar("320", cfg.eq_mud_db))
                    .child(eq_bar("3.2k", cfg.eq_presence_db))
                    .child(eq_bar("9.5k", cfg.eq_air_db)),
            )
            .child(self.param_fader(
                "eq-pres",
                "Presence (3.2k)",
                format!("{:+.1} dB", cfg.eq_presence_db),
                (cfg.eq_presence_db + 12.0) / 24.0,
                |app| {
                    app.settings.dsp_config.eq_presence_db =
                        (app.settings.dsp_config.eq_presence_db - 0.5).max(-12.0);
                    app.params
                        .set_eq_presence_db(app.settings.dsp_config.eq_presence_db);
                },
                |app| {
                    app.settings.dsp_config.eq_presence_db =
                        (app.settings.dsp_config.eq_presence_db + 0.5).min(12.0);
                    app.params
                        .set_eq_presence_db(app.settings.dsp_config.eq_presence_db);
                },
                cx,
            ))
            .child(self.param_fader(
                "eq-mud",
                "Mud Cut (320)",
                format!("{:+.1} dB", cfg.eq_mud_db),
                (cfg.eq_mud_db + 12.0) / 24.0,
                |app| {
                    app.settings.dsp_config.eq_mud_db =
                        (app.settings.dsp_config.eq_mud_db - 0.5).max(-12.0);
                    app.params.set_eq_mud_db(app.settings.dsp_config.eq_mud_db);
                },
                |app| {
                    app.settings.dsp_config.eq_mud_db =
                        (app.settings.dsp_config.eq_mud_db + 0.5).min(12.0);
                    app.params.set_eq_mud_db(app.settings.dsp_config.eq_mud_db);
                },
                cx,
            ));

        let c_comp = self
            .module_card(
                "06",
                "Comp & Limiter",
                "Broadcast leveler + -1.0 dBFS",
                "mod-comp",
                cfg.comp_enabled,
                |app, _| {
                    app.settings.dsp_config.comp_enabled = !app.settings.dsp_config.comp_enabled;
                    app.params
                        .set_comp_enabled(app.settings.dsp_config.comp_enabled);
                },
                cx,
            )
            .child(self.meter_bar(
                "Gain Reduction",
                ((-snap.comp_gr_db) / 24.0).clamp(0.0, 1.0),
                format!("{:.1} dB", snap.comp_gr_db),
                t.amber,
                false,
            ))
            .child(self.param_fader(
                "comp-th",
                "Threshold",
                format!("{:.0} dB", cfg.comp_threshold_db),
                (cfg.comp_threshold_db + 40.0) / 40.0,
                |app| {
                    app.settings.dsp_config.comp_threshold_db =
                        (app.settings.dsp_config.comp_threshold_db - 1.0).max(-40.0);
                    app.params
                        .set_comp_threshold_db(app.settings.dsp_config.comp_threshold_db);
                },
                |app| {
                    app.settings.dsp_config.comp_threshold_db =
                        (app.settings.dsp_config.comp_threshold_db + 1.0).min(0.0);
                    app.params
                        .set_comp_threshold_db(app.settings.dsp_config.comp_threshold_db);
                },
                cx,
            ))
            .child(self.param_fader(
                "comp-makeup",
                "Makeup",
                format!("{:+.1} dB", cfg.comp_makeup_db),
                cfg.comp_makeup_db / 18.0,
                |app| {
                    app.settings.dsp_config.comp_makeup_db =
                        (app.settings.dsp_config.comp_makeup_db - 0.5).max(0.0);
                    app.params
                        .set_comp_makeup_db(app.settings.dsp_config.comp_makeup_db);
                },
                |app| {
                    app.settings.dsp_config.comp_makeup_db =
                        (app.settings.dsp_config.comp_makeup_db + 0.5).min(18.0);
                    app.params
                        .set_comp_makeup_db(app.settings.dsp_config.comp_makeup_db);
                },
                cx,
            ));

        let mut root = div().w_full().p(px(20.0)).flex().flex_col().gap(px(12.0));

        if let Some(sr) = self.selected_input_sr() {
            if sr != TARGET_SAMPLE_RATE {
                root = root.child(
                    div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.card_elevated)
                        .border_1()
                        .border_color(t.amber)
                        .text_xs()
                        .text_color(t.amber)
                        .child(format!(
                            "Selected microphone runs at {sr} Hz. Switch Windows recording format to 48000 Hz for optimal AI Denoise quality."
                        )),
                );
            }
        }

        if self.show_notice {
            root = root.child(self.render_notice_banner(cx));
        }

        // Live 32-band EasyEffects-style FFT Spectrum Analyzer (80 Hz -> 16 kHz)
        let mut fft_strip = div()
            .w_full()
            .h(px(46.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(10.0))
            .bg(t.card_bg)
            .border_1()
            .border_color(t.border_soft)
            .flex()
            .items_end()
            .gap(px(3.0));
        for &bin in &snap.spectrum {
            let h_frac = bin.clamp(0.05, 1.0);
            fft_strip = fft_strip.child(div().flex_1().h(relative(h_frac)).rounded(px(2.0)).bg(
                if bin > 0.85 {
                    t.red
                } else if bin > 0.55 {
                    t.amber
                } else {
                    t.accent
                },
            ));
        }

        // EasyEffects-inspired De-esser card
        let c_deesser = self
            .module_card(
                "07",
                "De-esser",
                "Split-band sibilance control (5.2 kHz)",
                "mod-deesser",
                cfg.deesser_enabled,
                |app, _| {
                    app.settings.dsp_config.deesser_enabled =
                        !app.settings.dsp_config.deesser_enabled;
                    app.params
                        .set_deesser_enabled(app.settings.dsp_config.deesser_enabled);
                },
                cx,
            )
            .child(self.meter_bar(
                "Sibilance GR",
                ((-snap.deesser_gr_db) / 12.0).clamp(0.0, 1.0),
                format!("{:.1} dB", snap.deesser_gr_db),
                t.amber,
                false,
            ))
            .child(self.param_fader(
                "deess-amt",
                "Amount",
                format!("{:.0}%", cfg.deesser_amount * 100.0),
                cfg.deesser_amount,
                |app| {
                    app.settings.dsp_config.deesser_amount =
                        (app.settings.dsp_config.deesser_amount - 0.05).max(0.0);
                    app.params
                        .set_deesser_amount(app.settings.dsp_config.deesser_amount);
                },
                |app| {
                    app.settings.dsp_config.deesser_amount =
                        (app.settings.dsp_config.deesser_amount + 0.05).min(1.0);
                    app.params
                        .set_deesser_amount(app.settings.dsp_config.deesser_amount);
                },
                cx,
            ));

        let c_limiter = self
            .module_card(
                "08",
                "Look-Ahead Limiter",
                "5 ms transparent brickwall ceiling",
                "mod-limiter",
                cfg.limiter_enabled,
                |app, _| {
                    app.settings.dsp_config.limiter_enabled =
                        !app.settings.dsp_config.limiter_enabled;
                    app.params
                        .set_limiter_enabled(app.settings.dsp_config.limiter_enabled);
                },
                cx,
            )
            .child(self.meter_bar(
                "Limiter GR",
                ((-snap.limiter_gr_db) / 12.0).clamp(0.0, 1.0),
                format!("{:.1} dB", snap.limiter_gr_db),
                t.red,
                false,
            ))
            .child(self.param_fader(
                "lim-ceil",
                "Ceiling",
                format!("{:.1} dBFS", cfg.limiter_ceiling_db),
                (cfg.limiter_ceiling_db + 6.0) / 5.9,
                |app| {
                    app.settings.dsp_config.limiter_ceiling_db =
                        (app.settings.dsp_config.limiter_ceiling_db - 0.2).max(-6.0);
                    app.params
                        .set_limiter_ceiling_db(app.settings.dsp_config.limiter_ceiling_db);
                },
                |app| {
                    app.settings.dsp_config.limiter_ceiling_db =
                        (app.settings.dsp_config.limiter_ceiling_db + 0.2).min(-0.1);
                    app.params
                        .set_limiter_ceiling_db(app.settings.dsp_config.limiter_ceiling_db);
                },
                cx,
            ));

        root = root
            .child(hero_strip)
            .child(fft_strip)
            .child(mic_test_strip);

        if wide_3col {
            root.child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_input)
                    .child(c_hpf)
                    .child(c_denoise),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_gate)
                    .child(c_eq)
                    .child(c_comp),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_deesser)
                    .child(c_limiter),
            )
        } else {
            root.child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_input)
                    .child(c_hpf),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_denoise)
                    .child(c_gate),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_eq)
                    .child(c_comp),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(c_deesser)
                    .child(c_limiter),
            )
        }
    }

    fn render_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut input_list = div().flex().flex_col().gap(px(8.0));
        for (idx, dev) in self.devices.inputs.iter().enumerate() {
            let name = dev.name.clone();
            let selected = self.settings.selected_input.as_deref() == Some(dev.name.as_str());
            let sr_ok = dev.sample_rate == TARGET_SAMPLE_RATE;
            input_list = input_list.child(
                div()
                    .id(SharedString::from(format!("in-dev-{idx}")))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(if selected { t.card_elevated } else { t.card_bg })
                    .border_1()
                    .border_color(if selected { t.accent } else { t.border_soft })
                    .flex()
                    .justify_between()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.border_color(t.accent))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.settings.selected_input = Some(name.clone());
                        // EasyEffects-inspired Preset Autoloading per microphone
                        if let Some(pid) = app.settings.autoload_presets.get(&name).cloned() {
                            if let Some(preset) = app
                                .factory_presets
                                .iter()
                                .chain(app.custom_presets.iter())
                                .find(|p| p.id == pid)
                                .cloned()
                            {
                                app.settings.active_preset_id = preset.id;
                                app.apply_dsp_config(preset.config);
                                app.set_notice(
                                    NoticeKind::Info,
                                    format!("Autoloaded preset: {}", preset.name),
                                );
                            }
                        }
                        app.persist_settings();
                        app.restart_if_running();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child(dev.name.clone()),
                            )
                            .child(div().text_xs().text_color(t.text_muted).child(
                                if dev.is_default {
                                    "System Default"
                                } else {
                                    "WASAPI Capture"
                                },
                            )),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(999.0))
                            .bg(t.track_bg)
                            .border_1()
                            .border_color(if sr_ok { t.accent_dim } else { t.amber })
                            .text_xs()
                            .text_color(if sr_ok { t.accent } else { t.amber })
                            .child(format!("{} Hz", dev.sample_rate)),
                    ),
            );
        }

        let mut output_list = div().flex().flex_col().gap(px(8.0));
        for (idx, dev) in self.devices.outputs.iter().enumerate() {
            let name = dev.name.clone();
            let selected = self.settings.selected_output.as_deref() == Some(dev.name.as_str());
            output_list = output_list.child(
                div()
                    .id(SharedString::from(format!("out-dev-{idx}")))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(if selected { t.card_elevated } else { t.card_bg })
                    .border_1()
                    .border_color(if selected { t.accent } else { t.border_soft })
                    .flex()
                    .justify_between()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.border_color(t.accent))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.settings.selected_output = Some(name.clone());
                        app.persist_settings();
                        app.restart_if_running();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child(dev.name.clone()),
                            )
                            .child(div().text_xs().text_color(t.text_muted).child(
                                if dev.is_default {
                                    "System Default"
                                } else {
                                    "Monitor Output"
                                },
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .child(format!("{} Hz", dev.sample_rate)),
                    ),
            );
        }

        div()
            .w_full()
            .p(px(20.0))
            .flex()
            .flex_wrap()
            .gap(px(18.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(300.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_secondary)
                            .child("CAPTURE MICROPHONES"),
                    )
                    .child(input_list),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(300.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_secondary)
                            .child("MONITOR OUTPUTS"),
                    )
                    .child(output_list),
            )
    }

    fn render_presets(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut grid = div().flex().flex_wrap().gap(px(12.0));

        let all = self
            .factory_presets
            .iter()
            .map(|p| (p.clone(), false))
            .chain(self.custom_presets.iter().map(|p| (p.clone(), true)));

        for (p, is_custom) in all {
            let active = self.settings.active_preset_id == p.id;
            let pid = p.id.clone();
            let pname = p.name.clone();
            let pcfg = p.config.clone();
            let card_id: ElementId = format!("preset-card-{}", p.id).into();
            grid = grid.child(
                div()
                    .id(card_id)
                    .w(px(265.0))
                    .p(px(16.0))
                    .rounded(px(12.0))
                    .bg(if active { t.card_elevated } else { t.card_bg })
                    .border_1()
                    .border_color(if active { t.accent } else { t.border_soft })
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(|s| s.border_color(t.accent))
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.settings.active_preset_id = pid.clone();
                        app.apply_dsp_config(pcfg.clone());
                        app.set_notice(NoticeKind::Info, format!("Loaded preset: {pname}"));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(p.name.clone()),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(t.track_bg)
                                    .text_xs()
                                    .text_color(if active {
                                        t.accent
                                    } else if is_custom {
                                        t.amber
                                    } else {
                                        t.text_muted
                                    })
                                    .child(if active {
                                        "ACTIVE"
                                    } else if is_custom {
                                        "CUSTOM"
                                    } else {
                                        "FACTORY"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .child(p.description.clone()),
                    )
                    .when(is_custom, |el| {
                        let del_id = p.id.clone();
                        let del_el_id: ElementId = format!("del-preset-{}", p.id).into();
                        el.child(
                            div().pt(px(4.0)).flex().justify_end().child(
                                div()
                                    .id(del_el_id)
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(t.red_dim)
                                    .border_1()
                                    .border_color(t.red)
                                    .text_xs()
                                    .text_color(t.red)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        if let Err(err) = delete_custom_preset(&del_id) {
                                            app.set_notice(
                                                NoticeKind::Error,
                                                format!("Delete failed: {err}"),
                                            );
                                        } else {
                                            app.custom_presets = load_custom_presets();
                                            if app.settings.active_preset_id == del_id {
                                                app.settings.active_preset_id =
                                                    "voice_focus".into();
                                                app.persist_settings();
                                            }
                                            app.set_notice(
                                                NoticeKind::Info,
                                                "Deleted custom preset",
                                            );
                                        }
                                        cx.notify();
                                    }))
                                    .child("Delete"),
                            ),
                        )
                    }),
            );
        }

        div()
            .w_full()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_secondary)
                            .child("FACTORY & USER PRESETS (LIVE-SYNCED TO DISCORD)"),
                    )
                    .child(
                        div()
                            .id("save-custom-preset")
                            .px(px(12.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .bg(t.accent)
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent_text)
                            .cursor_pointer()
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.save_custom_preset();
                                cx.notify();
                            }))
                            .child("+ SAVE SNAPSHOT"),
                    ),
            )
            .child(grid)
    }

    fn settings_row(
        &self,
        title: &'static str,
        description: &'static str,
        control: impl IntoElement,
    ) -> impl IntoElement {
        let t = self.theme;
        div()
            .w_full()
            .py(px(12.0))
            .border_b_1()
            .border_color(t.border_soft)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .child(description),
                    ),
            )
            .child(control)
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let path_str = AppSettings::settings_path().display().to_string();

        let accent_btn =
            |id: &'static str, label: &'static str, accent: AccentTheme, cx: &mut Context<Self>| {
                let active = self.settings.accent_theme == accent;
                div()
                    .id(id)
                    .px(px(11.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active { t.accent_dim } else { t.control_bg })
                    .border_1()
                    .border_color(if active { t.accent } else { t.border })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active { t.accent } else { t.text_secondary })
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.set_accent(accent);
                        cx.notify();
                    }))
                    .child(label)
            };

        let lat_btn = |id: &'static str, mode: LatencyMode, cx: &mut Context<Self>| {
            let active = self.settings.latency_mode == mode;
            div()
                .id(id)
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .bg(if active { t.accent_dim } else { t.control_bg })
                .border_1()
                .border_color(if active { t.accent } else { t.border })
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if active { t.accent } else { t.text_secondary })
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.settings.latency_mode = mode;
                    app.persist_settings();
                    app.restart_if_running();
                    app.set_notice(NoticeKind::Info, format!("Latency: {}", mode.label()));
                    cx.notify();
                }))
                .child(mode.label())
        };

        div()
            .w_full()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .p(px(18.0))
                    .rounded(px(12.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_soft)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .pb(px(8.0))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent)
                            .child("AUDIO ENGINE"),
                    )
                    .child(self.settings_row(
                        "Auto-Start Engine on Launch",
                        "Automatically attach to your selected microphone when SAFI opens.",
                        self.pill_switch(
                            "set-autostart",
                            self.settings.auto_start_engine,
                            "ON",
                            "OFF",
                            |app, _| {
                                app.settings.auto_start_engine = !app.settings.auto_start_engine;
                            },
                            cx,
                        ),
                    ))
                    .child(self.settings_row(
                        "Latency Profile",
                        "Balance between ultra-low frame scheduling and maximum stability.",
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(lat_btn("lat-ul", LatencyMode::UltraLow, cx))
                            .child(lat_btn("lat-bal", LatencyMode::Balanced, cx))
                            .child(lat_btn("lat-safe", LatencyMode::Safe, cx)),
                    ))
                    .child(self.settings_row(
                        "Monitor Output",
                        "Route processed microphone back to your headphones (keep off on speakers).",
                        self.pill_switch(
                            "set-mon",
                            self.settings.monitor_enabled,
                            "ON",
                            "OFF",
                            |app, _| {
                                app.settings.monitor_enabled = !app.settings.monitor_enabled;
                                app.restart_if_running();
                            },
                            cx,
                        ),
                    )),
            )
            .child(
                div()
                    .p(px(18.0))
                    .rounded(px(12.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_soft)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .pb(px(8.0))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent)
                            .child("APPEARANCE & STORAGE"),
                    )
                    .child(self.settings_row(
                        "Studio Accent Palette",
                        "Choose the primary signal highlight color across meters and controls.",
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(accent_btn("acc-teal", "Signal Teal", AccentTheme::Teal, cx))
                            .child(accent_btn("acc-amber", "Studio Amber", AccentTheme::Amber, cx))
                            .child(accent_btn("acc-ice", "Ice Blue", AccentTheme::Ice, cx)),
                    ))
                    .child(self.settings_row(
                        "Compact Meter Bars",
                        "Use slimmer meter heights in the Studio Rack hero strip.",
                        self.pill_switch(
                            "set-compact",
                            self.settings.compact_meters,
                            "ON",
                            "OFF",
                            |app, _| {
                                app.settings.compact_meters = !app.settings.compact_meters;
                            },
                            cx,
                        ),
                    ))
                    .child(
                        div()
                            .pt(px(12.0))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(t.text_muted)
                                            .child("Live-Synced Config (auto-updates Discord in ≤250 ms)"),
                                    )
                                    .child(div().text_xs().text_color(t.text_secondary).child(path_str)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .id("btn-refresh-devs")
                                            .px(px(11.0))
                                            .py(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(t.control_bg)
                                            .border_1()
                                            .border_color(t.border)
                                            .text_xs()
                                            .text_color(t.text_primary)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.devices = enumerate_devices();
                                                app.set_notice(
                                                    NoticeKind::Info,
                                                    "Refreshed WASAPI devices",
                                                );
                                                cx.notify();
                                            }))
                                            .child("Refresh Devices"),
                                    )
                                    .child(
                                        div()
                                            .id("btn-reset-dsp")
                                            .px(px(11.0))
                                            .py(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(t.red_dim)
                                            .border_1()
                                            .border_color(t.red)
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.red)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|app, _, _, cx| {
                                                app.settings.active_preset_id =
                                                    "broadcast_clean".into();
                                                app.apply_dsp_config(DspConfig::default());
                                                app.set_notice(
                                                    NoticeKind::Info,
                                                    "DSP reset to defaults",
                                                );
                                                cx.notify();
                                            }))
                                            .child("Reset DSP"),
                                    ),
                            ),
                    ),
            )
    }

    fn render_engine(&self) -> impl IntoElement {
        let t = self.theme;
        div()
            .w_full()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .p(px(18.0))
                    .rounded(px(12.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_soft)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent)
                            .child(concat!(
                            "SAFI v",
                            env!("CARGO_PKG_VERSION"),
                            " · PURE RUST 5-CRATE ARCHITECTURE"
                        )),
                    )
                    .child(div().text_sm().text_color(t.text_primary).child("• safi-core — Persistent TOML settings, presets, lock-free AtomicParams & Telemetry"))
                    .child(div().text_sm().text_color(t.text_primary).child("• safi-dsp — Zero-alloc HPF, nnnoiseless (1x/2x), Gate, 4-Band EQ, Comp/Limiter"))
                    .child(div().text_sm().text_color(t.text_primary).child("• safi-audio — WASAPI cpal + 640ms SPSC ringbuf + Dual Dry/Wet Mic Test + WAV"))
                    .child(div().text_sm().text_color(t.text_primary).child("• safi-apo — 1.58 MB Pure Rust Windows COM APO (safi_apo.dll) + 250ms Live Sync"))
                    .child(div().text_sm().text_color(t.text_primary).child("• safi-ui — Responsive GPUI CE 0.3.0 console + Live Waveform + System Tray")),
            )
            .child(
                div()
                    .p(px(18.0))
                    .rounded(px(12.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.accent_dim)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent)
                            .child("LIVE SYNC STATUS · SYSTEM-WIDE"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(t.text_secondary)
                            .child("Any change you make inside SAFI is written to settings.toml and picked up atomically by safi_apo.dll inside Windows audiodg.exe within 250 ms — zero Audiosrv restarts, zero VB-Cable."),
                    ),
            )
    }
}

impl Render for SafiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let vp_w: f32 = window.viewport_size().width.into();
        let compact_sidebar = vp_w < 1040.0;
        let wide_3col = vp_w >= 1160.0;

        div()
            .size_full()
            .bg(t.canvas_bg)
            .flex()
            .overflow_hidden()
            .child(self.render_sidebar(compact_sidebar, cx))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_top_bar(cx))
                    .child(
                        div()
                            .id("main-scroll")
                            .flex_1()
                            .w_full()
                            .overflow_y_scroll()
                            .child(match self.tab {
                                ActiveTab::Rack => {
                                    self.render_rack(wide_3col, cx).into_any_element()
                                }
                                ActiveTab::Devices => self.render_devices(cx).into_any_element(),
                                ActiveTab::Presets => self.render_presets(cx).into_any_element(),
                                ActiveTab::Settings => self.render_settings(cx).into_any_element(),
                                ActiveTab::Engine => self.render_engine().into_any_element(),
                            }),
                    ),
            )
    }
}

fn run_doctor() {
    let (settings, warnings) = AppSettings::load_with_warnings();
    let inv = enumerate_devices();
    let cfg_path = AppSettings::settings_path();
    let cfg = &settings.dsp_config;

    println!(
        "SAFI v{} — System Diagnostic Report (--doctor)",
        env!("CARGO_PKG_VERSION")
    );
    println!("Config path   : {}", cfg_path.display());
    println!("Schema version: {}", settings.schema_version);
    println!("Latency mode  : {:?}", settings.latency_mode);
    println!(
        "DSP flags     : bypass={} muted={} denoise={} (model={} ultra={} str={:.0}% vad={:.0}%) exp={} deess={} eq={} comp={} lim={}",
        cfg.master_bypass,
        cfg.muted,
        cfg.denoise_enabled,
        cfg.denoiser_model.short_label(),
        cfg.denoise_ultra,
        cfg.denoise_strength * 100.0,
        cfg.denoise_vad_threshold * 100.0,
        cfg.expander_enabled,
        cfg.deesser_enabled,
        cfg.eq_enabled,
        cfg.comp_enabled,
        cfg.limiter_enabled,
    );
    println!("AI models dir : {}", DenoiserModel::models_dir().display());
    for (model, status) in safi_dsp::dpdfnet::model_inventory() {
        println!("  - {:<10}: {}", model.short_label(), status.short_text());
    }
    if !warnings.is_empty() {
        println!("Warnings      :");
        for w in warnings {
            println!("  - {w}");
        }
    }
    println!("Selected input : {:?}", settings.selected_input);
    println!("Selected output: {:?}", settings.selected_output);
    println!("Input devices  ({}):", inv.inputs.len());
    for d in &inv.inputs {
        let def = if d.is_default { " [default]" } else { "" };
        println!(
            "  - {}{def} ({} Hz, {} ch)",
            d.name, d.sample_rate, d.channels
        );
    }
    println!("Output devices ({}):", inv.outputs.len());
    for d in &inv.outputs {
        let def = if d.is_default { " [default]" } else { "" };
        println!(
            "  - {}{def} ({} Hz, {} ch)",
            d.name, d.sample_rate, d.channels
        );
    }
    let dll_rel = std::path::PathBuf::from("target/release/safi_apo.dll");
    println!(
        "Local APO DLL : {} ({})",
        dll_rel.display(),
        if dll_rel.exists() {
            "found"
        } else {
            "not found in cwd"
        }
    );
    println!(
        "APO Registered: {}",
        if is_apo_registered() {
            "yes (AudioEngine)"
        } else {
            "no"
        }
    );
}

fn main() {
    if std::env::args().any(|a| a == "--doctor") {
        run_doctor();
        return;
    }

    tracing_subscriber::fmt::init();

    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            let bounds = Bounds::centered(None, size(px(1260.0), px(780.0)), cx);
            let _ = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.0), px(580.0))),
                    ..Default::default()
                },
                |_, cx| cx.new(SafiApp::new),
            );
            cx.activate(true);
        });
}
