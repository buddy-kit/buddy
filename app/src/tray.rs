//! The platform, not the embedded child, owns the main desktop and its tray.
use eframe::egui;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use tray_icon::{
    TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Exit,
    #[cfg(target_os = "linux")]
    Lost,
}

struct Native {
    _icon: TrayIcon,
    _open: MenuItem,
    _exit: MenuItem,
}

impl Native {
    fn new(
        send: mpsc::Sender<Action>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let menu = Menu::new();
        let open = MenuItem::new("Open Buddy", true, None);
        let exit = MenuItem::new("Exit Buddy", true, None);
        menu.append_items(&[&open, &exit])?;
        let rgba = image::load_from_memory(include_bytes!("../assets/buddy.png"))?
            .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
            .into_rgba8()
            .into_raw();
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Buddy")
            .with_icon(tray_icon::Icon::from_rgba(rgba, 32, 32)?)
            .build()?;
        let (open_id, exit_id) = (open.id().clone(), exit.id().clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = if event.id == open_id {
                Action::Open
            } else if event.id == exit_id {
                Action::Exit
            } else {
                return;
            };
            if send.send(action).is_ok() {
                wake();
            }
        }));
        Ok(Self {
            _icon: icon,
            _open: open,
            _exit: exit,
        })
    }
}

pub struct Tray {
    rx: mpsc::Receiver<Action>,
    reachable: Arc<AtomicBool>,
    #[cfg(windows)]
    _native: Native,
    #[cfg(target_os = "linux")]
    _stop: mpsc::Sender<()>,
}

impl Tray {
    pub fn reachable(&self) -> bool {
        self.reachable.load(Ordering::Acquire)
    }
    pub fn actions(&self) -> Vec<Action> {
        self.rx.try_iter().collect()
    }
}

#[cfg(windows)]
pub fn create(cc: &eframe::CreationContext<'_>) -> Result<Tray, Box<dyn std::error::Error>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let hwnd = cc.window_handle().ok().and_then(|h| match h.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    });
    let ctx = cc.egui_ctx.clone();
    let (send, rx) = mpsc::channel();
    let native = Native::new(send, move || {
        ctx.request_repaint();
        if let Some(hwnd) = hwnd {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_PAINT};
            // Wake the owned hidden window, which may not receive a normal redraw.
            unsafe {
                PostMessageW(hwnd as _, WM_PAINT, 0, 0);
            }
        }
    })?;
    Ok(Tray {
        rx,
        reachable: Arc::new(AtomicBool::new(true)),
        _native: native,
    })
}

#[cfg(target_os = "linux")]
fn status_notifier_reachable() -> bool {
    // GTK/AppIndicator creation can succeed without an actual panel host. Do
    // not hide a window that cannot be recovered through a tray menu.
    std::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.kde.StatusNotifierWatcher",
            "--object-path",
            "/StatusNotifierWatcher",
            "--method",
            "org.freedesktop.DBus.Properties.Get",
            "--timeout",
            "1",
            "org.kde.StatusNotifierWatcher",
            "IsStatusNotifierHostRegistered",
        ])
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("true"))
}

#[cfg(target_os = "linux")]
pub fn create(cc: &eframe::CreationContext<'_>) -> Result<Tray, Box<dyn std::error::Error>> {
    use std::time::Duration;
    // libappindicator-sys panics if neither runtime is installed (e.g. SteamOS).
    // SAFETY: Load the same system libraries as the tray backend, without calling symbols.
    let _indicator = unsafe {
        libloading::Library::new("libayatana-appindicator3.so.1")
            .or_else(|_| libloading::Library::new("libappindicator3.so.1"))
    }?;
    let (send, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop, stopped) = mpsc::channel();
    let reachable = Arc::new(AtomicBool::new(false));
    let state = reachable.clone();
    let ctx = cc.egui_ctx.clone();
    // GTK requires creation, manipulation and destruction on the same thread.
    std::thread::spawn(move || {
        let wake = ctx.clone();
        let native = gtk::init().map_err(|e| e.to_string()).and_then(|()| {
            Native::new(send.clone(), move || wake.request_repaint()).map_err(|e| e.to_string())
        });
        let native = match native {
            Ok(native) => native,
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        state.store(status_notifier_reachable(), Ordering::Release);
        if ready_tx.send(Ok(())).is_err() {
            return;
        }
        let mut last_check = std::time::Instant::now();
        // If a notification area disappears while Buddy is hidden, restore it.
        gtk::glib::timeout_add_local(Duration::from_millis(250), move || {
            let _keep_alive = &native;
            if stopped.try_recv() != Err(mpsc::TryRecvError::Empty) {
                gtk::main_quit();
                return gtk::glib::ControlFlow::Break;
            }
            if last_check.elapsed() >= Duration::from_secs(3) {
                last_check = std::time::Instant::now();
                let available = status_notifier_reachable();
                if state.swap(available, Ordering::AcqRel) && !available {
                    let _ = send.send(Action::Lost);
                    ctx.request_repaint();
                }
            }
            gtk::glib::ControlFlow::Continue
        });
        gtk::main();
    });
    ready_rx.recv_timeout(Duration::from_secs(5))??;
    Ok(Tray {
        rx,
        reachable,
        _stop: stop,
    })
}

pub fn restore(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    ctx.request_repaint();
}

/// Keep a root Close local to the host; explicit Exit lets it reach eframe.
pub fn intercept_root_close(input: &mut egui::RawInput, exiting: bool) -> bool {
    if exiting {
        return false;
    }
    let Some(viewport) = input.viewports.get_mut(&egui::ViewportId::ROOT) else {
        return false;
    };
    let before = viewport.events.len();
    viewport.events.retain(|e| *e != egui::ViewportEvent::Close);
    viewport.events.len() != before
}

pub fn close_command(reachable: bool) -> egui::ViewportCommand {
    if reachable {
        egui::ViewportCommand::Visible(false)
    } else {
        egui::ViewportCommand::Minimized(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_consumes_close_but_not_explicit_exit() {
        let mut input = egui::RawInput::default();
        let close = |input: &mut egui::RawInput| {
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close)
        };
        close(&mut input);
        assert!(intercept_root_close(&mut input, false));
        assert!(input.viewports[&egui::ViewportId::ROOT].events.is_empty());
        close(&mut input);
        assert!(!intercept_root_close(&mut input, true));
        assert_eq!(
            input.viewports[&egui::ViewportId::ROOT].events,
            vec![egui::ViewportEvent::Close]
        );
        assert!(matches!(
            close_command(true),
            egui::ViewportCommand::Visible(false)
        ));
        assert!(matches!(
            close_command(false),
            egui::ViewportCommand::Minimized(true)
        ));
    }
}
