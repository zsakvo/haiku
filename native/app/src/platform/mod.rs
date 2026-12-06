//! Native lifecycle and system media integration.
pub fn initialize() {
    #[cfg(target_os = "macos")]
    haiku_macos::lifecycle::install_async();
    #[cfg(all(target_os = "linux", not(target_env = "ohos")))]
    {
        gtk_controls::hide_system_window_controls();
        // Naming the constructor keeps its object file in the link. `GDK_BACKEND` stays set:
        // this may run before GTK starts (and on another thread than GTK's).
        std::hint::black_box(xwayland::PREFER_X11);
        log::info!(
            "Linux display: GDK_BACKEND={:?} (set by Haiku: {}), WAYLAND_DISPLAY={:?}, DISPLAY={:?}",
            std::env::var_os("GDK_BACKEND"),
            xwayland::FORCED.load(std::sync::atomic::Ordering::Relaxed),
            std::env::var_os("WAYLAND_DISPLAY"),
            std::env::var_os("DISPLAY"),
        );
    }
}

/// GNOME's Wayland compositor lets no client keep a window above the others, so the desktop
/// lyrics could not stay on top: in a Wayland session with XWayland the app runs on X11,
/// where `gtk_overlay` makes it so. Set before `main` (GTK reads it when it starts);
/// `HAIKU_WAYLAND=1`, or an explicit `GDK_BACKEND`, keeps the session's backend.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
mod xwayland {
    use std::{env::var_os, sync::atomic::{AtomicBool, Ordering}};
    pub(super) static FORCED: AtomicBool = AtomicBool::new(false);
    extern "C" fn prefer_x11() {
        if var_os("GDK_BACKEND").is_none()
            && var_os("HAIKU_WAYLAND").is_none()
            && var_os("WAYLAND_DISPLAY").is_some()
            && var_os("DISPLAY").is_some()
        {
            // SAFETY: runs from `.init_array`, before `main` and any other thread.
            unsafe { std::env::set_var("GDK_BACKEND", "x11") };
            FORCED.store(true, Ordering::Relaxed);
        }
    }
    #[used]
    #[unsafe(link_section = ".init_array")]
    pub(super) static PREFER_X11: extern "C" fn() = prefer_x11;
}

#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
mod gtk_controls;

#[cfg(any(target_os = "macos", target_os = "android", target_os = "ios", target_env = "ohos"))]
mod media_session;
#[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
mod media_mobile;
#[cfg(target_os = "android")]
mod media_android;
#[cfg(target_os = "ios")]
mod media_ios;
#[cfg(target_env = "ohos")]
mod media_harmonyos;
#[cfg(target_os = "macos")]
mod media;
#[cfg(target_os = "macos")]
mod menubar;
#[cfg(target_os="macos")]
mod desktop_lyrics;
#[cfg(target_os = "macos")]
mod app_icon;
#[cfg(any(all(target_os = "linux", not(target_env = "ohos")), target_os = "windows"))]
mod desktop_lyrics_window;
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
mod gtk_overlay;
pub(crate) fn initialize_media(
    bridge: std::rc::Rc<crate::core::CoreBridge>,
    settings: nsh_core::prelude::Instance<crate::settings::SettingsService>,
    native: bool,
) {
    #[cfg(target_os = "macos")]
    {
        app_icon::initialize(bridge.clone());
        media::initialize(bridge, settings, native);
    }
    #[cfg(any(all(target_os = "linux", not(target_env = "ohos")), target_os = "windows"))]
    desktop_lyrics_window::initialize(bridge, settings, native);
    #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
    if native { media_mobile::initialize(&bridge); }
    #[cfg(target_os = "ios")]
    {
        use nsh_core::prelude::*;
        use objc2::MainThreadMarker;
        let _ = (settings, native);
        effect(move || {
            let active = bridge.settings.get().prevent_screen_sleep_on_player
                && bridge.state.get().status == haiku_playback::Status::Playing
                && lifecycle() != nsh_core::platform::Lifecycle::Background;
            dispatch2::DispatchQueue::main().exec_async(move || {
                let main = MainThreadMarker::new().expect("running on the main queue");
                objc2_ui_kit::UIApplication::sharedApplication(main).setIdleTimerDisabled(active);
            });
        });
    }
    #[cfg(target_env = "ohos")]
    {
        let _ = settings;
        if native {
            use nsh_core::prelude::*;
            media_harmonyos::install_audio_events();
            effect(move || {
                let active = bridge.settings.get().prevent_screen_sleep_on_player
                    && bridge.state.get().status == haiku_playback::Status::Playing
                    && lifecycle() != nsh_core::platform::Lifecycle::Background;
                media_harmonyos::set_keep_screen_on(active);
            });
        }
    }
    #[cfg(target_os = "android")]
    let _ = (bridge, settings, native);
}
pub(crate) fn clear_media() {
    #[cfg(target_os = "macos")]
    {haiku_macos::system::shutdown_async();haiku_macos::desktop_lyrics_api::hide();}
    #[cfg(any(all(target_os = "linux", not(target_env = "ohos")), target_os = "windows"))]
    desktop_lyrics_window::hide();
    #[cfg(target_env = "ohos")]
    media_harmonyos::clear();
}

/// Install the Core durability barrier even when no media session has ever existed.
pub(crate) fn install_exit_hook() {
    #[cfg(target_os = "macos")]
    haiku_macos::lifecycle::set_exit_handler(crate::exit::on_exit);
}
