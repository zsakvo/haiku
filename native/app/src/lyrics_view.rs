//! Only the current timed row owns highlight layers; all other rows are whole text.
use crate::presentation::Presentation;
use haiku_lyrics::Lyrics;
use haiku_macos::karaoke::Clock;
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};
use nsh_core::time::{Instant, now};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc, sync::Arc, time::Duration};

/// Mobile lyrics up to this line count render inside a plain native `scroll()` so every row's
/// height is measured once up front and Android never receives mid-scroll `ScrollBy` anchoring
/// teleports when unmeasured multi-line lyrics enter the overscan window.
const MOBILE_STATIC_SCROLL_LIMIT: usize = 200;

/// Visual scale for inactive mobile lyric lines relative to the active layout size (`24pt * 0.84 ≈ 20.16pt`).
/// Using a GPU transform instead of changing font size keeps every row's laid-out height invariant
/// across active-line transitions, eliminating mid-scroll text reflow jumps.
const MOBILE_INACTIVE_SCALE: f32 = 0.84;

/// Easing curve shared by mobile active-line scroll glides and scale blooms.
const MOBILE_FOLLOW_BEZIER: (f32, f32, f32, f32) = (0.22, 1.0, 0.36, 1.0);

/// Evaluates the CSS cubic-bezier `(x1, y1, x2, y2)` at normalized time `t` in `[0, 1]`.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t <= 0. || t >= 1. {
        return t;
    }
    let ax = 3. * x1 - 3. * x2 + 1.;
    let bx = 3. * x2 - 6. * x1;
    let cx = 3. * x1;
    let mut u = t;
    for _ in 0..5 {
        let x = ((ax * u + bx) * u + cx) * u - t;
        let dx = (3. * ax * u + 2. * bx) * u + cx;
        if dx.abs() < 1e-6 {
            break;
        }
        u = (u - x / dx).clamp(0., 1.);
    }
    let ay = 3. * y1 - 3. * y2 + 1.;
    let by = 3. * y2 - 6. * y1;
    let cy = 3. * y1;
    ((ay * u + by) * u + cy) * u
}

/// One page-owned animation; recycled or static rows register their measured geometry here.
#[derive(Clone, Copy)]
struct LyricScroll {
    list: ElementRef,
    owner: Owner,
    window_centered: bool,
    anchor: f32,
    rows: Stored<BTreeMap<u64, (Position, ElementRef)>>,
    static_rows: Stored<BTreeMap<usize, ElementRef>>,
    /// Cached `(origin_y, height)` for each static row, populated passively by `on_layout` so
    /// line-switch auto-follow starts synchronously on Frame 0 with zero `measure()` roundtrips.
    row_frames: Stored<BTreeMap<usize, (f32, f32)>>,
    viewport_height: Stored<f32>,
    content_height: Stored<f32>,
    scroll_y: Stored<f32>,
    /// Native UI-thread GPU `translateY` offset on the static content column (`target_y - visual_y -> 0`).
    follow_y: Stored<AnimatedValue>,
    /// Active native `follow_y` glide `(started, duration_s, from_offset)` for jump-free cancellation.
    follow_anim: Stored<Option<(Instant, f32, f32)>>,
    next_row: Stored<u64>,
    task: Stored<Option<Spawned<()>>>,
    active: Stored<bool>,
    quiet_until: Stored<Instant>,
}

impl LyricScroll {
    fn new(list: ElementRef, window_centered: bool) -> Self {
        Self {
            list,
            owner: Owner::current(),
            window_centered,
            anchor: 0.5,
            rows: stored(BTreeMap::new()),
            static_rows: stored(BTreeMap::new()),
            row_frames: stored(BTreeMap::new()),
            viewport_height: stored(0.),
            content_height: stored(0.),
            scroll_y: stored(0.),
            follow_y: stored(animated_value(0.)),
            follow_anim: stored(None),
            next_row: stored(0),
            task: stored(None),
            active: stored(false),
            quiet_until: stored(now()),
        }
    }

    fn follow_value(self) -> AnimatedValue {
        self.follow_y.with(|v| v.clone())
    }

    fn record_row(self, index: usize, origin_y: f32, height: f32) {
        self.row_frames.with(|rows| {
            rows.insert(index, (origin_y, height));
        });
    }

    fn set_viewport_height(self, height: f32) {
        self.viewport_height.replace(height);
    }

    fn set_content_height(self, height: f32) {
        self.content_height.replace(height);
    }

    fn set_scroll_y(self, y: f32) {
        self.scroll_y.replace(y);
    }

    fn live_follow_offset(self) -> f32 {
        let Some((started, duration, from)) = self.follow_anim.get() else {
            return 0.;
        };
        let t = (now().duration_since(started).as_secs_f32() / duration.max(1e-3)).clamp(0., 1.);
        if t >= 1. {
            self.follow_anim.replace(None);
            return 0.;
        }
        let (x1, y1, x2, y2) = MOBILE_FOLLOW_BEZIER;
        from * (1. - cubic_bezier(x1, y1, x2, y2, t))
    }

    fn max_scroll_y(self) -> f32 {
        (self.content_height.get() - self.viewport_height.get()).max(0.)
    }

    fn row(self, at: Position) -> ElementRef {
        let row = element_ref();
        let id = self.next_row.get();
        self.next_row.replace(id + 1);
        self.rows.with(|rows| rows.insert(id, (at, row)));
        cleanup(move || {
            self.rows.try_with(|rows| rows.remove(&id));
        });
        row
    }

    fn static_row(self, index: usize) -> ElementRef {
        let row = element_ref();
        self.static_rows.with(|rows| rows.insert(index, row));
        cleanup(move || {
            self.static_rows.try_with(|rows| rows.remove(&index));
            self.row_frames.try_with(|rows| rows.remove(&index));
        });
        row
    }

    fn is_animating(self) -> bool {
        self.active.get() || self.follow_anim.get().is_some()
    }

    fn cancel(self) {
        if let Some(task) = self.task.replace(None) {
            task.cancel();
        }
        let live = self.live_follow_offset();
        let had_follow = self.follow_anim.replace(None).is_some();
        if had_follow {
            self.follow_y.with(|v| v.set(0.));
            if live.abs() >= 0.5 {
                let pinned = (self.scroll_y.get() - live).clamp(0., self.max_scroll_y());
                self.list.scroll_to(point(px(0.), px(pinned)), false);
                self.scroll_y.replace(pinned);
            }
        }
        self.active.replace(false);
        self.quiet_until.replace(now());
    }

    fn is_programmatic(self) -> bool {
        self.active.get() || now() < self.quiet_until.get()
    }

    fn apply_static_target(self, target_y: f32, visual_y: f32, animated: bool) {
        let delta = target_y - visual_y;
        if animated && !reduce_motion() && delta.abs() >= 1.0 {
            // Jump the scroll viewport to `target_y` and offset the inner column by `+delta` in the
            // same atomic commit batch, then glide `translateY: delta -> 0` on the native UI thread
            // Choreographer — locked 60/120Hz with zero cross-thread `scroll_to` loop or redraws.
            let duration_ms = (360. + (delta.abs() / 600.).min(1.) * 120.).clamp(360., 480.);
            let (x1, y1, x2, y2) = MOBILE_FOLLOW_BEZIER;
            self.list.scroll_to(point(px(0.), px(target_y)), false);
            self.scroll_y.replace(target_y);
            self.quiet_until.replace(now() + Duration::from_millis(140));
            self.follow_anim
                .replace(Some((now(), duration_ms / 1000., delta)));
            self.follow_y.with(|v| {
                v.set(delta);
                let _ = v.timing(0., duration_ms, Easing::Bezier(x1, y1, x2, y2));
            });
        } else if delta.abs() >= 0.5 || self.follow_anim.get().is_some() {
            self.follow_anim.replace(None);
            self.follow_y.with(|v| v.set(0.));
            self.list.scroll_to(point(px(0.), px(target_y)), false);
            self.scroll_y.replace(target_y);
            self.quiet_until.replace(now() + Duration::from_millis(140));
        }
        self.active.replace(false);
    }

    fn locate_static(self, index: usize, animated: bool) {
        if let Some(task) = self.task.replace(None) {
            task.cancel();
        }
        let viewport_h = self.viewport_height.get();
        let content_h = self.content_height.get();
        if let Some((row_y, row_h)) = self.row_frames.with(|rows| rows.get(&index).copied())
            && viewport_h > 0.
            && content_h > 0.
        {
            let to = (viewport_h - row_h) * self.anchor;
            let target_y = (row_y - to).clamp(0., (content_h - viewport_h).max(0.));
            let visual_y = (self.scroll_y.get() - self.live_follow_offset())
                .clamp(0., (content_h - viewport_h).max(0.));
            self.apply_static_target(target_y, visual_y, animated);
            return;
        }
        // Fallback for the first mount before row `on_layout` callbacks have populated `row_frames`.
        self.active.replace(true);
        let task = self.owner.run(|| {
            spawn(async move {
                next_frame().await;
                if !self.active.get() {
                    return;
                }
                let row = self.static_rows.with(|rows| rows.get(&index).copied());
                let geometry = if let Some(row) = row {
                    let (viewport, row) = futures::join!(self.list.measure(), row.measure());
                    viewport.zip(row)
                } else {
                    None
                };
                if !self.active.get() {
                    return;
                }
                if let Some((viewport, row)) = geometry {
                    let vh = viewport.frame.size.height.0;
                    self.viewport_height.replace(vh);
                    self.record_row(index, row.frame.origin.y.0, row.frame.size.height.0);
                    let to = (vh - row.frame.size.height.0) * self.anchor;
                    let max_y = (self.content_height.get() - vh).max(0.);
                    let raw_target = (row.frame.origin.y.0 - to).max(0.);
                    let target_y = if max_y > 0. { raw_target.min(max_y) } else { raw_target };
                    let current_rel_y = row.page.y.0 - viewport.page.y.0;
                    let visual_y = (row.frame.origin.y.0 - current_rel_y).max(0.);
                    self.apply_static_target(target_y, visual_y, animated);
                } else {
                    self.active.replace(false);
                }
            })
        });
        self.task.replace(Some(task));
    }

    fn locate(self, index: usize) {
        self.cancel();
        self.active.replace(true);
        let task = self.owner.run(|| {
            spawn(async move {
                // Seeking swaps the active text renderer. Measure after its layout settles.
                next_frame().await;
                if !self.active.get() {
                    return;
                }
                next_frame().await;
                if !self.active.get() {
                    return;
                }
                let row = self.rows.with(|rows| {
                    rows.iter()
                        .find(|(_, (at, _))| at.index() == index)
                        .map(|(&id, (_, row))| (id, *row))
                });
                let geometry = if let Some((id, row)) = row {
                    let (viewport, row) = futures::join!(self.list.measure(), row.measure());
                    viewport.zip(row).filter(|_| {
                        self.rows
                            .try_with(|rows| {
                                rows.get(&id).is_some_and(|(at, _)| at.index() == index)
                            })
                            .unwrap_or(false)
                    })
                } else {
                    None
                };
                if !self.active.get() {
                    return;
                }
                if let Some((viewport, row)) = geometry.filter(|_| !reduce_motion()) {
                    let from = row.page.y.0 - viewport.page.y.0;
                    let to = if self.window_centered {
                        (window().height.0 * 0.5 - viewport.page.y.0 - row.frame.size.height.0 * 0.5)
                            .clamp(
                                0.,
                                (viewport.frame.size.height.0 - row.frame.size.height.0).max(0.),
                            )
                    } else {
                        (viewport.frame.size.height.0 - row.frame.size.height.0) * self.anchor
                    };
                    let started = now();
                    loop {
                        if !self.active.get() {
                            return;
                        }
                        let t = (now().duration_since(started).as_secs_f32() / 0.48).min(1.);
                        let eased = t * t * t * (t * (t * 6. - 15.) + 10.);
                        // Preserve the row's current visible position on the first frame.
                        // Each frame has one concrete offset, with no competing native tween.
                        self.list.scroll_to_index(
                            index as u32,
                            percentage(0.),
                            px(from + (to - from) * eased),
                            false,
                        );
                        if t >= 1. {
                            break;
                        }
                        next_frame().await;
                    }
                } else {
                    let offset = if self.window_centered {
                        self.list
                            .measure()
                            .await
                            .map(|viewport| {
                                let viewport_center =
                                    viewport.page.y.0 + viewport.frame.size.height.0 * 0.5;
                                let max_shift = viewport.frame.size.height.0 * 0.4;
                                (window().height.0 * 0.5 - viewport_center)
                                    .clamp(-max_shift, max_shift)
                            })
                            .unwrap_or(0.)
                    } else {
                        0.
                    };
                    if !self.active.get() {
                        return;
                    }
                    self.list
                        .scroll_to_index(index as u32, percentage(self.anchor), px(offset), false);
                }
                if self.active.get() {
                    self.quiet_until.replace(now() + Duration::from_millis(80));
                    self.active.replace(false);
                }
            })
        });
        self.task.replace(Some(task));
    }
}

fn line_text(lyrics: Signal<Arc<Lyrics>>, index: usize) -> String {
    lyrics.with(|l| {
        l.lines
            .get(index)
            .map(|line| line.text.clone())
            .unwrap_or_default()
    })
}

fn line_has_words(lyrics: Signal<Arc<Lyrics>>, index: usize) -> bool {
    lyrics.with(|l| {
        l.lines
            .get(index)
            .is_some_and(|line| !line.words.is_empty())
    })
}

fn line_timestamp(lyrics: Signal<Arc<Lyrics>>, index: usize) -> Option<f64> {
    lyrics.with(|l| l.lines.get(index).map(|line| line.at))
}

fn line_translation(lyrics: Signal<Arc<Lyrics>>, index: usize) -> String {
    lyrics.with(|l| {
        l.lines
            .get(index)
            .and_then(|line| line.translation.clone())
            .unwrap_or_default()
    })
}

fn line_has_translation(lyrics: Signal<Arc<Lyrics>>, index: usize) -> bool {
    lyrics.with(|l| {
        l.lines
            .get(index)
            .and_then(|line| line.translation.as_deref())
            .is_some_and(|s| !s.is_empty())
    })
}

fn line_words_json(lyrics: Signal<Arc<Lyrics>>, index: usize) -> serde_json::Value {
    lyrics.with(|l| {
        l.lines
            .get(index)
            .map(|line| json!(&line.words))
            .unwrap_or_else(|| json!([]))
    })
}

fn lyrics_edge_color(
    textures: Signal<Option<Arc<crate::mobile_poster::CoverTextures>>>,
    t: f64,
    alpha: f32,
) -> AdaptiveColor {
    if let Some(c) = textures.with(|tex| {
        tex.as_ref().map(|tex| {
            haiku_palette::mix(tex.lyrics_top, tex.lyrics_bottom, t.clamp(0., 1.))
        })
    }) {
        AdaptiveColor::from(Hsla::from(Rgba {
            r: f32::from(c.r) / 255.0,
            g: f32::from(c.g) / 255.0,
            b: f32::from(c.b) / 255.0,
            a: alpha,
        }))
    } else {
        theme()
            .color("mobile-player-lyric-surface")
            .unwrap()
            .opacity(alpha)
    }
}

type ClockKey = (u64, u64, bool, Option<usize>);

/// Deduplicate low-frequency inputs before sampling the independent position signal.
fn lyric_clock(key: impl Fn() -> ClockKey + 'static, position: Signal<f64>) -> Memo<Clock> {
    let key = computed(key);
    let revision = stored(None::<(u64, u64)>);
    let epoch = stored(0_u64);
    computed(move || {
        let (generation, seek, playing, _) = key.get();
        let next = (generation, seek);
        if revision.get().is_some_and(|old| old != next) {
            epoch.replace(epoch.get().wrapping_add(1));
        }
        revision.replace(Some(next));
        Clock {
            position: position.get_untracked(),
            playing,
            epoch: epoch.get(),
        }
    })
}

/// Unknown settings survive the durable settings flatten map.
fn player_font_from(p: &Presentation) -> SharedString {
    let configured = p.bridge.settings.with(|s| {
        s.extra
            .get("playerFont")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    });
    configured
        .unwrap_or_else(|| {
            tokens()
                .font("font-sans")
                .map(|s| s.to_string())
                .unwrap_or_else(|| "system-ui".into())
        })
        .into()
}

fn player_font() -> SharedString {
    crate::presentation::get()
        .map(|p| player_font_from(&p))
        .unwrap_or_else(|| {
            tokens()
                .font("font-sans")
                .map(|s| s.to_string())
                .unwrap_or_else(|| "system-ui".into())
                .into()
        })
}

fn native_line(
    words: impl Fn() -> serde_json::Value + 'static,
    clock: Memo<Clock>,
) -> impl IntoElement {
    let rgba = |name| {
        let c = color(theme().color(name).unwrap()).to_rgb();
        json!([c.r, c.g, c.b, c.a])
    };
    nsh_core::element::native("haiku.KaraokeLayer")
        .w_full()
        .prop("words", words)
        .prop("font", move || json!(player_font().as_ref()))
        .prop("size", move || json!(24. * nsh_core::element::font_scale()))
        .prop("weight", json!(500))
        .prop("color", move || rgba("lyric-active"))
        .prop("dim", move || rgba("lyric-inactive"))
        .prop("clock", move || json!(clock.get()))
}
/// Word-by-word highlighting runs entirely on the native UI-thread animation graph (`line_pos` +
/// paired GPU `translateX` inside an `overflow_hidden` mask) so playback causes zero 60Hz Rust
/// commits, zero Taffy layout passes, and zero `View#draw()` re-recordings.
fn karaoke_line(
    lyrics: Signal<Arc<Lyrics>>,
    clock: Memo<Clock>,
    index: impl Fn() -> usize + Copy + 'static,
    mobile: bool,
    font: Memo<SharedString>,
) -> impl IntoElement {
    let text_size = computed(move || {
        if mobile {
            player_size("mobile-player-title-size")
        } else {
            px(24.)
        }
    });
    let inactive_color = computed(move || {
        theme()
            .color(if mobile {
                "mobile-player-lyric-secondary"
            } else {
                "lyric-inactive"
            })
            .unwrap()
    });
    let active_color = computed(move || {
        theme()
            .color(if mobile {
                "mobile-player-lyric-ink"
            } else {
                "lyric-active"
            })
            .unwrap()
    });
    let weight = if mobile {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::MEDIUM
    };
    let line_pos = animated_value(0.);
    let line_bounds = computed(move || {
        lyrics.with(|l| {
            let words = l
                .lines
                .get(index())
                .map(|line| line.words.as_slice())
                .unwrap_or(&[]);
            let start = words.first().map_or(0., |w| w.start);
            let end = words.iter().fold(start, |acc, w| acc.max(w.end));
            (start, end)
        })
    });
    let line_pos_sync = line_pos.clone();
    effect(move || {
        let (start, end) = line_bounds.get();
        let c = clock.get();
        let span = (end - start).max(0.);
        let rel = (c.position - start).clamp(0., span) as f32;
        line_pos_sync.set(rel);
        if c.playing && c.position < end {
            let remaining_ms = ((end - c.position.max(start)) * 1000.).max(1.) as f32;
            let delay_ms = ((start - c.position).max(0.) * 1000.) as f32;
            let _ = line_pos_sync.timing_with(
                span as f32,
                Timing {
                    duration_ms: remaining_ms,
                    easing: Easing::Linear,
                    delay_ms,
                    frame_rate: None,
                },
            );
        }
    });
    let clamp_linear = Interpolation {
        extrapolate_left: Extrapolate::Clamp,
        extrapolate_right: Extrapolate::Clamp,
        easing: Easing::Linear,
    };
    view().flex_row().flex_wrap().child(each(
        move || {
            let line_idx = index();
            lyrics.with(|l| {
                let words = l
                    .lines
                    .get(line_idx)
                    .map(|line| line.words.as_slice())
                    .unwrap_or(&[]);
                let line_start = words.first().map_or(0., |w| w.start);
                words
                    .iter()
                    .enumerate()
                    .map(|(i, w)| {
                        let s = (w.start - line_start).max(0.) as f32;
                        let e = ((w.end - line_start) as f32).max(s + 0.001);
                        (line_idx, i, s.to_bits(), e.to_bits())
                    })
                    .collect::<Vec<_>>()
            })
        },
        |key| *key,
        move |key, _| {
            let (_, word_i, s_bits, e_bits) = key.get_untracked();
            let s = f32::from_bits(s_bits);
            let e = f32::from_bits(e_bits);
            // Start with a large fallback width so unsung words stay clipped out until `on_layout`
            // writes their exact width without triggering a second layout pass.
            let word_width = animated_value(9999.);
            let word_width_layout = word_width.clone();
            let remaining_frac = line_pos.interpolate_with(
                &[s, e],
                AnimationOutput::Numbers(vec![1., 0.]),
                clamp_linear,
            );
            let text_x = remaining_frac.mul(&word_width);
            let mask_x = text_x.mul(-1.);
            let content = move || {
                lyrics.with(|l| {
                    l.lines
                        .get(index())
                        .and_then(|l| l.words.get(word_i))
                        .map(|w| w.text.clone())
                        .unwrap_or_default()
                })
            };
            view()
                .child(
                    text(content)
                        .text_size(move || text_size.get())
                        .font_family(move || font.get())
                        .line_height(nsh_core::LineHeight::Multiple(1.4))
                        .font_weight(weight)
                        .text_color(move || inactive_color.get())
                        .on_layout(move |b: &Bounds<Points>| word_width_layout.set(b.size.width.0)),
                )
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .overflow_hidden()
                        .child(
                            view()
                                .absolute()
                                .inset_0()
                                .overflow_hidden()
                                .bind_translate_x(&mask_x)
                                .child(
                                    text(content)
                                        .number_of_lines(1_u32)
                                        .text_size(move || text_size.get())
                                        .font_family(move || font.get())
                                        .line_height(nsh_core::LineHeight::Multiple(1.4))
                                        .font_weight(weight)
                                        .text_color(move || active_color.get())
                                        .bind_translate_x(&text_x),
                                ),
                        ),
                )
        },
    ))
}
/// Virtual lyrics resume following on the first line change after manual scrolling stops.
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
pub(crate) fn lyrics_view(p: Rc<Presentation>) -> impl IntoElement {
    lyric_list(p, false)
}

fn player_size(name: &str) -> Points {
    px(theme().tokens().number(name).unwrap())
}

/// Selects the full mobile lyrics list or the one-line cover preview.
#[derive(Clone, Copy, Debug, PartialEq, Props)]
pub struct NowPlayingLyricsProps {
    /// "full" renders timed rows and "preview" renders the current line.
    pub mode: Prop<SharedString>,
}

/// Both mobile lyric surfaces observe the same Rust cursor as the desktop player.
#[component]
pub fn NowPlayingLyrics(props: NowPlayingLyricsProps) -> impl IntoElement {
    let p = crate::presentation::get().expect("Core.open before NowPlayingLyrics");
    let lyrics = p.lyrics;
    let current = p.line;
    let preview = computed(move || lyrics.with(|l| {
        let index = current.get().or_else(|| (!l.synced).then_some(0))?;
        l.lines.get(index).map(|line| line.text.clone()).filter(|line| !line.is_empty())
    }));
    let full = move || props.mode.get().as_ref() == "full";
    view().style_with(move |s| if full() { s.flex_1().min_h_0() } else { s })
        .child(when(full, move || lyric_list(p.clone(), true)))
        .child(when(move || !full() && preview.with(Option::is_some), move ||
            text(move || preview.get().unwrap_or_default())
                .mt(move || player_size("mobile-player-preview-gap"))
                .number_of_lines(1_u32).app_class("truncate text-mobile-player-lyric-secondary")
                .text_size(move || player_size("mobile-player-body-size"))))
}

fn lyric_list(p: Rc<Presentation>, mobile: bool) -> impl IntoElement {
    let lyrics = p.lyrics;
    let loading = p.lyrics_loading;
    let ai_state = p.lyrics_ai_state;
    let current = p.line;
    let textures = p.textures;
    let position = p.bridge.position;
    let state = p.bridge.state;
    let p_font = p.clone();
    let font = computed(move || player_font_from(&p_font));
    let clock = lyric_clock(
        move || {
            let s = state.get();
            (
                s.generation,
                s.timeline_revision,
                s.status == haiku_playback::Status::Playing && !s.buffering,
                current.get(),
            )
        },
        position,
    );
    let controller = p.bridge.controller.clone();
    let on_seek: Rc<dyn Fn(f64, std::rc::Rc<dyn Fn(Result<(), String>)>)> =
        Rc::new(move |timestamp, done| {
            let c = controller.clone();
            spawn(async move {
                done(
                    c.execute(haiku_playback::Command::Seek(timestamp))
                        .await
                        .map_err(|e| e.to_string()),
                );
            });
        });
    lyric_list_body(
        LyricListInputs {
            lyrics,
            loading,
            ai_state,
            current,
            textures,
            font,
            clock,
            on_seek,
            #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
            presentation: Some(p),
        },
        mobile,
    )
}

struct LyricListInputs {
    lyrics: Signal<Arc<Lyrics>>,
    loading: Signal<bool>,
    ai_state: Signal<Option<haiku_lyrics::service::AiLyricsState>>,
    current: Signal<Option<usize>>,
    textures: Signal<Option<Arc<crate::mobile_poster::CoverTextures>>>,
    font: Memo<SharedString>,
    clock: Memo<Clock>,
    on_seek: Rc<dyn Fn(f64, Rc<dyn Fn(Result<(), String>)>)>,
    #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
    presentation: Option<Rc<Presentation>>,
}

fn lyric_list_body(inputs: LyricListInputs, mobile: bool) -> impl IntoElement {
    let LyricListInputs {
        lyrics,
        loading,
        ai_state,
        current,
        textures,
        font,
        clock,
        on_seek,
        #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
        presentation,
    } = inputs;
    let synced = computed(move || lyrics.with(|l| l.synced));
    let has_current = computed(move || current.get().is_some());
    let line_count = computed(move || lyrics.with(|l| l.lines.len()));
    let use_static = computed(move || mobile && line_count.get() <= MOBILE_STATIC_SCROLL_LIMIT);
    let mobile_line_py = computed(move || player_size("mobile-player-line-gap") * 0.38);
    let mobile_layout_size = computed(move || player_size("mobile-player-title-size"));
    let mobile_active_color = computed(move || theme().color("mobile-player-lyric-ink").unwrap());
    let mobile_inactive_color =
        computed(move || theme().color("mobile-player-lyric-inactive").unwrap());
    let mobile_dimmed_color = computed(move || {
        theme()
            .color("mobile-player-lyric-inactive")
            .unwrap()
            .opacity(0.6)
    });
    let desktop_active_color = computed(move || theme().color("lyric-active").unwrap());
    let desktop_inactive_color = computed(move || theme().color("lyric-inactive").unwrap());
    let desktop_muted_color = computed(move || theme().color("now-playing-muted").unwrap());
    let native = !mobile && haiku_macos::karaoke::available();
    let list = element_ref();
    let scroll = LyricScroll { anchor: if mobile { 1. / 3. } else { 0.5 }, ..LyricScroll::new(list, !mobile) };
    let viewport_height = signal(0_f32);
    let viewport_ready = computed(move || !mobile || viewport_height.get() > 0.);
    let resume = stored(None::<Spawned<()>>);
    let scrolling_until = stored(now());
    let touching = stored(false);
    let dragging = stored(false);
    let last_follow = stored(None::<usize>);
    let pending_seek = stored(None::<(u64, usize)>);
    let seek_revision = stored(0_u64);
    let previous_lyrics = stored(lyrics.get_untracked());
    let has_positioned = stored(false);
    let locate_row = move |index: usize, animated: bool| {
        if use_static.get_untracked() {
            scroll.locate_static(index, animated);
        } else {
            scroll.locate(index);
        }
    };
    effect(move || {
        let ready = viewport_ready.get();
        current.get();
        let content = lyrics.get();
        let prev = previous_lyrics.get();
        if !Arc::ptr_eq(&prev, &content) {
            let append_only = prev.synced
                && content.synced
                && !prev.lines.is_empty()
                && content.lines.len() >= prev.lines.len()
                && prev
                    .lines
                    .iter()
                    .zip(content.lines.iter())
                    .all(|(a, b)| a.at == b.at && a.text == b.text);
            previous_lyrics.replace(content);
            if !append_only {
                scroll.cancel();
                pending_seek.replace(None);
                last_follow.replace(None);
                has_positioned.replace(false);
            }
        }
        if ready
            && pending_seek.get().is_none()
            && !touching.get()
            && !dragging.get()
            && now() >= scrolling_until.get()
        {
            if let Some(at) = current.get_untracked() {
                if last_follow.get() != Some(at) {
                    let animate = has_positioned.replace(true);
                    last_follow.replace(Some(at));
                    locate_row(at, animate);
                }
            }
        }
    });
    let schedule_resume = move || {
        if !mobile { return; }
        if let Some(timer) = resume.replace(None) { timer.cancel(); }
        let delay = Duration::from_secs(3);
        scrolling_until.replace(now() + delay);
        resume.replace(Some(scroll.owner.run(|| set_timeout(delay, move || {
            if !touching.get() && !dragging.get() && now() >= scrolling_until.get() {
                if let Some(index) = current.get_untracked() {
                    has_positioned.replace(true);
                    last_follow.replace(Some(index));
                    locate_row(index, true);
                }
            }
        }))));
    };
    // Keep active scroll frames allocation-free: cancel any pending resume timer once and wait
    // until touch and momentum settle before scheduling a fresh auto-follow timeout.
    let interrupt_follow = move || {
        if scroll.is_animating() {
            scroll.cancel();
        }
        if let Some(timer) = resume.replace(None) {
            timer.cancel();
        }
        pending_seek.replace(None);
        scrolling_until.replace(now() + Duration::from_millis(if mobile { 3000 } else { 260 }));
        last_follow.replace(None);
    };
    let handle_touch = move |e: &TouchEvent| match e.phase {
        TouchPhase::Start => {
            touching.replace(true);
            interrupt_follow();
        }
        TouchPhase::End | TouchPhase::Cancel => {
            touching.replace(false);
            if !dragging.get() {
                scrolling_until.replace(now() + Duration::from_millis(if mobile { 3000 } else { 260 }));
                schedule_resume();
            }
        }
        TouchPhase::Move => {}
    };
    let top_start = computed(move || {
        let h = window().height.0.max(1.);
        ((h - viewport_height.get()).max(0.) / h) as f64
    });
    let span = computed(move || {
        let h = window().height.0.max(1.);
        (viewport_height.get() / h).clamp(0., 1.) as f64
    });
    let make_row = move |index: Rc<dyn Fn() -> usize>, row_ref: ElementRef| {
        let on_seek = on_seek.clone();
        let idx_active = index.clone();
        let is_active = computed(move || current.get() == Some(idx_active()));
        let idx_words = index.clone();
        let has_words = computed(move || line_has_words(lyrics, idx_words()));
        let show_karaoke = computed(move || is_active.get() && has_words.get());
        let idx_a11y = index.clone();
        let idx_press = index.clone();
        let idx_text = index.clone();
        let idx_json = index.clone();
        let idx_karaoke = index.clone();
        let idx_opacity = index.clone();
        let idx_has_tr = index.clone();
        let idx_tr = index.clone();
        let mut text_box = view().relative().w_full()
            .child(text(move || line_text(lyrics, idx_text()))
                .text_size(move || {
                    if mobile {
                        // Keep one invariant layout font size on mobile so active-line changes
                        // never re-wrap text or shift row heights mid-scroll.
                        mobile_layout_size.get()
                    } else {
                        px(24.)
                    }
                })
                .font_family(move || font.get())
                .line_height(nsh_core::LineHeight::Multiple(1.4))
                .font_weight(if mobile { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .opacity(move || if show_karaoke.get() { 0_f32 } else { 1_f32 })
                .text_color(move || {
                    if mobile {
                        // Bake the 0.6 inactive dimming into the text color directly so
                        // inactive rows stay at container alpha 1.0 and never allocate
                        // per-row offscreen saveLayerAlpha render targets on Android.
                        if is_active.get() {
                            mobile_active_color.get()
                        } else if synced.get() && has_current.get() {
                            mobile_dimmed_color.get()
                        } else {
                            mobile_inactive_color.get()
                        }
                    } else if is_active.get() {
                        desktop_active_color.get()
                    } else {
                        desktop_inactive_color.get()
                    }
                })
            )
            .child(when(move || show_karaoke.get(), move || {
                let idx_json = idx_json.clone();
                let idx_karaoke = idx_karaoke.clone();
                let idx_k = stored(idx_karaoke);
                view().absolute().inset_0().pointer_events(nsh_core::PointerEvents::None)
                    .child(when(move || native, move || {
                        let idx_json = idx_json.clone();
                        native_line(move || line_words_json(lyrics, idx_json()), clock)
                    }))
                    .child(when(move || !native, move || {
                        karaoke_line(lyrics, clock, move || idx_k.with(|f| f()), mobile, font)
                    }))
            }));
        if mobile {
            // Pure GPU scale transition runs on the native compositor thread with zero layout
            // reflow and zero offscreen layers, blooming the newly active line into focus.
            text_box = text_box
                .origin_left()
                .transition_transform()
                .duration(340.)
                .ease_bezier(0.22, 1.0, 0.36, 1.0)
                .scale(move || if is_active.get() { 1.0_f32 } else { MOBILE_INACTIVE_SCALE });
        }
        let mut item = button()
            .accessibility_label(move || Some(line_text(lyrics, idx_a11y()).into()))
            .disabled(move || !synced.get())
            .style_with(move |s| if mobile { s } else { s.px_3() })
            .py(move || if mobile { mobile_line_py.get() } else { px(10.) })
            .justify_center()
            .gap(px(6.))
            .app_class(if mobile {
                "active:opacity-80"
            } else {
                "rounded-(--radius) active:opacity-80 focus-visible:outline-2 focus-visible:outline-lyric-active"
            })
            .on_press(move || {
                let target = idx_press();
                if let Some(timestamp) = line_timestamp(lyrics, target) {
                    if let Some(timer) = resume.replace(None) { timer.cancel(); }
                    let request = seek_revision.get().wrapping_add(1);
                    seek_revision.replace(request);
                    pending_seek.replace(Some((request, target)));
                    scroll.cancel();
                    touching.replace(false);
                    dragging.replace(false);
                    let on_seek = on_seek.clone();
                    scroll.owner.run(|| {
                        on_seek(
                            timestamp,
                            Rc::new(move |result| {
                                if pending_seek.get() != Some((request, target)) {
                                    return;
                                }
                                pending_seek.replace(None);
                                match result {
                                    Ok(()) => {
                                        scrolling_until.replace(now());
                                        has_positioned.replace(true);
                                        last_follow.replace(Some(target));
                                        locate_row(target, true);
                                    }
                                    Err(e) => log::error!("lyric seek: {e}"),
                                }
                            }),
                        );
                    });
                }
            })
            .child(text_box);
        if !mobile {
            item = item
                .opacity(move || {
                    if !synced.get() { return 1_f32; }
                    let idx = idx_opacity();
                    match current.get() {
                        Some(i) if i == idx => 1_f32,
                        Some(i) => (0.78_f32 - i.abs_diff(idx) as f32 * 0.18).max(0.15),
                        None => 1_f32,
                    }
                })
                .child(when(move || line_has_translation(lyrics, idx_has_tr()), move || {
                    let idx_tr = idx_tr.clone();
                    text(move || line_translation(lyrics, idx_tr()))
                        .text_size(px(19.)).font_family(move || font.get())
                        .text_color(move || if is_active.get() {
                            desktop_active_color.get()
                        } else {
                            desktop_muted_color.get()
                        })
                }));
        }
        view().element_ref(&row_ref).child(item)
    };
    let make_row_static = make_row.clone();
    let follow_y = scroll.follow_value();
    let root = view().relative().flex_1().min_h_0().overflow_hidden()
        .child(when(move || use_static.get(), move || {
            let make_row = make_row_static.clone();
            let follow_y = follow_y.clone();
            nsh_core::element::scroll()
                .test_id("lyrics-list")
                .scrollbar(false)
                .on_layout(move |b: &Bounds<Points>| {
                    viewport_height.set(b.size.height.0);
                    scroll.set_viewport_height(b.size.height.0);
                })
                .element_ref(&list)
                .flex_1()
                .min_h_0()
                .on_touch(handle_touch)
                .on_wheel(move |_: &nsh_core::WheelEvent| {
                    interrupt_follow();
                    schedule_resume();
                })
                .on_scroll_drag_start(move |_: &Point<Points>| {
                    dragging.replace(true);
                    interrupt_follow();
                })
                .on_scroll_drag_end(move |_: &Point<Points>| {
                    dragging.replace(false);
                    scrolling_until.replace(now() + Duration::from_millis(3000));
                    if !touching.get() {
                        schedule_resume();
                    }
                })
                .on_scroll_end(move |_: &Point<Points>| {
                    if !touching.get() {
                        dragging.replace(false);
                        if !scroll.is_programmatic() {
                            schedule_resume();
                        }
                    }
                })
                .on_scroll(move |e: &ScrollEvent| {
                    if touching.get() || !scroll.is_programmatic() {
                        scroll.set_scroll_y(e.offset.y.0);
                        interrupt_follow();
                    }
                })
                .child(
                    view()
                        .w_full()
                        .bind_translate_y(&follow_y)
                        .on_layout(move |b: &Bounds<Points>| {
                            scroll.set_content_height(b.size.height.0);
                        })
                        .child(view().h(move || px(viewport_height.get() * scroll.anchor)))
                        .child(each(
                            move || (0..line_count.get()).collect::<Vec<_>>(),
                            |i| *i,
                            move |idx, _| {
                                let i = idx.get();
                                let row = scroll.static_row(i);
                                make_row(Rc::new(move || idx.get()), row)
                                    .on_layout(move |b: &Bounds<Points>| {
                                        scroll.record_row(i, b.origin.y.0, b.size.height.0);
                                    })
                            },
                        ))
                        .child(view().h(move || px(viewport_height.get() * (1. - scroll.anchor)))),
                )
        }))
        .child(when(move || !use_static.get(), move || {
            let make_row = make_row.clone();
            #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
            let presentation = presentation.clone();
            virtual_list(
                move || line_count.get(),
                move |at| {
                    let row = scroll.row(at);
                    make_row(Rc::new(move || at.index()), row)
                },
            )
            .test_id("lyrics-list")
            .scrollbar(false)
            .estimated_item_size(px(if mobile { 54. } else { 90. }))
            .on_layout(move |b: &Bounds<Points>| if mobile { viewport_height.set(b.size.height.0); })
            .content_padding_top(move || px(viewport_height.get() * scroll.anchor))
            .content_padding_bottom(move || px(viewport_height.get() * (1. - scroll.anchor)))
            .element_ref(&list).flex_1().min_h_0()
            .on_touch(handle_touch)
            .on_wheel(move |_: &nsh_core::WheelEvent| {
                interrupt_follow();
                schedule_resume();
            })
            .on_scroll_drag_start(move |_: &Point<Points>| {
                dragging.replace(true);
                interrupt_follow();
            })
            .on_scroll_drag_end(move |_: &Point<Points>| {
                dragging.replace(false);
                scrolling_until.replace(now() + Duration::from_millis(if mobile { 3000 } else { 260 }));
                if !touching.get() {
                    schedule_resume();
                }
            })
            .on_scroll_end(move |_: &Point<Points>| {
                if !touching.get() {
                    dragging.replace(false);
                    if mobile {
                        if !scroll.is_programmatic() { schedule_resume(); }
                    } else { scrolling_until.replace(now()); }
                }
            })
            .on_scroll(move |_: &ScrollEvent| {
                // Keep browsing active through momentum; ignore our own positioning.
                if touching.get() || !scroll.is_programmatic() {
                    interrupt_follow();
                }
            })
            .empty({
                let empty = view();
                #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
                let empty = if let Some(p) = presentation.filter(|_| !mobile) {
                    empty.child(desktop_empty(p))
                } else {
                    empty
                };
                empty
            })
        }));
    if mobile {
        // Sample the exact vertical OKLab wash at the top and bottom edges so lyrics dissolve
        // into the backdrop with two small gradient overlays and zero offscreen mask saveLayer.
        root.child(when(move || lyrics.with(|l| l.lines.is_empty()), move ||
            view().absolute().inset_0().justify_center()
                .child(when(move || loading.get(), lyrics_skeleton))
                .child(when(move || !loading.get(), || text("暂无歌词").app_class("text-center text-mobile-player-lyric-inactive")
                    .text_size(move || player_size("mobile-player-body-size"))))))
        .child(
            view()
                .absolute()
                .left_0()
                .right_0()
                .top_0()
                .h(move || px(viewport_height.get() * 0.15))
                .pointer_events(nsh_core::PointerEvents::None)
                .bg_linear_to_b()
                .gradient_from(move || lyrics_edge_color(textures, top_start.get(), 1.0))
                .gradient_via(move || {
                    lyrics_edge_color(textures, top_start.get() + span.get() * 0.075, 0.5)
                })
                .gradient_to(move || {
                    lyrics_edge_color(textures, top_start.get() + span.get() * 0.15, 0.0)
                }),
        )
        .child(
            view()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(move || px(viewport_height.get() * 0.17))
                .pointer_events(nsh_core::PointerEvents::None)
                .bg_linear_to_b()
                .gradient_from(move || {
                    lyrics_edge_color(
                        textures,
                        (top_start.get() + span.get() * 0.83).min(1.0),
                        0.0,
                    )
                })
                .gradient_via(move || {
                    lyrics_edge_color(
                        textures,
                        (top_start.get() + span.get() * 0.915).min(1.0),
                        0.5,
                    )
                })
                .gradient_to(move || lyrics_edge_color(textures, 1.0, 1.0)),
        )
    } else {
        root.child(when(
            move || {
                !lyrics.with(|l| l.lines.is_empty())
                    && matches!(
                        ai_state.get(),
                        Some(haiku_lyrics::service::AiLyricsState::Generating { .. })
                    )
            },
            || {
                view()
                    .px_3()
                    .py_2()
                    .child(
                        text("正在生成后续歌词…")
                            .text_xs()
                            .text_color(move || theme().color("now-playing-muted").unwrap()),
                    )
            },
        ))
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
fn desktop_empty(p: Rc<Presentation>) -> impl IntoElement {
    let loading = p.lyrics_loading;
    let ai_state = p.lyrics_ai_state;
    let p_empty = p.clone();
    let trigger_generate = move || {
        let bridge = p_empty.bridge.clone();
        let service = bridge.lyrics.clone();
        let asr = bridge.asr.clone();
        let audio = bridge.audio.clone();
        let logs = bridge.logs.clone();
        let o = crate::lyrics::options(&bridge);
        let playback_gen = bridge.state.with_untracked(|st| st.generation);
        let snap = service.snapshot();
        let Some(track) = snap.track else {
            return;
        };
        let generation = snap.generation;
        spawn(async move {
            let _ = background(async move {
                crate::lyrics::run_ai_lyrics(
                    service,
                    asr,
                    audio,
                    logs,
                    track,
                    playback_gen,
                    generation,
                    o,
                )
                .await;
            })
            .await;
        });
    };
    let p_ready = p.clone();
    view()
        .child(when(
            move || {
                loading.get()
                    || matches!(
                        ai_state.get(),
                        Some(
                            haiku_lyrics::service::AiLyricsState::Preparing
                                | haiku_lyrics::service::AiLyricsState::Generating { .. }
                        )
                    )
            },
            move || {
                view()
                    .flex_col()
                    .gap_2()
                    .child(lyrics_skeleton())
                    .child(when(
                        move || ai_state.get().is_some(),
                        || {
                            text("正在从音频流生成逐字歌词…")
                                .text_sm()
                                .px_3()
                                .text_color(move || {
                                    theme().color("now-playing-muted").unwrap()
                                })
                        },
                    ))
            },
        ))
        .child(when(
            move || {
                !loading.get()
                    && !matches!(
                        ai_state.get(),
                        Some(
                            haiku_lyrics::service::AiLyricsState::Preparing
                                | haiku_lyrics::service::AiLyricsState::Generating { .. }
                        )
                    )
            },
            move || {
                let p_btn = p_ready.clone();
                let on_gen = trigger_generate.clone();
                let on_retry = trigger_generate.clone();
                view()
                    .flex_col()
                    .items_start()
                    .gap_3()
                    .p_6()
                    .child(
                        text(move || match ai_state.get() {
                            Some(haiku_lyrics::service::AiLyricsState::Failed {
                                message,
                            }) => format!("本地生成失败：{message}"),
                            _ => "暂无歌词".into(),
                        })
                        .text_sm()
                        .text_color(move || {
                            theme().color("now-playing-muted").unwrap()
                        }),
                    )
                    .child(when(
                        move || {
                            p_btn.bridge.asr.is_ready() && p_btn.track.get().is_some()
                        },
                        move || {
                            let on_gen = on_gen.clone();
                            let on_retry = on_retry.clone();
                            button()
                                .accessibility_label("本地生成逐字歌词")
                                .px_3()
                                .py(px(6.))
                                .app_class("rounded-(--radius-inset) border border-border bg-card active:opacity-80 focus-visible:outline-2 focus-visible:outline-lyric-active")
                                .on_press(move || {
                                    if matches!(
                                        ai_state.get_untracked(),
                                        Some(haiku_lyrics::service::AiLyricsState::Failed { .. })
                                    ) {
                                        on_retry();
                                    } else {
                                        on_gen();
                                    }
                                })
                                .child(
                                    text(move || match ai_state.get() {
                                        Some(
                                            haiku_lyrics::service::AiLyricsState::Failed {
                                                ..
                                            },
                                        ) => "重试生成逐字歌词",
                                        _ => "本地生成逐字歌词",
                                    })
                                    .text_xs()
                                    .text_color(move || {
                                        theme().color("now-playing-foreground").unwrap()
                                    }),
                                )
                        },
                    ))
            },
        ))
}

/// Placeholder rows matching the lyric row geometry while lyrics resolve.
fn lyrics_skeleton() -> impl IntoElement {
    const WIDTHS: [f32; 6] = [0.72, 0.56, 0.84, 0.48, 0.66, 0.6];
    view()
        .w_full()
        .children(WIDTHS.map(|w| {
            view().px_3().py(px(10.)).child(
                view()
                    .h(px(22.))
                    .w(relative(w))
                    .rounded(px(6.))
                    .opacity(0.12)
                    .bg(move || theme().color("now-playing-foreground").unwrap()),
            )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[component]
    fn ScrollFixture() -> impl IntoElement {
        let list = element_ref();
        let scroll = LyricScroll::new(list, false);
        view()
            .w(px(400.))
            .h(px(500.))
            .child(
                button()
                    .accessibility_label("browse")
                    .child(text("browse"))
                    .on_press(move || {
                        scroll.cancel();
                        list.scroll_to_index(5, percentage(0.), px(0.), false);
                    }),
            )
            .child(
                button()
                    .accessibility_label("locate")
                    .child(text("locate"))
                    .on_press(move || scroll.locate(8)),
            )
            .child(
                button()
                    .accessibility_label("interrupt")
                    .child(text("interrupt"))
                    .on_press(move || {
                        scroll.locate(8);
                        set_timeout(Duration::from_millis(180), move || {
                            scroll.cancel();
                            list.scroll_to_index(5, percentage(0.), px(0.), false);
                        });
                    }),
            )
            .child(
                virtual_list(
                    || 30_usize,
                    move |at| {
                        let row = scroll.row(at);
                        view()
                            .element_ref(&row)
                            .h(move || px(if at.index() % 2 == 0 { 60. } else { 90. }))
                            .child(text(move || format!("row {}", at.index())))
                    },
                )
                .element_ref(&list)
                .h(px(300.))
                .flex_shrink_0()
                .estimated_item_size(px(75.)),
            )
    }

    #[test]
    fn lyric_scroll_emits_intermediate_positions_and_stops_when_interrupted() {
        use nsh_core::{Command, MountItem};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        let samples = Arc::new(Mutex::new(Vec::<(f32, bool)>::new()));
        let output = samples.clone();
        let mut app = Headless::start(EngineConfig::new(Root::of::<ScrollFixture>())).unwrap();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::Command {
                    command: Command::ScrollTo { y, animated, .. },
                    ..
                } = item
                {
                    output.lock().unwrap().push((y.0, *animated));
                }
            }
        });
        app.wait_for("browse").unwrap();
        app.press("browse").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        samples.lock().unwrap().clear();
        app.press("locate").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        let frames = samples.lock().unwrap().clone();
        assert!(
            frames.len() > 8,
            "positioning needs actual intermediate frames: {frames:?}"
        );
        assert!(frames.iter().all(|(_, animated)| !animated));
        let first = frames.first().unwrap().0;
        let last = frames.last().unwrap().0;
        let middle = frames[frames.len() / 2].0;
        assert!(
            (first - 360.).abs() < 1.,
            "first frame must keep the browsed position: {first}"
        );
        assert!(
            first < middle && middle < last,
            "{first} < {middle} < {last}"
        );
        assert!(
            frames.windows(2).all(|w| w[0].0 <= w[1].0 + 0.5),
            "{frames:?}"
        );
        assert!(
            (last - 480.).abs() < 1.,
            "variable-height target must finish centered: {last}"
        );

        app.press("browse").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        samples.lock().unwrap().clear();
        app.press("interrupt").unwrap();
        app.wait(Duration::from_millis(40)).unwrap();
        let stopped = samples.lock().unwrap().len();
        assert!(stopped > 3, "interrupt must occur after animation started");
        assert!((samples.lock().unwrap().last().unwrap().0 - 360.).abs() < 1.);
        app.wait(Duration::from_millis(600)).unwrap();
        assert_eq!(
            samples.lock().unwrap().len(),
            stopped,
            "cancelled frames must not scroll back"
        );
    }

    #[component]
    fn ClockFixture() -> impl IntoElement {
        set_tokens(
            nsh_base::Theme::from_json(include_str!("../../../src/ui/theme/haiku.json")).unwrap(),
        );
        let ready = signal(false);
        let position = signal(0.);
        // The second field models unrelated PlayerState publications, such as volume.
        let state = signal(((1_u64, 0_u64, true, Some(0_usize)), 0_u32));
        let clock = lyric_clock(move || state.with(|s| s.0), position);
        spawn(async move {
            // set_tokens is queued; mount the native props after that commit.
            timer(Duration::from_millis(16)).await;
            ready.set(true);
            loop {
                timer(Duration::from_millis(16)).await;
                position.update(|p| *p += 0.016);
                state.update(|s| s.1 += 1);
            }
        });
        view()
            .child(when(
                move || ready.get(),
                move || native_line(|| json!([{"text":"一整行","start":0.,"end":30.}]), clock),
            ))
            .child(text(move || format!("position {:.1}", position.get())))
            .child(
                button()
                    .accessibility_label("seek")
                    .child(text("seek"))
                    .on_press(move || {
                        position.set(10.);
                        state.update(|s| s.0.1 += 1);
                    }),
            )
            .child(
                button()
                    .accessibility_label("pause")
                    .child(text("pause"))
                    .on_press(move || state.update(|s| s.0.2 = false)),
            )
    }

    #[test]
    fn native_clock_stays_idle_for_three_seconds_then_syncs_seek_and_pause() {
        use nsh_core::MountItem;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        let samples = Arc::new(Mutex::new(Vec::<Clock>::new()));
        let output = samples.clone();
        let mut app = Headless::start(EngineConfig::new(Root::of::<ClockFixture>())).unwrap();
        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::ComponentProps { props, .. } = item {
                    for (name, value) in props {
                        if name.as_ref() == "clock" {
                            output
                                .lock()
                                .unwrap()
                                .push(serde_json::from_value(value.clone().unwrap()).unwrap());
                        }
                    }
                }
            }
        });
        app.wait_for("position 0.0").unwrap();
        app.wait(Duration::from_secs(3)).unwrap();
        let initial = samples.lock().unwrap().clone();
        assert_eq!(initial.len(), 1, "playing must not stream clock properties");
        assert!(initial[0].playing);
        assert!(
            app.screen().texts().iter().any(|s| s
                .strip_prefix("position ")
                .and_then(|s| s.parse::<f64>().ok())
                .is_some_and(|p| p > 2.)),
            "fixture must actually advance position"
        );
        app.press("seek").unwrap();
        let seek = samples.lock().unwrap().last().unwrap().clone();
        assert_eq!(seek.epoch, initial[0].epoch + 1);
        assert!((seek.position - 10.).abs() < 0.1);
        app.press("pause").unwrap();
        assert!(!samples.lock().unwrap().last().unwrap().playing);
    }

    #[component]
    fn MobileLyricsPerfFixture() -> impl IntoElement {
        let mut tokens: nsh_core::element::Tokens =
            nsh_base::Theme::from_json(include_str!("../../../src/ui/theme/haiku.json"))
                .unwrap()
                .into();
        crate::player_theme::apply_into(&mut tokens, None);
        set_tokens(tokens);
        let ready = signal(false);
        let lines = (0..80)
            .map(|i| haiku_lyrics::LyricLine {
                at: i as f64 * 3.0,
                end: (i + 1) as f64 * 3.0,
                // Include long lines that would wrap 1->2 lines if active-line font size changed,
                // plus word-by-word karaoke timing on line 4 to lock in zero-layout word fills.
                text: if i == 4 {
                    "往事不要再提".into()
                } else if i % 2 == 0 {
                    format!("第 {i} 行测试歌词")
                } else {
                    format!("第 {i} 行一刹那栩栩缕影浮光映宫阙长歌词")
                },
                translation: None,
                words: if i == 4 {
                    ["往", "事", "不", "要", "再", "提"]
                        .iter()
                        .enumerate()
                        .map(|(w, ch)| haiku_lyrics::Word {
                            text: (*ch).into(),
                            start: 12.0 + w as f64 * 0.4,
                            end: 12.0 + (w + 1) as f64 * 0.4,
                        })
                        .collect()
                } else {
                    Vec::new()
                },
            })
            .collect();
        let lyrics = signal(Arc::new(Lyrics {
            synced: true,
            lines,
        }));
        let current = signal(Some(2_usize));
        let position = signal(6.0_f64);
        let loading = signal(false);
        let ai_state = signal(None);
        let textures = signal(None);
        let font = computed(|| SharedString::from("system-ui"));
        let clock = lyric_clock(move || (1_u64, 0_u64, true, current.get()), position);
        spawn(async move {
            timer(Duration::from_millis(16)).await;
            ready.set(true);
        });
        view()
            .w(px(405.))
            .h(px(640.))
            .child(
                button()
                    .accessibility_label("advance-line")
                    .child(text("advance-line"))
                    .on_press(move || current.set(Some(3))),
            )
            .child(
                button()
                    .accessibility_label("enter-karaoke")
                    .child(text("enter-karaoke"))
                    .on_press(move || {
                        position.set(12.0);
                        current.set(Some(4));
                    }),
            )
            .child(
                button()
                    .accessibility_label("tick-karaoke")
                    .child(text("tick-karaoke"))
                    .on_press(move || {
                        for step in 1..=30 {
                            position.set(12.0 + step as f64 * 0.05);
                        }
                    }),
            )
            .child(
                button()
                    .accessibility_label("load-long")
                    .child(text("load-long"))
                    .on_press(move || {
                        let long_lines = (0..240)
                            .map(|i| haiku_lyrics::LyricLine {
                                at: i as f64 * 3.0,
                                end: (i + 1) as f64 * 3.0,
                                text: format!("超长歌曲第 {i} 行"),
                                translation: None,
                                words: Vec::new(),
                            })
                            .collect();
                        lyrics.set(Arc::new(Lyrics {
                            synced: true,
                            lines: long_lines,
                        }));
                    }),
            )
            .child(when(
                move || ready.get(),
                move || {
                    lyric_list_body(
                        LyricListInputs {
                            lyrics,
                            loading,
                            ai_state,
                            current,
                            textures,
                            font,
                            clock,
                            on_seek: Rc::new(|_, done| done(Ok(()))),
                            #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
                            presentation: None,
                        },
                        true,
                    )
                },
            ))
    }

    #[test]
    fn mobile_lyrics_avoid_mask_and_container_opacity_layers_and_localize_line_updates() {
        use nsh_core::animation::{AnimationOp, Driver};
        use nsh_core::{MountItem, NodeId, ViewKind};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;
        use std::collections::{HashMap, HashSet};

        let kinds = Arc::new(Mutex::new(HashMap::<NodeId, ViewKind>::new()));
        let mask_nodes = Arc::new(Mutex::new(HashSet::<NodeId>::new()));
        let backdrop_nodes = Arc::new(Mutex::new(HashSet::<NodeId>::new()));
        let translucent_containers = Arc::new(Mutex::new(HashSet::<NodeId>::new()));
        let gradient_nodes = Arc::new(Mutex::new(HashSet::<NodeId>::new()));
        let text_updates = Arc::new(Mutex::new(0_usize));
        let frame_updates = Arc::new(Mutex::new(0_usize));
        let scroll_by_updates = Arc::new(Mutex::new(0_usize));
        let scroll_to_ys = Arc::new(Mutex::new(Vec::<f32>::new()));
        let timing_starts = Arc::new(Mutex::new(Vec::<(f32, f32)>::new()));
        let recording_updates = Arc::new(Mutex::new(false));

        let k = kinds.clone();
        let m = mask_nodes.clone();
        let b = backdrop_nodes.clone();
        let tc = translucent_containers.clone();
        let g = gradient_nodes.clone();
        let tu = text_updates.clone();
        let fu = frame_updates.clone();
        let sbu = scroll_by_updates.clone();
        let sty = scroll_to_ys.clone();
        let ts = timing_starts.clone();
        let rec = recording_updates.clone();

        let mut app =
            Headless::start(EngineConfig::new(Root::of::<MobileLyricsPerfFixture>())).unwrap();
        app.observe(move |_, batch| {
            let mut kinds = k.lock().unwrap();
            let recording = *rec.lock().unwrap();
            for item in &batch.items {
                match item {
                    MountItem::Create { id, kind } => {
                        kinds.insert(*id, *kind);
                    }
                    MountItem::Delete { id } => {
                        kinds.remove(id);
                    }
                    MountItem::ViewStyle { id, style } => {
                        if let Some(effects) = &style.effects {
                            if !effects.mask_images.is_empty() {
                                m.lock().unwrap().insert(*id);
                            }
                            if !effects.backdrop_filters.is_empty() {
                                b.lock().unwrap().insert(*id);
                            }
                            if !effects.background_images.is_empty() {
                                g.lock().unwrap().insert(*id);
                            }
                        }
                        if style.opacity < 0.999 && kinds.get(id) != Some(&ViewKind::Text) {
                            tc.lock().unwrap().insert(*id);
                        }
                    }
                    MountItem::Text { .. } if recording => {
                        *tu.lock().unwrap() += 1;
                    }
                    MountItem::Frame { .. } if recording => {
                        *fu.lock().unwrap() += 1;
                    }
                    MountItem::ScrollBy { .. } if recording => {
                        *sbu.lock().unwrap() += 1;
                    }
                    MountItem::Command {
                        command: nsh_core::Command::ScrollTo { y, .. },
                        ..
                    } if recording => {
                        sty.lock().unwrap().push(y.0);
                    }
                    MountItem::Animation(AnimationOp::Start {
                        driver: Driver::Timing { to, duration_ms, .. },
                        ..
                    }) if recording => {
                        ts.lock().unwrap().push((*to, *duration_ms));
                    }
                    _ => {}
                }
            }
        });

        app.wait_for("第 2 行测试歌词").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();

        assert!(
            mask_nodes.lock().unwrap().is_empty(),
            "mobile lyrics must not use maskImage offscreen saveLayer"
        );
        assert!(
            backdrop_nodes.lock().unwrap().is_empty(),
            "mobile lyrics must not mount backdropFilter blur passes"
        );
        assert!(
            translucent_containers.lock().unwrap().is_empty(),
            "mobile lyric row containers must stay at opacity 1.0 to avoid per-row saveLayerAlpha"
        );
        assert_eq!(
            gradient_nodes.lock().unwrap().len(),
            2,
            "mobile lyrics must draw top and bottom edge-fade gradient overlays"
        );

        // Advancing onto a long lyric line must jump scrollTo once and drive the visual glide
        // with one native UI-thread GPU Timing animation (`follow_y -> 0`), with ZERO layout
        // reflow (`Frame`), ZERO `ScrollBy` teleports, and only updating the 2 affected rows.
        *recording_updates.lock().unwrap() = true;
        app.press("advance-line").unwrap();
        app.wait(Duration::from_millis(120)).unwrap();
        let updates = *text_updates.lock().unwrap();
        let frames = *frame_updates.lock().unwrap();
        let scroll_bys = *scroll_by_updates.lock().unwrap();
        let ys = scroll_to_ys.lock().unwrap().clone();
        let starts = timing_starts.lock().unwrap().clone();
        assert!(
            (2..=4).contains(&updates),
            "line change should only update the 2 affected rows, got {updates} text updates"
        );
        assert_eq!(
            frames, 0,
            "active-line transition must use GPU scale with zero row layout reflow, got {frames} frame updates"
        );
        assert_eq!(
            scroll_bys, 0,
            "normal mobile lyrics must emit zero mid-scroll ScrollBy anchoring teleports, got {scroll_bys}"
        );
        assert_eq!(
            ys.len(),
            1,
            "native GPU follow glide must emit exactly 1 atomic ScrollTo instead of a cross-thread loop: {ys:?}"
        );
        assert!(
            starts.iter().any(|(to, ms)| to.abs() < 0.01 && *ms >= 350.0),
            "line switch must start a native UI-thread GPU follow_y timing animation to 0: {starts:?}"
        );

        // Word-by-word karaoke playback must run on the native UI-thread animation graph:
        // 30 playback progress ticks emit ZERO layout (`Frame`) and ZERO `Text` updates.
        *recording_updates.lock().unwrap() = false;
        app.press("enter-karaoke").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        *text_updates.lock().unwrap() = 0;
        *frame_updates.lock().unwrap() = 0;
        *recording_updates.lock().unwrap() = true;
        app.press("tick-karaoke").unwrap();
        app.wait(Duration::from_millis(80)).unwrap();
        assert_eq!(
            *frame_updates.lock().unwrap(),
            0,
            "word-by-word karaoke playback must emit zero Taffy layout Frame mutations"
        );
        assert_eq!(
            *text_updates.lock().unwrap(),
            0,
            "word-by-word karaoke playback must emit zero Text re-layouts"
        );

        // Ultra-long (> 200 lines) transcripts gracefully switch back to virtualized rendering.
        *recording_updates.lock().unwrap() = false;
        app.press("load-long").unwrap();
        app.wait_for("超长歌曲第 2 行").unwrap();
        app.wait(Duration::from_millis(60)).unwrap();
        let text_views = kinds
            .lock()
            .unwrap()
            .values()
            .filter(|kind| **kind == ViewKind::Text)
            .count();
        assert!(
            text_views < 100,
            "240-line lyrics list must stay virtualized, got {text_views} text views"
        );
    }
}
