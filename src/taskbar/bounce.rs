//! An app's icon hops while it starts (`[taskbar] bounce`), as on a Mac:
//! from the click on a button with no window until its first window is
//! there, ending at the bottom of a hop, or after `MAX_MS` all the same.

use std::time::Instant;

/// One hop, up and down (ms at the usual pace).
pub const HOP_MS: f32 = 620.0;
/// How long it hops when no window comes (ms at the usual pace).
pub const MAX_MS: f32 = 6000.0;
/// How high it hops, in icons.
pub const HEIGHT: f32 = 0.5;
/// How many times an open app's icon hops when it asks for attention.
pub const ATTENTION_HOPS: u32 = 3;

/// The app whose icon hops, and since when.
#[derive(Clone, Debug)]
pub struct Bounce {
    pub key: String,
    pub since: Instant,
    /// When its first window came (ms since `since`).
    pub opened_ms: Option<f32>,
}

impl Bounce {
    pub fn new(key: String) -> Self {
        Self { key, since: Instant::now(), opened_ms: None }
    }

    /// An app already open asks for attention (its window flashes): its
    /// icon hops `ATTENTION_HOPS` times, as a Mac's does for a message.
    pub fn attention(key: String) -> Self {
        Self { key, since: Instant::now(), opened_ms: Some((ATTENTION_HOPS - 1) as f32 * HOP_MS) }
    }

    /// How far it has come (ms, at `pace`: 2 is twice as quick).
    pub fn elapsed(&self, pace: f32) -> f32 {
        self.since.elapsed().as_secs_f32() * 1000.0 * pace.max(0.25)
    }
}

/// How high the icon is `ms` after the click: a ball's hops, quick off the
/// ground and slow at the top (part of `icon` across).
pub fn lift(ms: f32, icon: f32) -> f32 {
    let t = (ms / HOP_MS).fract();
    (std::f32::consts::PI * t).sin().max(0.0) * icon * HEIGHT
}

/// Whether the hopping is over: the hop during which the window came has
/// landed (at least one whole hop), or it has gone on long enough.
pub fn done(ms: f32, opened_ms: Option<f32>) -> bool {
    if ms >= MAX_MS {
        return true;
    }
    match opened_ms {
        Some(o) => ms >= (o / HOP_MS).floor().max(0.0) * HOP_MS + HOP_MS,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_hops_from_the_ground_and_lands_again() {
        assert_eq!(lift(0.0, 32.0), 0.0);
        assert!((lift(HOP_MS / 2.0, 32.0) - 16.0).abs() < 0.01, "half an icon at the top");
        assert!(lift(HOP_MS * 0.99, 32.0) < 1.0);
        assert!((lift(HOP_MS * 1.5, 32.0) - 16.0).abs() < 0.01, "and again");
    }

    #[test]
    fn it_ends_when_the_hop_the_window_came_in_has_landed() {
        assert!(!done(100.0, None));
        assert!(!done(HOP_MS * 0.9, Some(100.0)), "always one whole hop");
        assert!(done(HOP_MS, Some(100.0)));
        // The window came in the middle of the third hop.
        assert!(!done(HOP_MS * 2.9, Some(HOP_MS * 2.5)));
        assert!(done(HOP_MS * 3.0, Some(HOP_MS * 2.5)));
    }

    #[test]
    fn asking_for_attention_hops_three_times() {
        let b = Bounce::attention("app".into());
        assert!(!done(HOP_MS * 2.9, b.opened_ms));
        assert!(done(HOP_MS * 3.0, b.opened_ms));
    }

    #[test]
    fn an_app_that_never_shows_a_window_stops_hopping_too() {
        assert!(!done(MAX_MS - 1.0, None));
        assert!(done(MAX_MS, None));
    }
}
