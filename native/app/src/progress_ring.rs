//! Mobile transport progress is painted directly from the same clock as the desktop seek bar.
use nsh_core::{Hsla, element::Painter, prelude::*};
use std::f32::consts::{FRAC_PI_2, TAU};

/// Geometry and resolved theme colors for the circular playback indicator.
#[derive(Clone, Copy, Debug, PartialEq, Props)]
pub struct ProgressRingProps {
    /// Outer diameter in points.
    pub diameter: Prop<f32>,
    /// Stroke width in points.
    pub line_width: Prop<f32>,
    /// Resolved hexadecimal color for the unplayed track.
    pub track_color: Prop<SharedString>,
    /// Resolved hexadecimal color for the played arc.
    pub progress_color: Prop<SharedString>,
    /// Pause 60Hz progress redraws while the mini player is hidden behind the full player.
    #[prop(default = true)]
    pub active: Prop<bool>,
}

/// Draws clockwise from twelve o'clock without exporting playback ticks to TSX.
#[component]
pub fn ProgressRing(props: ProgressRingProps) -> impl IntoElement {
    let player = crate::presentation::get().expect("Core.open before ProgressRing");
    let colors = computed(move || {
        (
            Hsla::parse_hex(&props.track_color.get()).expect("track theme color"),
            Hsla::parse_hex(&props.progress_color.get()).expect("progress theme color"),
        )
    });
    canvas(move || {
        let center = props.diameter.get() / 2.;
        let width = props.line_width.get();
        let radius = center - width / 2.;
        let duration = player.duration();
        let position = if props.active.get() {
            player.bridge.position.get()
        } else {
            player.bridge.position.get_untracked()
        };
        let fraction = if duration > 0. {
            (position / duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        let (track, progress) = colors.get();
        let drawing = Painter::new()
            .line_width(width)
            .stroke_color(track)
            .begin_path()
            .arc(center, center, radius, 0., TAU)
            .stroke();
        if fraction > 0. {
            drawing
                .stroke_color(progress)
                .begin_path()
                .arc(
                    center,
                    center,
                    radius,
                    -FRAC_PI_2,
                    -FRAC_PI_2 + TAU * fraction,
                )
                .stroke()
        } else {
            drawing
        }
    })
    .w(move || px(props.diameter.get()))
    .h(move || px(props.diameter.get()))
    .pointer_events(nsh_core::PointerEvents::None)
}
