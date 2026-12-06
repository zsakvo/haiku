//! Native Core and playback surfaces; retained shell navigation lives in TSX.
use nsh_core::prelude::*;
mod core;
mod backup;
mod sync;
mod command_keyboard;
mod exit;
mod collections;
mod favorite_refresh;
mod scrape_service;
mod download_service;
mod downloads;
mod scrape;
mod activity;
mod audiobooks;
mod library;
mod lyrics_view;
mod lyrics;
mod now_playing;
mod now_playing_controls;
mod platform;
mod player_controls;
mod player_dock;
mod player_popovers;
mod player_theme;
mod plugins;
mod sources;
mod discovery;
mod plugin_tools;
mod plugin_workspace;
mod presentation;
mod seek_bar;
mod progress_ring;
mod settings;
mod shortcuts;
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
mod menubar;
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
mod desktop_lyrics;
mod track_list;
mod track_source;
pub use core::{Core, CoreBridge};
pub use command_keyboard::CommandKeyboard;
pub use now_playing::NowPlaying;
pub use player_dock::PlayerDock;
pub use lyrics_view::NowPlayingLyrics;
pub use seek_bar::{NowPlayingSeekBar, SeekBar};
mod mobile_poster;
pub use mobile_poster::NowPlayingArtwork;
pub use mobile_poster::NowPlayingBackdrop;
pub use progress_ring::ProgressRing;
pub use track_list::TrackList;

/// Platform leaves are registered before the NSH surface is loaded.
#[native_components(macos)]
fn native_views(components: &nsh_platform_macos::Components) {
    haiku_macos::glass::register(components);
    haiku_macos::karaoke::register(components);
    haiku_macos::player_popover::register(components);
}

#[cfg(target_os = "android")]
mod android_awake;

/// A visible Android playback surface can request that its window stay awake.
#[native_components(android)]
fn android_views(components: &nsh::Components) {
    android_awake::register(components);
}

/// The native API imported by the TSX entry.
#[native_module("haiku/native")]
fn native(registry: &mut Registry) {
    registry.assets(assets!());
    // In addition to embedded first-launch installation bytes, ship readable
    // plugin resources through NSH's asset collector. As with `assets!`, the
    // source path is kept only where NSH reads it (development builds and the
    // declarations build that collects assets), so a packaged binary carries
    // no path of the machine that built it.
    macro_rules! plugin_asset {
        ($path:literal) => {
            nsh_core::element::AssetFile {
                uri: concat!("asset:/plugins/", $path),
                source: if cfg!(debug_assertions) || nsh_core::element::DECLARATIONS {
                    Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins/", $path))
                } else {
                    None
                },
                kind: nsh_core::element::AssetKind::File,
            }
        };
    }
    registry.assets(
        const {
            &[
            plugin_asset!("subsonic/plugin.ts"),
            plugin_asset!("subsonic/logo.png"),
            plugin_asset!("subsonic/fixtures/contract.json"),
            plugin_asset!("feiniu/plugin.ts"),
            plugin_asset!("feiniu/logo.png"),
            plugin_asset!("feiniu/fixtures/contract.json"),
            ]
        },
    );
    macro_rules! ui_asset {
        ($path:literal) => {
            nsh_core::element::AssetFile {
                uri: concat!("asset:/ui/", $path),
                source: if cfg!(debug_assertions) || nsh_core::element::DECLARATIONS {
                    Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/", $path))
                } else {
                    None
                },
                kind: nsh_core::element::AssetKind::File,
            }
        };
    }
    registry.assets(
        const {
            &[
            ui_asset!("player/desktop-disc.png"),
            ui_asset!("icon/toast.png"),
            ui_asset!("player/desktop-disc.NOTICE.txt"),
            ui_asset!("icons/home-simple.svg"),
            ui_asset!("icons/view-grid.svg"),
            ui_asset!("icons/antenna.svg"),
            ui_asset!("icons/search.svg"),
            ui_asset!("icons/music-double-note.svg"),
            ui_asset!("icons/heart.svg"),
            ui_asset!("icons/clock.svg"),
            ui_asset!("icons/stats-up-square.svg"),
            ui_asset!("icons/download.svg"),
            ui_asset!("icons/harmonyos-download.svg"),
            ui_asset!("icons/harmonyos-heart.svg"),
            ui_asset!("icons/harmonyos-heart-fill.svg"),
            ui_asset!("icons/harmonyos-dot-grid-1x2.svg"),
            ui_asset!("icons/settings.svg"),
            ui_asset!("icons/nav-arrow-left.svg"),
            ui_asset!("icons/nav-arrow-right.svg"),
            ui_asset!("icons/nav-arrow-down.svg"),
            ui_asset!("icons/xmark.svg"),
            ui_asset!("icons/warning-circle.svg"),
            ui_asset!("icons/plus.svg"),
            ui_asset!("icons/check.svg"),
            ui_asset!("icons/palette.svg"),
            ui_asset!("icons/user.svg"),
            ui_asset!("icons/play.svg"),
            ui_asset!("icons/pause.svg"),
            ui_asset!("icons/skip-next.svg"),
            ui_asset!("icons/skip-prev.svg"),
            ui_asset!("icons/playlist.svg"),
            ui_asset!("icons/closed-captions-tag.svg"),
            ui_asset!("icons/folder.svg"),
            ui_asset!("icons/plug-type-a.svg"),
            ui_asset!("icons/refresh-double.svg"),
            ui_asset!("icons/key-command.svg"),
            ui_asset!("icons/code-brackets.svg"),
            ui_asset!("icons/edit-pencil.svg"),
            ui_asset!("icons/trash.svg"),
            ui_asset!("icons/minus.svg"),
            ui_asset!("icons/square.svg"),
            ui_asset!("icons/now-playing.svg"),
            ]
        },
    );
    registry.class::<Core>();
    registry.register::<CommandKeyboard>();
    registry.register::<TrackList>();
    registry.register::<SeekBar>();
    registry.register::<ProgressRing>();
    registry.register::<NowPlayingLyrics>();
    registry.register::<NowPlayingSeekBar>();
    registry.register::<NowPlayingArtwork>();
    registry.register::<NowPlayingBackdrop>();
    registry.register::<PlayerDock>();
    registry.register::<NowPlaying>();
}
