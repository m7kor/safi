use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    ToggleMute,
    ToggleMonitor,
    ToggleEngine,
    Quit,
}

/// Manages the native Windows taskbar System Tray icon for SAFI.
pub struct SafiTray {
    _tray: TrayIcon,
    id_show: MenuId,
    id_mute: MenuId,
    id_monitor: MenuId,
    id_engine: MenuId,
    id_quit: MenuId,
}

impl SafiTray {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let menu = Menu::new();
        let show = MenuItem::new("Show SAFI Studio", true, None);
        let mute = MenuItem::new("Toggle Mic Mute", true, None);
        let monitor = MenuItem::new("Toggle Live Hear", true, None);
        let engine = MenuItem::new("Start / Stop Engine", true, None);
        let quit = MenuItem::new("Quit SAFI", true, None);

        let id_show = show.id().clone();
        let id_mute = mute.id().clone();
        let id_monitor = monitor.id().clone();
        let id_engine = engine.id().clone();
        let id_quit = quit.id().clone();

        menu.append(&show)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&mute)?;
        menu.append(&monitor)?;
        menu.append(&engine)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&quit)?;

        let icon = build_signal_icon();
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("SAFI (صافي) — Pure Rust Audio Studio")
            .with_icon(icon)
            .build()?;

        Ok(Self {
            _tray: tray,
            id_show,
            id_mute,
            id_monitor,
            id_engine,
            id_quit,
        })
    }

    /// Non-blocking poll for tray menu and click events (called from the 30 Hz UI loop).
    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_show {
                actions.push(TrayAction::ShowWindow);
            } else if ev.id == self.id_mute {
                actions.push(TrayAction::ToggleMute);
            } else if ev.id == self.id_monitor {
                actions.push(TrayAction::ToggleMonitor);
            } else if ev.id == self.id_engine {
                actions.push(TrayAction::ToggleEngine);
            } else if ev.id == self.id_quit {
                actions.push(TrayAction::Quit);
            }
        }

        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(ev, TrayIconEvent::DoubleClick { .. }) {
                actions.push(TrayAction::ShowWindow);
            }
        }

        actions
    }
}

/// Generate a crisp 32x32 Signal Teal studio emblem icon in Pure Rust (no external `.ico` file).
fn build_signal_icon() -> Icon {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];

    let set_px = |buf: &mut [u8], x: u32, y: u32, r: u8, g: u8, b: u8, a: u8| {
        if x < SIZE && y < SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            // Rounded obsidian badge background
            let dx = (x as f32 - 15.5).abs();
            let dy = (y as f32 - 15.5).abs();
            if dx <= 14.0
                && dy <= 14.0
                && !(dx > 10.5 && dy > 10.5 && (dx - 10.5).hypot(dy - 10.5) > 3.5)
            {
                set_px(&mut rgba, x, y, 0x0E, 0x16, 0x1B, 0xFF);
            }
            // Crisp teal border ring
            if dx <= 14.0 && dy <= 14.0 && (dx >= 12.6 || dy >= 12.6) {
                set_px(&mut rgba, x, y, 0x2D, 0xD4, 0xBF, 0xFF);
            }
        }
    }

    // Minimalist 3-bar Signal Teal audio waveform emblem inside badge
    let bars: &[(u32, u32, u32)] = &[(9, 12, 20), (14, 7, 25), (19, 11, 21)];
    for &(bx, y0, y1) in bars {
        for y in y0..=y1 {
            for x in bx..=(bx + 2) {
                set_px(&mut rgba, x, y, 0x2D, 0xD4, 0xBF, 0xFF);
            }
        }
    }

    Icon::from_rgba(rgba, SIZE, SIZE).expect("valid 32x32 RGBA tray icon")
}
