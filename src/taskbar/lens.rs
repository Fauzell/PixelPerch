//! Icons growing under the pointer, the nearest most.

/// How much larger the icon right under the pointer gets.
pub const GROWTH: f32 = 0.35;
/// How far the effect reaches, in buttons.
const REACH: f32 = 2.0;
/// One frame, and how much the effect comes or goes in it.
pub const FRAME_MS: u32 = 15;
const STEP: f32 = 0.125;
/// The Mac's zoom (`[taskbar] mac_zoom`): much larger and reaching further;
/// the icons rise out of the dock and push their neighbours aside.
pub const MAC_GROWTH: f32 = 0.7;
/// How far from the pointer icons still grow (DIP), whatever their size.
const MAC_SPAN: f32 = 150.0;
/// How much thicker the dock gets with the effect fully in (DIP), so the
/// largest icon keeps its room.
const SWELL: f32 = 10.0;

/// The effect on one dock: the pointer's place along it (DIP), and how far
/// the effect has come in (0 to 1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lens {
    pub at: f32,
    pub strength: f32,
    pub on: bool,
    /// The Mac's zoom.
    pub mac: bool,
    /// The part of a button that is gap, not icon (0 to 1): only icons
    /// grow, so the gaps between them stay as they are.
    pub gap: f32,
}

impl Lens {
    /// How large the icon centred at `centre` is, buttons being `cell` long.
    pub fn scale(&self, centre: f32, cell: f32) -> f32 {
        let (growth, span) = if self.mac { (MAC_GROWTH, MAC_SPAN) } else { (GROWTH, REACH * cell) };
        let d = (centre - self.at).abs() / span;
        if d >= 1.0 || self.strength <= 0.0 {
            return 1.0;
        }
        let near = (d * std::f32::consts::FRAC_PI_2).cos();
        1.0 + growth * self.eased() * near * near
    }

    /// How far the Mac's zoom pushes what is `off` DIP from the pointer
    /// along the dock: the room the grown icons between it and the pointer
    /// take beyond their own. The icon under the pointer stays where it is.
    /// Nothing without `mac`.
    pub fn push(&self, off: f32) -> f32 {
        if !self.mac || self.strength <= 0.0 {
            return 0.0;
        }
        // The growth, summed from the pointer: cos² integrates to this.
        let span = MAC_SPAN;
        let u = off.abs().min(span);
        let room = u / 2.0 + span / (2.0 * std::f32::consts::PI) * (std::f32::consts::PI * u / span).sin();
        off.signum() * MAC_GROWTH * self.eased() * room * (1.0 - self.gap.clamp(0.0, 0.9))
    }

    /// The most `push` can be, either way (DIP).
    pub fn most_push() -> f32 {
        MAC_GROWTH * MAC_SPAN / 2.0
    }

    /// Starts and ends gently.
    fn eased(&self) -> f32 {
        self.strength * self.strength * (3.0 - 2.0 * self.strength)
    }

    /// How much thicker the dock is now (DIP).
    pub fn swell(&self) -> f32 {
        SWELL * self.eased()
    }

    /// The effect fully in, right at `centre`.
    pub fn full(centre: f32) -> Lens {
        Lens { at: centre, strength: 1.0, on: true, mac: false, gap: 0.0 }
    }

    /// Neither in nor coming.
    pub fn at_rest(&self) -> bool {
        !self.on && self.strength <= 0.0
    }

    /// The next frame; `None` when the effect is fully in or out. A `pace`
    /// over 1 takes longer (see `BarSpeed`).
    pub fn step(self, pace: f32) -> Option<Lens> {
        let to = if self.on { 1.0 } else { 0.0 };
        let by = STEP / pace.max(0.1);
        let strength = if self.on { (self.strength + by).min(1.0) } else { (self.strength - by).max(0.0) };
        (self.strength != to).then_some(Lens { strength, ..self })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_under_the_pointer_grows_most_and_far_ones_not_at_all() {
        let l = Lens { at: 100.0, strength: 1.0, on: true, mac: false, gap: 0.0 };
        assert!((l.scale(100.0, 36.0) - (1.0 + GROWTH)).abs() < 1e-5);
        let (near, next) = (l.scale(136.0, 36.0), l.scale(160.0, 36.0));
        assert!(near > next && next > 1.0);
        assert_eq!(l.scale(200.0, 36.0), 1.0);
        assert_eq!(Lens { strength: 0.0, ..l }.scale(100.0, 36.0), 1.0);
    }

    #[test]
    fn the_dock_swells_with_its_icons() {
        assert_eq!(Lens::default().swell(), 0.0);
        assert_eq!(Lens::full(0.0).swell(), SWELL);
        let half = Lens { strength: 0.5, ..Lens::full(0.0) };
        assert!((half.swell() - SWELL / 2.0).abs() < 1e-4);
        assert!(Lens::default().at_rest() && !half.at_rest());
    }

    fn run(mut l: Lens, pace: f32) -> (f32, i32) {
        let mut n = 0;
        while let Some(next) = l.step(pace) {
            (l, n) = (next, n + 1);
        }
        (l.strength, n)
    }

    #[test]
    fn it_comes_and_goes_in_steps_and_then_rests() {
        assert_eq!(run(Lens { at: 0.0, strength: 0.0, on: true, mac: false, gap: 0.0 }, 1.0), (1.0, 8));
        assert_eq!(run(Lens { at: 0.0, strength: 1.0, on: false, mac: false, gap: 0.0 }, 1.0), (0.0, 8));
    }

    #[test]
    fn a_calm_dock_zooms_in_more_steps_and_a_quick_one_in_fewer() {
        let steps = |pace| run(Lens { at: 0.0, strength: 0.0, on: true, mac: false, gap: 0.0 }, pace);
        assert_eq!(steps(1.5).0, 1.0);
        assert!(steps(1.5).1 > 8 && steps(0.6).1 < 8, "{:?} {:?}", steps(1.5), steps(0.6));
    }

    #[test]
    fn the_mac_zoom_grows_more_and_pushes_neighbours_away_from_the_pointer() {
        let l = Lens { at: 100.0, strength: 1.0, on: true, mac: true, gap: 0.0 };
        assert!((l.scale(100.0, 40.0) - (1.0 + MAC_GROWTH)).abs() < 1e-5);
        assert!(l.scale(100.0 + MAC_SPAN - 1.0, 40.0) > 1.0 && l.scale(100.0 + MAC_SPAN + 1.0, 40.0) == 1.0);
        assert_eq!(l.push(0.0), 0.0);
        let (near, far) = (l.push(40.0), l.push(80.0));
        assert!(near > 0.0 && far > near && (l.push(-40.0) + near).abs() < 1e-4);
        assert!((l.push(1000.0) - Lens::most_push()).abs() < 1e-3);
        // Two neighbours end up about as far apart as their grown sizes need.
        let apart = 40.0 + near;
        let need = 40.0 * (l.scale(100.0, 40.0) + l.scale(140.0, 40.0)) / 2.0;
        assert!((apart - need).abs() < 2.0, "{apart} {need}");
        // With gaps between the icons only the icons grow: neighbours move
        // apart by their growth, and the gap between them stays.
        let gapped = Lens { gap: 0.2, ..l };
        let icon = 32.0;
        let need = icon * (gapped.scale(100.0, 40.0) + gapped.scale(140.0, 40.0)) / 2.0 - icon;
        assert!((gapped.push(40.0) - need).abs() < 2.0, "{} {need}", gapped.push(40.0));
        // The Windows zoom pushes nothing.
        assert_eq!(Lens { mac: false, ..l }.push(80.0), 0.0);
    }
}
