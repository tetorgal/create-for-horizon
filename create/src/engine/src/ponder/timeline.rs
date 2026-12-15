//! Ponder's clock and its timeline bar (`PonderUI`, `PonderProgressBar`). Times are in ticks.
//!
//! Adapted from leanwrldd's Create-Horizon (MIT).

/// Where a scene is: it runs on from `tick` since `since` (seconds on any steady clock), or is
/// held there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playback {
    tick: f32,
    since: Option<f64>,
}

impl Playback {
    pub fn start(now: f64) -> Self {
        Self {
            tick: 0.0,
            since: Some(now),
        }
    }

    /// The tick at `now`, at most `limit`; `advance` says where running on from a tick for some
    /// ticks leads (comfy reading is slower under a caption).
    pub fn tick(self, now: f64, limit: f32, advance: impl FnOnce(f32, f32) -> f32) -> f32 {
        let elapsed = self
            .since
            .map_or(0.0, |s| ((now - s).max(0.0) * 20.0) as f32);
        advance(self.tick, elapsed).min(limit)
    }

    pub fn set(&mut self, tick: f32, now: f64, running: bool) {
        self.tick = tick;
        self.since = running.then_some(now);
    }

    pub fn running(self) -> bool {
        self.since.is_some()
    }
}

/// How far the Ponder key has been held over an item, 0 to 1 (`PonderTooltipHandler`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hold(f32);

impl Hold {
    /// A client tick over the item, the key `down` or not: true when the hold is done.
    pub fn tick(&mut self, down: bool) -> bool {
        if !down {
            self.0 = (self.0 - 0.05).max(0.0);
            return false;
        }
        if self.0 >= 1.0 {
            self.0 = 0.0;
            return true;
        }
        self.0 = (self.0 + self.0.max(0.25) * 0.25).min(1.0);
        false
    }

    /// `makeProgressBar`: how many of `total` bars are lit; none while the key was not held.
    pub fn bars(self, total: usize) -> Option<usize> {
        let lit = (self.0 * 8.0 / 7.0).min(1.0) * total as f32;
        (self.0 > 0.0).then_some(lit as usize)
    }
}

/// The pixels the bar's fill and markers are drawn over: its inside.
fn inner(width: f32) -> f32 {
    (width - 2.0).max(1.0)
}

/// Where the marker at `mark` is drawn on a bar at `x`, `width` wide.
pub fn mark_x(x: f32, width: f32, mark: f32, duration: f32) -> f32 {
    x + inner(width) * mark / duration
}

/// `PonderProgressBar.getHoveredKeyframeIndex`: the marker a pointer at `mouse` is on, the last
/// one at or before it, or the scene's end when that is nearer.
pub fn hovered_mark(x: f32, width: f32, mouse: f32, duration: f32, marks: &[f32]) -> Option<f32> {
    let last = *marks.last()?;
    let tick = (mouse - x) * duration / inner(width);
    if marks.len() < 2 {
        return None;
    }
    if duration - tick < (tick - last) / 2.0 {
        return Some(duration);
    }
    let pixel = duration / inner(width);
    let after = marks.partition_point(|&m| m <= tick + pixel);
    Some(marks[after.saturating_sub(1)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(tick: f32, elapsed: f32) -> f32 {
        tick + elapsed
    }

    #[test]
    fn it_runs_holds_and_resumes() {
        let mut p = Playback::start(10.0);
        assert_eq!(p.tick(11.0, 100.0, plain), 20.0);
        p.set(20.0, 11.0, false);
        assert_eq!(p.tick(50.0, 100.0, plain), 20.0);
        p.set(20.0, 50.0, true);
        assert_eq!(p.tick(51.0, 100.0, plain), 40.0);
        assert_eq!(p.tick(500.0, 100.0, plain), 100.0);
    }

    #[test]
    fn the_key_is_held_half_a_second() {
        let mut hold = Hold::default();
        assert_eq!(hold.bars(20), None);
        let ticks = (1..40).find(|_| hold.tick(true)).unwrap();
        assert_eq!(ticks, 12);
        hold.tick(true);
        hold.tick(true);
        assert!(hold.bars(20).unwrap() > 0);
        for _ in 0..3 {
            assert!(!hold.tick(false));
        }
        assert_eq!(hold.bars(20), None);
    }

    #[test]
    fn a_pointer_on_a_marker_picks_it() {
        // 200 pixels inside for 200 ticks: a pixel is a tick.
        let marks = [0.0, 40.0, 100.0];
        let at = |tick: f32| hovered_mark(10.0, 202.0, 10.0 + tick, 200.0, &marks);
        for m in marks {
            assert_eq!(at(m), Some(m));
        }
        assert_eq!(at(70.0), Some(40.0));
        assert_eq!(at(190.0), Some(200.0));
        assert_eq!(hovered_mark(10.0, 202.0, 50.0, 200.0, &[0.0]), None);
    }
}
