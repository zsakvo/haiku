//! HarmonyOS 系统媒体中心（AVSession）、音频焦点打断与屏幕常亮。
use super::{
    media_mobile::dispatch,
    media_session::Snapshot,
};
use haiku_audio::ohos_output::{AudioSystemEvent, set_system_event_handler};
use haiku_playback::{Command, Status};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const BUNDLE_NAME: &CStr = c"cc.zsakvo.haiku";
const BG_AUDIO_START_EVENT: &CStr = c"cc.zsakvo.haiku.event.BG_AUDIO_START";
const BG_AUDIO_STOP_EVENT: &CStr = c"cc.zsakvo.haiku.event.BG_AUDIO_STOP";
const RTLD_LAZY: c_int = 1;

const SESSION_TYPE_AUDIO: i32 = 0;

const PLAYBACK_STATE_PLAYING: i32 = 2;
const PLAYBACK_STATE_PAUSED: i32 = 3;
const PLAYBACK_STATE_STOPPED: i32 = 6;
const PLAYBACK_STATE_ERROR: i32 = 9;
const PLAYBACK_STATE_BUFFERING: i32 = 11;

const CONTROL_CMD_PLAY: i32 = 0;
const CONTROL_CMD_PAUSE: i32 = 1;
const CONTROL_CMD_STOP: i32 = 2;
const CONTROL_CMD_PLAY_NEXT: i32 = 3;
const CONTROL_CMD_PLAY_PREVIOUS: i32 = 4;

const AV_SESSION_ERR_SUCCESS: i32 = 0;
const AVSESSION_CALLBACK_RESULT_SUCCESS: i32 = 0;
const AVMETADATA_SUCCESS: i32 = 0;

#[repr(C)]
struct OH_AVSession {
    _private: [u8; 0],
}

#[repr(C)]
struct OH_AVMetadataBuilder {
    _private: [u8; 0],
}

#[repr(C)]
struct OH_AVMetadata {
    _private: [u8; 0],
}

#[repr(C)]
struct AVSession_PlaybackPosition {
    elapsed_time: i64,
    update_time: i64,
}

type OnCommandCallback =
    extern "C" fn(session: *mut OH_AVSession, command: i32, user_data: *mut c_void) -> i32;
type OnSeekCallback =
    extern "C" fn(session: *mut OH_AVSession, seek_time_ms: u64, user_data: *mut c_void) -> i32;

#[link(name = "ohavsession")]
unsafe extern "C" {
    fn OH_AVSession_Create(
        session_type: i32,
        session_tag: *const c_char,
        bundle_name: *const c_char,
        ability_name: *const c_char,
        avsession: *mut *mut OH_AVSession,
    ) -> i32;
    fn OH_AVSession_Destroy(avsession: *mut OH_AVSession) -> i32;
    fn OH_AVSession_Activate(avsession: *mut OH_AVSession) -> i32;
    fn OH_AVSession_Deactivate(avsession: *mut OH_AVSession) -> i32;
    fn OH_AVSession_SetAVMetadata(
        avsession: *mut OH_AVSession,
        avmetadata: *mut OH_AVMetadata,
    ) -> i32;
    fn OH_AVSession_SetPlaybackState(avsession: *mut OH_AVSession, playback_state: i32) -> i32;
    fn OH_AVSession_SetPlaybackPosition(
        avsession: *mut OH_AVSession,
        playback_position: *mut AVSession_PlaybackPosition,
    ) -> i32;
    fn OH_AVSession_RegisterCommandCallback(
        avsession: *mut OH_AVSession,
        command: i32,
        callback: OnCommandCallback,
        user_data: *mut c_void,
    ) -> i32;
    fn OH_AVSession_RegisterSeekCallback(
        avsession: *mut OH_AVSession,
        callback: OnSeekCallback,
        user_data: *mut c_void,
    ) -> i32;

    fn OH_AVMetadataBuilder_Create(builder: *mut *mut OH_AVMetadataBuilder) -> i32;
    fn OH_AVMetadataBuilder_Destroy(builder: *mut OH_AVMetadataBuilder) -> i32;
    fn OH_AVMetadataBuilder_SetAssetId(
        builder: *mut OH_AVMetadataBuilder,
        asset_id: *const c_char,
    ) -> i32;
    fn OH_AVMetadataBuilder_SetTitle(
        builder: *mut OH_AVMetadataBuilder,
        title: *const c_char,
    ) -> i32;
    fn OH_AVMetadataBuilder_SetArtist(
        builder: *mut OH_AVMetadataBuilder,
        artist: *const c_char,
    ) -> i32;
    fn OH_AVMetadataBuilder_SetAlbum(
        builder: *mut OH_AVMetadataBuilder,
        album: *const c_char,
    ) -> i32;
    fn OH_AVMetadataBuilder_SetDuration(
        builder: *mut OH_AVMetadataBuilder,
        duration_ms: i64,
    ) -> i32;
    fn OH_AVMetadataBuilder_SetMediaImageUri(
        builder: *mut OH_AVMetadataBuilder,
        media_image_uri: *const c_char,
    ) -> i32;
    fn OH_AVMetadataBuilder_GenerateAVMetadata(
        builder: *mut OH_AVMetadataBuilder,
        avmetadata: *mut *mut OH_AVMetadata,
    ) -> i32;
    fn OH_AVMetadata_Destroy(avmetadata: *mut OH_AVMetadata) -> i32;
}

#[link(name = "native_window_manager")]
unsafe extern "C" {
    fn OH_WindowManager_SetWindowKeepScreenOn(window_id: i32, is_keep_screen_on: bool) -> i32;
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

#[repr(C)]
struct CommonEventPublishInfo {
    _private: [u8; 0],
}

type CreatePublishInfoFn = unsafe extern "C" fn(ordered: bool) -> *mut CommonEventPublishInfo;
type SetPublishInfoBundleNameFn =
    unsafe extern "C" fn(info: *mut CommonEventPublishInfo, bundle_name: *const c_char) -> i32;
type PublishWithInfoFn =
    unsafe extern "C" fn(event: *const c_char, info: *const CommonEventPublishInfo) -> i32;
type DestroyPublishInfoFn = unsafe extern "C" fn(info: *mut CommonEventPublishInfo);

struct CommonEventApi {
    create_publish_info: CreatePublishInfoFn,
    set_bundle_name: SetPublishInfoBundleNameFn,
    publish_with_info: PublishWithInfoFn,
    destroy_publish_info: DestroyPublishInfoFn,
}

static COMMON_EVENT_API: OnceLock<Option<CommonEventApi>> = OnceLock::new();
static BG_AUDIO_REQUESTED: AtomicBool = AtomicBool::new(false);

fn common_event_api() -> Option<&'static CommonEventApi> {
    // OpenHarmony C NDK 仅在 API 18+ 暴露 CommonEvent 发布接口，通过动态加载避免旧系统链接失败。
    COMMON_EVENT_API
        .get_or_init(|| unsafe {
            let lib = dlopen(c"libohcommonevent.so".as_ptr(), RTLD_LAZY);
            if lib.is_null() {
                return None;
            }
            let create = dlsym(lib, c"OH_CommonEvent_CreatePublishInfo".as_ptr());
            let set_bundle = dlsym(lib, c"OH_CommonEvent_SetPublishInfoBundleName".as_ptr());
            let publish = dlsym(lib, c"OH_CommonEvent_PublishWithInfo".as_ptr());
            let destroy = dlsym(lib, c"OH_CommonEvent_DestroyPublishInfo".as_ptr());
            if create.is_null() || set_bundle.is_null() || publish.is_null() || destroy.is_null() {
                return None;
            }
            Some(CommonEventApi {
                create_publish_info: std::mem::transmute::<*mut c_void, CreatePublishInfoFn>(create),
                set_bundle_name: std::mem::transmute::<*mut c_void, SetPublishInfoBundleNameFn>(
                    set_bundle,
                ),
                publish_with_info: std::mem::transmute::<*mut c_void, PublishWithInfoFn>(publish),
                destroy_publish_info: std::mem::transmute::<*mut c_void, DestroyPublishInfoFn>(
                    destroy,
                ),
            })
        })
        .as_ref()
}

fn set_background_audio_running(active: bool) {
    if BG_AUDIO_REQUESTED.swap(active, Ordering::Relaxed) == active {
        return;
    }
    let Some(api) = common_event_api() else {
        log::warn!("HarmonyOS CommonEvent publish API unavailable");
        return;
    };
    let event = if active {
        BG_AUDIO_START_EVENT
    } else {
        BG_AUDIO_STOP_EVENT
    };
    unsafe {
        let info = (api.create_publish_info)(false);
        if info.is_null() {
            log::warn!("HarmonyOS CommonEvent CreatePublishInfo failed");
            return;
        }
        let _ = (api.set_bundle_name)(info, BUNDLE_NAME.as_ptr());
        let rc = (api.publish_with_info)(event.as_ptr(), info);
        (api.destroy_publish_info)(info);
        if rc != 0 {
            log::warn!("HarmonyOS CommonEvent publish({active}) failed: {rc}");
        }
    }
}

struct SessionSlot {
    handle: *mut OH_AVSession,
    active: bool,
}

// SAFETY: `OH_AVSession` 句柄只在 `SESSION` 互斥锁保护下访问。
unsafe impl Send for SessionSlot {}

static SESSION: Mutex<Option<SessionSlot>> = Mutex::new(None);

extern "C" fn on_command(
    _session: *mut OH_AVSession,
    command: i32,
    _user_data: *mut c_void,
) -> i32 {
    let cmd = match command {
        CONTROL_CMD_PLAY => Command::Resume,
        CONTROL_CMD_PAUSE => Command::Pause,
        CONTROL_CMD_STOP => Command::Stop,
        CONTROL_CMD_PLAY_NEXT => Command::Next,
        CONTROL_CMD_PLAY_PREVIOUS => Command::Previous,
        _ => return AVSESSION_CALLBACK_RESULT_SUCCESS,
    };
    dispatch(cmd);
    AVSESSION_CALLBACK_RESULT_SUCCESS
}

extern "C" fn on_seek(
    _session: *mut OH_AVSession,
    seek_time_ms: u64,
    _user_data: *mut c_void,
) -> i32 {
    dispatch(Command::Seek(seek_time_ms as f64 / 1000.0));
    AVSESSION_CALLBACK_RESULT_SUCCESS
}

fn cstring_lossy(value: &str) -> CString {
    CString::new(value.replace('\0', "")).expect("nul bytes stripped")
}

fn ensure_session(slot: &mut Option<SessionSlot>) -> Option<&mut SessionSlot> {
    if slot.is_none() {
        let mut handle: *mut OH_AVSession = ptr::null_mut();
        // SAFETY: 静态 NUL 结尾字面量与标准 AVSession 创建序列。
        let rc = unsafe {
            OH_AVSession_Create(
                SESSION_TYPE_AUDIO,
                c"Haiku".as_ptr(),
                c"cc.zsakvo.haiku".as_ptr(),
                c"EntryAbility".as_ptr(),
                &mut handle,
            )
        };
        if rc != AV_SESSION_ERR_SUCCESS || handle.is_null() {
            log::warn!("HarmonyOS AVSession create failed: {rc}");
            return None;
        }
        unsafe {
            for cmd in [
                CONTROL_CMD_PLAY,
                CONTROL_CMD_PAUSE,
                CONTROL_CMD_STOP,
                CONTROL_CMD_PLAY_NEXT,
                CONTROL_CMD_PLAY_PREVIOUS,
            ] {
                let _ = OH_AVSession_RegisterCommandCallback(handle, cmd, on_command, ptr::null_mut());
            }
            let _ = OH_AVSession_RegisterSeekCallback(handle, on_seek, ptr::null_mut());
        }
        *slot = Some(SessionSlot {
            handle,
            active: false,
        });
    }
    slot.as_mut()
}

pub(super) fn install_audio_events() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        set_system_event_handler(|event| {
            let cmd = match event {
                AudioSystemEvent::InterruptPause => Command::Interrupt,
                AudioSystemEvent::InterruptResume => Command::EndInterruption(true),
                AudioSystemEvent::Duck(active) => Command::Duck(active),
                AudioSystemEvent::DeviceUnavailable => Command::Pause,
            };
            dispatch(cmd);
        });
    });
}

pub(super) fn set_keep_screen_on(active: bool) {
    // SAFETY: `window_id = 0` 指向默认主窗口；失败时返回错误码，不崩溃。
    let rc = unsafe { OH_WindowManager_SetWindowKeepScreenOn(0, active) };
    if rc != 0 {
        log::debug!("HarmonyOS SetWindowKeepScreenOn({active}) returned {rc}");
    }
}

pub(super) fn update(snapshot: Option<Snapshot>) {
    let mut guard = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let Some(snapshot) = snapshot else {
        if let Some(session) = guard.as_mut() {
            unsafe {
                let _ = OH_AVSession_SetPlaybackState(session.handle, PLAYBACK_STATE_STOPPED);
                if session.active {
                    let _ = OH_AVSession_Deactivate(session.handle);
                    session.active = false;
                }
            }
        }
        drop(guard);
        set_background_audio_running(false);
        return;
    };

    let Some(session) = ensure_session(&mut guard) else {
        return;
    };

    let status = snapshot.status;
    let info = snapshot.at_delivery();

    let mut builder: *mut OH_AVMetadataBuilder = ptr::null_mut();
    let create_rc = unsafe { OH_AVMetadataBuilder_Create(&mut builder) };
    if create_rc == AVMETADATA_SUCCESS && !builder.is_null() {
        let asset_id = cstring_lossy(&format!("{}|{}|{}", info.title, info.artist, info.album));
        let title = cstring_lossy(&info.title);
        let artist = cstring_lossy(&info.artist);
        let album = cstring_lossy(&info.album);
        let duration_ms = (info.duration.max(0.0) * 1000.0).round() as i64;
        unsafe {
            let _ = OH_AVMetadataBuilder_SetAssetId(builder, asset_id.as_ptr());
            let _ = OH_AVMetadataBuilder_SetTitle(builder, title.as_ptr());
            let _ = OH_AVMetadataBuilder_SetArtist(builder, artist.as_ptr());
            let _ = OH_AVMetadataBuilder_SetAlbum(builder, album.as_ptr());
            let _ = OH_AVMetadataBuilder_SetDuration(builder, duration_ms);
            if let Some(path) = info.artwork_path.as_deref() {
                let uri = if path.contains("://") {
                    path.to_owned()
                } else {
                    format!("file://{path}")
                };
                let uri = cstring_lossy(&uri);
                let _ = OH_AVMetadataBuilder_SetMediaImageUri(builder, uri.as_ptr());
            }
            let mut metadata: *mut OH_AVMetadata = ptr::null_mut();
            if OH_AVMetadataBuilder_GenerateAVMetadata(builder, &mut metadata) == AVMETADATA_SUCCESS
                && !metadata.is_null()
            {
                let _ = OH_AVSession_SetAVMetadata(session.handle, metadata);
                let _ = OH_AVMetadata_Destroy(metadata);
            }
            let _ = OH_AVMetadataBuilder_Destroy(builder);
        }
    }

    let playback_state = match status {
        Status::Loading => PLAYBACK_STATE_BUFFERING,
        Status::Playing if info.playing => PLAYBACK_STATE_PLAYING,
        Status::Playing => PLAYBACK_STATE_BUFFERING,
        Status::Paused => PLAYBACK_STATE_PAUSED,
        Status::Idle => PLAYBACK_STATE_STOPPED,
        Status::Error => PLAYBACK_STATE_ERROR,
    };

    let update_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let mut position = AVSession_PlaybackPosition {
        elapsed_time: (info.position.max(0.0) * 1000.0).round() as i64,
        update_time,
    };

    unsafe {
        let _ = OH_AVSession_SetPlaybackState(session.handle, playback_state);
        let _ = OH_AVSession_SetPlaybackPosition(session.handle, &mut position);
        if !session.active {
            if OH_AVSession_Activate(session.handle) == AV_SESSION_ERR_SUCCESS {
                session.active = true;
            }
        }
    }
    drop(guard);
    set_background_audio_running(matches!(status, Status::Playing | Status::Loading));
}

pub(super) fn clear() {
    if let Some(session) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).take() {
        unsafe {
            if session.active {
                let _ = OH_AVSession_Deactivate(session.handle);
            }
            let _ = OH_AVSession_Destroy(session.handle);
        }
    }
    set_background_audio_running(false);
}
