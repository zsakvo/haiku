//! Media sessions follow the native controller even when the UI runtime sleeps.
#[cfg(target_os = "android")]
use super::media_android as platform;
#[cfg(target_os = "ios")]
use super::media_ios as platform;
#[cfg(target_env = "ohos")]
use super::media_harmonyos as platform;
use super::media_session::{Snapshot, art_key, key, thumbnail, thumbnail_path};
use crate::core::CoreBridge;
use futures::future::{BoxFuture, pending};
use haiku_playback::{Command, Status};
use std::sync::Mutex;
use tokio::sync::mpsc;

static COMMANDS: Mutex<Option<mpsc::UnboundedSender<Command>>> = Mutex::new(None);

pub(super) fn dispatch(command: Command) -> bool {
    COMMANDS
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|tx| tx.send(command).is_ok())
}

pub(super) fn initialize(bridge: &CoreBridge) {
    let (tx, mut commands) = mpsc::unbounded_channel();
    let controller = bridge.controller.clone();
    let host = bridge.source_host.clone();
    let root = bridge.artwork_root.clone();
    let runtime = haiku_services::downloader::runtime();
    let mut states = controller.subscribe();
    *COMMANDS.lock().unwrap() = Some(tx.clone());
    runtime.spawn(async move {
        let mut last = None;
        let mut cover_key = None;
        let mut cover_path = None;
        let mut fetch: BoxFuture<'static, Option<String>> = Box::pin(pending());
        loop {
            let state = states.borrow_and_update().clone();
            let current = state.current.as_ref().filter(|_| state.status != Status::Idle);
            let identity = current.map(art_key);
            if cover_key != identity {
                cover_key = identity.clone();
                cover_path = None;
                fetch = match (current.cloned(), identity) {
                    (Some(mut track), Some(id)) => {
                        let (host, root) = (host.clone(), root.clone());
                        Box::pin(async move {
                            let cached = thumbnail_path(&root, &id);
                            if tokio::fs::try_exists(&cached).await.unwrap_or(false) {
                                return Some(cached.to_string_lossy().into_owned());
                            }
                            track.cover = crate::sources::playback_cover(&host, &track).await;
                            let original = crate::sources::artwork(host, root.clone(), track).await?;
                            tokio::task::spawn_blocking(move || thumbnail(&root, &id, &original)).await.ok()?
                        })
                    }
                    _ => Box::pin(pending()),
                };
            }
            let revision = (key(&state), cover_path.clone());
            if last.as_ref() != Some(&revision) {
                let snapshot = current.and_then(|_| Snapshot::new(&state, &controller)).map(|mut s| {
                    s.info.artwork_path = cover_path.clone();
                    s
                });
                let still_active = COMMANDS
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|active| active.same_channel(&tx));
                if !still_active {
                    break;
                }
                platform::update(snapshot);
                last = Some(revision);
            }
            tokio::select! {
                result = states.changed() => if result.is_err() { break; },
                path = &mut fetch => { cover_path = path; fetch = Box::pin(pending()); }
                command = commands.recv() => if let Some(command) = command {
                    if let Err(e) = controller.execute(command).await { log::warn!("Media command: {}", e.message); }
                }
            }
        }
        let mut active = COMMANDS.lock().unwrap();
        if active.as_ref().is_some_and(|active| active.same_channel(&tx)) {
            active.take();
            platform::update(None);
        }
    });
}
