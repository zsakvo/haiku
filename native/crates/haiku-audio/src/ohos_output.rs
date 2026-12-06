//! HarmonyOS / OpenHarmony 音频输出后端：基于 NDK OHAudio（`libohaudio.so`）。
//!
//! 为 `player.rs` 提供与 `rodio::Sink` / `cpal` 相同的最小输出契约：
//! 48kHz 立体声流、无缝串联队列、线性重采样、音量、暂停/恢复、seek、
//! 位置统计，以及系统音频焦点打断 / 耳机拔出 / 服务端错误回调。

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::player::OutputNotice;

const OUTPUT_SAMPLE_RATE: u32 = 48_000;
const OUTPUT_CHANNELS: i32 = 2;

const AUDIOSTREAM_SUCCESS: i32 = 0;
const AUDIOSTREAM_ERROR_ILLEGAL_STATE: i32 = 2;
const AUDIOSTREAM_ERROR_SYSTEM: i32 = 3;
const AUDIOSTREAM_ERROR_SERVICE_DIED: i32 = 6_800_302;
const AUDIOSTREAM_TYPE_RENDERER: i32 = 1;
const AUDIOSTREAM_SAMPLE_S16LE: i32 = 1;
const AUDIOSTREAM_SAMPLE_F32LE: i32 = 4;
const AUDIOSTREAM_ENCODING_TYPE_RAW: i32 = 0;
const AUDIOSTREAM_USAGE_MUSIC: i32 = 1;
const AUDIOSTREAM_LATENCY_MODE_NORMAL: i32 = 0;

const AUDIOSTREAM_INTERRUPT_HINT_RESUME: i32 = 1;
const AUDIOSTREAM_INTERRUPT_HINT_PAUSE: i32 = 2;
const AUDIOSTREAM_INTERRUPT_HINT_STOP: i32 = 3;
const AUDIOSTREAM_INTERRUPT_HINT_DUCK: i32 = 4;
const AUDIOSTREAM_INTERRUPT_HINT_UNDUCK: i32 = 5;

const REASON_OLD_DEVICE_UNAVAILABLE: i32 = 2;
const AUDIO_DATA_CALLBACK_RESULT_VALID: i32 = 0;

#[repr(C)]
struct OH_AudioStreamBuilder {
    _private: [u8; 0],
}

#[repr(C)]
struct OH_AudioRenderer {
    _private: [u8; 0],
}

type OnWriteDataCallback = extern "C" fn(
    renderer: *mut OH_AudioRenderer,
    user_data: *mut c_void,
    audio_data: *mut c_void,
    audio_data_size: i32,
) -> i32;

type OnInterruptCallback = extern "C" fn(
    renderer: *mut OH_AudioRenderer,
    user_data: *mut c_void,
    force_type: i32,
    hint: i32,
);

type OnDeviceChangeCallback =
    extern "C" fn(renderer: *mut OH_AudioRenderer, user_data: *mut c_void, reason: i32);

type OnErrorCallback =
    extern "C" fn(renderer: *mut OH_AudioRenderer, user_data: *mut c_void, error: i32);

#[link(name = "ohaudio")]
unsafe extern "C" {
    fn OH_AudioStreamBuilder_Create(
        builder: *mut *mut OH_AudioStreamBuilder,
        stream_type: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_Destroy(builder: *mut OH_AudioStreamBuilder) -> i32;
    fn OH_AudioStreamBuilder_SetSamplingRate(
        builder: *mut OH_AudioStreamBuilder,
        rate: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetChannelCount(
        builder: *mut OH_AudioStreamBuilder,
        channel_count: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetSampleFormat(
        builder: *mut OH_AudioStreamBuilder,
        format: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetEncodingType(
        builder: *mut OH_AudioStreamBuilder,
        encoding_type: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetLatencyMode(
        builder: *mut OH_AudioStreamBuilder,
        latency_mode: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetRendererInfo(
        builder: *mut OH_AudioStreamBuilder,
        usage: i32,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetRendererWriteDataCallback(
        builder: *mut OH_AudioStreamBuilder,
        callback: OnWriteDataCallback,
        user_data: *mut c_void,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetRendererInterruptCallback(
        builder: *mut OH_AudioStreamBuilder,
        callback: OnInterruptCallback,
        user_data: *mut c_void,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetRendererOutputDeviceChangeCallback(
        builder: *mut OH_AudioStreamBuilder,
        callback: OnDeviceChangeCallback,
        user_data: *mut c_void,
    ) -> i32;
    fn OH_AudioStreamBuilder_SetRendererErrorCallback(
        builder: *mut OH_AudioStreamBuilder,
        callback: OnErrorCallback,
        user_data: *mut c_void,
    ) -> i32;
    fn OH_AudioStreamBuilder_GenerateRenderer(
        builder: *mut OH_AudioStreamBuilder,
        renderer: *mut *mut OH_AudioRenderer,
    ) -> i32;
    fn OH_AudioRenderer_Start(renderer: *mut OH_AudioRenderer) -> i32;
    fn OH_AudioRenderer_Stop(renderer: *mut OH_AudioRenderer) -> i32;
    fn OH_AudioRenderer_Release(renderer: *mut OH_AudioRenderer) -> i32;
}

/// 系统音频焦点与输出设备变更事件，转发给应用层的媒体控制中心处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSystemEvent {
    /// 被来电或其它媒体应用抢占焦点，应暂停播放。
    InterruptPause,
    /// 短暂打断结束且系统提示可恢复播放。
    InterruptResume,
    /// 需要闪避降音（`true`）或恢复原音量（`false`）。
    Duck(bool),
    /// 旧输出设备断开（如拔出耳机或断开蓝牙），应暂停播放。
    DeviceUnavailable,
}

type SystemEventHandler = Arc<dyn Fn(AudioSystemEvent) + Send + Sync>;

static SYSTEM_EVENT_HANDLER: OnceLock<Mutex<Option<SystemEventHandler>>> = OnceLock::new();

/// 注册 HarmonyOS 音频打断与设备断开事件处理器。
pub fn set_system_event_handler(handler: impl Fn(AudioSystemEvent) + Send + Sync + 'static) {
    let slot = SYSTEM_EVENT_HANDLER.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(handler));
}

fn emit_system_event(event: AudioSystemEvent) {
    let handler = SYSTEM_EVENT_HANDLER
        .get()
        .and_then(|slot| slot.lock().ok().and_then(|g| g.clone()));
    if let Some(handler) = handler {
        handler(event);
    }
}

/// `player::RingSource` 在 HarmonyOS 输出后端上的最小抽象。
pub(crate) trait OhosSource: Iterator<Item = f32> + Send {
    fn channels(&self) -> u16;
    fn sample_rate(&self) -> u32;
    fn try_seek(&mut self, pos: Duration) -> Result<(), ()>;
}

#[derive(Clone, Copy)]
enum SampleEncoding {
    F32,
    S16,
}

struct QueuedSource {
    source: Box<dyn OhosSource>,
    channels: usize,
    sample_rate: u32,
    seek_base_ms: u64,
    consumed_frames: u64,
    phase: f64,
    prev: [f32; 2],
    next: [f32; 2],
    has_next: bool,
    initialized: bool,
}

impl QueuedSource {
    fn new(source: Box<dyn OhosSource>) -> Self {
        let channels = source.channels().max(1) as usize;
        let sample_rate = source.sample_rate().max(1);
        Self {
            source,
            channels,
            sample_rate,
            seek_base_ms: 0,
            consumed_frames: 0,
            phase: 0.0,
            prev: [0.0; 2],
            next: [0.0; 2],
            has_next: false,
            initialized: false,
        }
    }

    fn read_stereo_frame(&mut self) -> Option<[f32; 2]> {
        let first = self.source.next()?;
        let frame = match self.channels {
            1 => [first, first],
            2 => [first, self.source.next().unwrap_or(0.0)],
            n => {
                let second = self.source.next().unwrap_or(0.0);
                for _ in 2..n {
                    let _ = self.source.next();
                }
                [first, second]
            }
        };
        self.consumed_frames += 1;
        Some(frame)
    }

    fn next_output_frame(&mut self) -> Option<[f32; 2]> {
        if self.sample_rate == OUTPUT_SAMPLE_RATE {
            return self.read_stereo_frame();
        }
        if !self.initialized {
            self.initialized = true;
            self.prev = self.read_stereo_frame()?;
            if let Some(frame) = self.read_stereo_frame() {
                self.next = frame;
                self.has_next = true;
            } else {
                self.next = self.prev;
                self.has_next = false;
            }
            self.phase = 0.0;
        }
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            if !self.has_next {
                return None;
            }
            self.prev = self.next;
            if let Some(frame) = self.read_stereo_frame() {
                self.next = frame;
                self.has_next = true;
            } else {
                self.next = self.prev;
                self.has_next = false;
            }
        }
        let frac = self.phase as f32;
        let out = [
            self.prev[0] + (self.next[0] - self.prev[0]) * frac,
            self.prev[1] + (self.next[1] - self.prev[1]) * frac,
        ];
        self.phase += self.sample_rate as f64 / OUTPUT_SAMPLE_RATE as f64;
        Some(out)
    }

    fn position_ms(&self) -> u64 {
        let elapsed_ms = (self.consumed_frames.saturating_mul(1000)) / u64::from(self.sample_rate);
        self.seek_base_ms.saturating_add(elapsed_ms)
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), ()> {
        self.source.try_seek(pos)?;
        self.seek_base_ms = pos.as_millis() as u64;
        self.consumed_frames = 0;
        self.phase = 0.0;
        self.initialized = false;
        self.has_next = false;
        Ok(())
    }
}

struct SinkInner {
    queue: Mutex<VecDeque<QueuedSource>>,
    paused: AtomicBool,
    stopped: AtomicBool,
    volume_bits: AtomicU32,
    pos_ms: AtomicU64,
}

impl SinkInner {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            volume_bits: AtomicU32::new(1.0_f32.to_bits()),
            pos_ms: AtomicU64::new(0),
        }
    }

    fn render_frames(&self, out: &mut [[f32; 2]]) {
        if self.stopped.load(Ordering::Acquire) || self.paused.load(Ordering::Acquire) {
            out.fill([0.0; 2]);
            return;
        }
        let volume = f32::from_bits(self.volume_bits.load(Ordering::Relaxed));
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        for frame in out.iter_mut() {
            loop {
                let Some(front) = queue.front_mut() else {
                    *frame = [0.0; 2];
                    break;
                };
                if let Some(sample) = front.next_output_frame() {
                    *frame = [sample[0] * volume, sample[1] * volume];
                    break;
                }
                queue.pop_front();
                self.pos_ms.store(0, Ordering::Release);
            }
        }
        if let Some(front) = queue.front() {
            self.pos_ms.store(front.position_ms(), Ordering::Release);
        }
    }
}

/// HarmonyOS 上的播放通道，对外方法签名与 `player.rs` 使用的 `rodio::Sink` 子集一致。
pub(crate) struct OhosSink {
    inner: Arc<SinkInner>,
    slot_active: Arc<Mutex<Option<Arc<SinkInner>>>>,
}

impl OhosSink {
    pub(crate) fn set_volume(&self, volume: f32) {
        self.inner
            .volume_bits
            .store(volume.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn append<S: OhosSource + 'static>(&self, source: S) {
        let mut queue = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.push_back(QueuedSource::new(Box::new(source)));
    }

    pub(crate) fn pause(&self) {
        self.inner.paused.store(true, Ordering::Release);
    }

    pub(crate) fn play(&self) {
        self.inner.paused.store(false, Ordering::Release);
    }

    pub(crate) fn stop(&self) {
        self.inner.stopped.store(true, Ordering::Release);
        self.inner
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let mut active = self.slot_active.lock().unwrap_or_else(|e| e.into_inner());
        if active
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.inner))
        {
            *active = None;
        }
    }

    pub(crate) fn try_seek(&self, pos: Duration) -> Result<(), ()> {
        let mut queue = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
        let Some(front) = queue.front_mut() else {
            return Err(());
        };
        front.try_seek(pos)?;
        self.inner
            .pos_ms
            .store(front.position_ms(), Ordering::Release);
        Ok(())
    }

    pub(crate) fn get_pos(&self) -> Duration {
        Duration::from_millis(self.inner.pos_ms.load(Ordering::Acquire))
    }

    pub(crate) fn empty(&self) -> bool {
        self.inner
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }
}

impl Drop for OhosSink {
    fn drop(&mut self) {
        self.stop();
    }
}

struct CallbackCtx {
    active_sink: Arc<Mutex<Option<Arc<SinkInner>>>>,
    encoding: SampleEncoding,
    dead: Arc<AtomicBool>,
    notices: Sender<OutputNotice>,
}

extern "C" fn on_write_data(
    _renderer: *mut OH_AudioRenderer,
    user_data: *mut c_void,
    audio_data: *mut c_void,
    audio_data_size: i32,
) -> i32 {
    if user_data.is_null() || audio_data.is_null() || audio_data_size <= 0 {
        return AUDIO_DATA_CALLBACK_RESULT_VALID;
    }
    // SAFETY: `user_data` 在 `OH_AudioRenderer_Release` 之后才释放，回调期内有效。
    let ctx = unsafe { &*(user_data as *const CallbackCtx) };
    let sink = ctx
        .active_sink
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let byte_len = audio_data_size as usize;
    match ctx.encoding {
        SampleEncoding::F32 => {
            let frames = byte_len / (std::mem::size_of::<f32>() * 2);
            // SAFETY: OHAudio 按声道与采样格式分配了 `audio_data_size` 字节的可写缓冲。
            let out = unsafe { std::slice::from_raw_parts_mut(audio_data.cast::<[f32; 2]>(), frames) };
            match sink {
                Some(sink) => sink.render_frames(out),
                None => out.fill([0.0; 2]),
            }
        }
        SampleEncoding::S16 => {
            let frames = byte_len / (std::mem::size_of::<i16>() * 2);
            let mut scratch = vec![[0.0_f32; 2]; frames];
            if let Some(sink) = sink {
                sink.render_frames(&mut scratch);
            }
            // SAFETY: OHAudio 按 S16LE 立体声分配了 `audio_data_size` 字节的可写缓冲。
            let out = unsafe { std::slice::from_raw_parts_mut(audio_data.cast::<[i16; 2]>(), frames) };
            for (dst, src) in out.iter_mut().zip(scratch.iter()) {
                dst[0] = (src[0].clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                dst[1] = (src[1].clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
            }
        }
    }
    AUDIO_DATA_CALLBACK_RESULT_VALID
}

extern "C" fn on_interrupt(
    _renderer: *mut OH_AudioRenderer,
    _user_data: *mut c_void,
    _force_type: i32,
    hint: i32,
) {
    match hint {
        AUDIOSTREAM_INTERRUPT_HINT_PAUSE | AUDIOSTREAM_INTERRUPT_HINT_STOP => {
            emit_system_event(AudioSystemEvent::InterruptPause);
        }
        AUDIOSTREAM_INTERRUPT_HINT_RESUME => {
            emit_system_event(AudioSystemEvent::InterruptResume);
        }
        AUDIOSTREAM_INTERRUPT_HINT_DUCK => {
            emit_system_event(AudioSystemEvent::Duck(true));
        }
        AUDIOSTREAM_INTERRUPT_HINT_UNDUCK => {
            emit_system_event(AudioSystemEvent::Duck(false));
        }
        _ => {}
    }
}

extern "C" fn on_device_change(
    _renderer: *mut OH_AudioRenderer,
    _user_data: *mut c_void,
    reason: i32,
) {
    if reason == REASON_OLD_DEVICE_UNAVAILABLE {
        emit_system_event(AudioSystemEvent::DeviceUnavailable);
    }
}

extern "C" fn on_error(_renderer: *mut OH_AudioRenderer, user_data: *mut c_void, error: i32) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: `user_data` 在 renderer 释放前一直有效。
    let ctx = unsafe { &*(user_data as *const CallbackCtx) };
    if matches!(
        error,
        AUDIOSTREAM_ERROR_ILLEGAL_STATE
            | AUDIOSTREAM_ERROR_SYSTEM
            | AUDIOSTREAM_ERROR_SERVICE_DIED
    ) {
        ctx.dead.store(true, Ordering::Release);
        let _ = ctx
            .notices
            .send(OutputNotice::Lost(format!("OHAudio 输出流异常 (code {error})")));
    } else {
        let _ = ctx
            .notices
            .send(OutputNotice::Warning(format!("OHAudio 输出流警告 (code {error})")));
    }
}

pub(crate) struct OutputSlot {
    renderer: *mut OH_AudioRenderer,
    user_data: *mut CallbackCtx,
    active_sink: Arc<Mutex<Option<Arc<SinkInner>>>>,
    dead: Arc<AtomicBool>,
}

impl OutputSlot {
    pub(crate) fn is_alive(&self) -> bool {
        !self.dead.load(Ordering::Acquire)
    }
}

impl Drop for OutputSlot {
    fn drop(&mut self) {
        // SAFETY: 先停止并释放 OHAudio renderer，确保所有回调已结束，再回收 user_data。
        unsafe {
            let _ = OH_AudioRenderer_Stop(self.renderer);
            let _ = OH_AudioRenderer_Release(self.renderer);
            drop(Box::from_raw(self.user_data));
        }
    }
}

fn try_open_with_encoding(
    encoding: SampleEncoding,
    notices: &Sender<OutputNotice>,
) -> Result<OutputSlot, String> {
    let mut builder: *mut OH_AudioStreamBuilder = ptr::null_mut();
    // SAFETY: 标准 OHAudio C API 建流顺序。
    let rc = unsafe { OH_AudioStreamBuilder_Create(&mut builder, AUDIOSTREAM_TYPE_RENDERER) };
    if rc != AUDIOSTREAM_SUCCESS || builder.is_null() {
        return Err(format!("无法创建 OHAudio StreamBuilder (code {rc})"));
    }

    let sample_format = match encoding {
        SampleEncoding::F32 => AUDIOSTREAM_SAMPLE_F32LE,
        SampleEncoding::S16 => AUDIOSTREAM_SAMPLE_S16LE,
    };

    let active_sink = Arc::new(Mutex::new(None));
    let dead = Arc::new(AtomicBool::new(false));
    let user_data = Box::into_raw(Box::new(CallbackCtx {
        active_sink: active_sink.clone(),
        encoding,
        dead: dead.clone(),
        notices: notices.clone(),
    }));

    let setup_result = unsafe {
        let mut status = OH_AudioStreamBuilder_SetSamplingRate(builder, OUTPUT_SAMPLE_RATE as i32);
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetChannelCount(builder, OUTPUT_CHANNELS);
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetSampleFormat(builder, sample_format);
        }
        if status == AUDIOSTREAM_SUCCESS {
            status =
                OH_AudioStreamBuilder_SetEncodingType(builder, AUDIOSTREAM_ENCODING_TYPE_RAW);
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetLatencyMode(builder, AUDIOSTREAM_LATENCY_MODE_NORMAL);
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetRendererInfo(builder, AUDIOSTREAM_USAGE_MUSIC);
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetRendererWriteDataCallback(
                builder,
                on_write_data,
                user_data.cast(),
            );
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetRendererInterruptCallback(
                builder,
                on_interrupt,
                user_data.cast(),
            );
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetRendererOutputDeviceChangeCallback(
                builder,
                on_device_change,
                user_data.cast(),
            );
        }
        if status == AUDIOSTREAM_SUCCESS {
            status = OH_AudioStreamBuilder_SetRendererErrorCallback(
                builder,
                on_error,
                user_data.cast(),
            );
        }
        status
    };

    if setup_result != AUDIOSTREAM_SUCCESS {
        unsafe {
            let _ = OH_AudioStreamBuilder_Destroy(builder);
            drop(Box::from_raw(user_data));
        }
        return Err(format!("配置 OHAudio 输出流失败 (code {setup_result})"));
    }

    let mut renderer: *mut OH_AudioRenderer = ptr::null_mut();
    let gen_rc = unsafe { OH_AudioStreamBuilder_GenerateRenderer(builder, &mut renderer) };
    unsafe {
        let _ = OH_AudioStreamBuilder_Destroy(builder);
    }
    if gen_rc != AUDIOSTREAM_SUCCESS || renderer.is_null() {
        unsafe {
            drop(Box::from_raw(user_data));
        }
        return Err(format!("创建 OHAudioRenderer 失败 (code {gen_rc})"));
    }

    let start_rc = unsafe { OH_AudioRenderer_Start(renderer) };
    if start_rc != AUDIOSTREAM_SUCCESS {
        unsafe {
            let _ = OH_AudioRenderer_Release(renderer);
            drop(Box::from_raw(user_data));
        }
        return Err(format!("启动 OHAudioRenderer 失败 (code {start_rc})"));
    }

    Ok(OutputSlot {
        renderer,
        user_data,
        active_sink,
        dead,
    })
}

pub(crate) fn open_output(notices: &Sender<OutputNotice>) -> Result<OutputSlot, String> {
    try_open_with_encoding(SampleEncoding::F32, notices)
        .or_else(|_| try_open_with_encoding(SampleEncoding::S16, notices))
}

pub(crate) fn new_sink(slot: &OutputSlot) -> OhosSink {
    let inner = Arc::new(SinkInner::new());
    *slot.active_sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(inner.clone());
    OhosSink {
        inner,
        slot_active: slot.active_sink.clone(),
    }
}
