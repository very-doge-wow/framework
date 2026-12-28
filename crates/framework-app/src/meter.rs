//! Level meter of the mixed audio that is being played.

use crate::theme;
use egui::{Color32, Pos2, Rect, Sense, Vec2};

/// The quietest level shown, in decibels.
const FLOOR_DB: f32 = -60.0;
/// How fast the bars fall, in decibels per second.
const FALL_DB: f32 = 30.0;
const SIZE: Vec2 = Vec2::new(130.0, 14.0);
/// Width of the light that shows clipping.
const LIGHT: f32 = 7.0;

/// Levels from which the bars are drawn in the next colour.
const ZONES: [(f32, Color32); 3] = [
    (FLOOR_DB, theme::AUDIO_LANE_ICON),
    (-12.0, Color32::from_rgb(0xe8, 0xc5, 0x47)),
    (-3.0, theme::PLAYHEAD),
];

/// The level of the left and right channel.
#[derive(Debug, Clone, PartialEq)]
pub struct Meter {
    levels: [f32; 2],
    clipped: bool,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            levels: [FLOOR_DB; 2],
            clipped: false,
        }
    }
}

impl Meter {
    /// Rises to `peaks`, the loudest samples of the last `dt` seconds, at once
    /// and falls slowly.
    pub fn update(&mut self, peaks: [f32; 2], dt: f32) {
        for (level, peak) in self.levels.iter_mut().zip(peaks) {
            let db = 20.0 * peak.log10();
            *level = db.max(*level - FALL_DB * dt).max(FLOOR_DB);
            self.clipped |= peak > 1.0;
        }
    }

    pub fn reset_clipped(&mut self) {
        self.clipped = false;
    }

    /// The louder channel in decibels, `None` while nothing is heard.
    pub fn level(&self) -> Option<f32> {
        let db = self.levels[0].max(self.levels[1]);
        (db > FLOOR_DB).then_some(db)
    }

    pub fn clipped(&self) -> bool {
        self.clipped
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(SIZE, Sense::click());
        if response.clicked() {
            self.reset_clipped();
        }
        let painter = ui.painter();
        let light = Rect::from_min_max(Pos2::new(rect.right() - LIGHT, rect.top()), rect.max);
        let color = if self.clipped {
            theme::PLAYHEAD
        } else {
            theme::LANE
        };
        painter.rect_filled(light, 1.5, color);
        let bars = Rect::from_min_max(rect.min, Pos2::new(light.left() - 2.0, rect.bottom()));
        let x = |db: f32| bars.left() + (db / FLOOR_DB).mul_add(-1.0, 1.0) * bars.width();
        let height = (bars.height() - 2.0) / 2.0;
        for (i, level) in self.levels.into_iter().enumerate() {
            let top = bars.top() + i as f32 * (height + 2.0);
            let bar = |from: f32, to: f32| {
                Rect::from_min_max(Pos2::new(x(from), top), Pos2::new(x(to), top + height))
            };
            painter.rect_filled(bar(FLOOR_DB, 0.0), 1.0, theme::LANE);
            for (z, (from, color)) in ZONES.into_iter().enumerate() {
                let to = ZONES.get(z + 1).map_or(0.0, |next| next.0).min(level);
                if to > from {
                    painter.rect_filled(bar(from, to), 0.0, color);
                }
            }
        }
        let level = self
            .level()
            .map_or("−∞ dB".to_owned(), |db| format!("{db:.1} dB"));
        response.on_hover_text(if self.clipped {
            format!("Output level: {level}. It was too loud and is distorted; click to reset")
        } else {
            format!("Output level: {level}")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rises_at_once_and_falls_slowly() {
        let mut m = Meter::default();
        assert_eq!(m.level(), None);
        m.update([0.1, 0.5], 0.1);
        assert!((m.levels[0] + 20.0).abs() < 1e-3);
        assert!((m.level().unwrap() + 6.02).abs() < 0.01);
        m.update([0.0; 2], 0.1);
        assert!((m.levels[0] + 23.0).abs() < 1e-3);
        m.update([0.0; 2], 10.0);
        assert_eq!(m, Meter::default());
    }

    #[test]
    fn clipping_stays_visible_until_reset() {
        let mut m = Meter::default();
        m.update([1.0, 1.0], 0.1);
        assert!(!m.clipped());
        m.update([0.2, 1.1], 0.1);
        m.update([0.0; 2], 10.0);
        assert!(m.clipped());
        m.reset_clipped();
        assert!(!m.clipped());
    }
}
