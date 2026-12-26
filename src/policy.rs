#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    #[default]
    Desktop,
    Work,
    Game,
}

pub struct Planner {
    current: Mode,
    pending_since: Option<u64>,
    game_delay_ms: u64,
}
impl Default for Planner {
    fn default() -> Self {
        Self::with_game_delay(crate::delay::DEFAULT_SECONDS)
    }
}
impl Planner {
    pub fn with_game_delay(seconds: u8) -> Self {
        Self {
            current: Mode::Desktop,
            pending_since: None,
            game_delay_ms: u64::from(seconds.min(crate::delay::MAX_SECONDS)) * 1000,
        }
    }
    pub fn scan_failed(&mut self) {
        self.pending_since = None;
    }
    pub fn update(&mut self, now_seconds: u64, desired: Mode) -> Mode {
        self.update_ms(now_seconds.saturating_mul(1000), desired)
    }
    pub fn update_ms(&mut self, now: u64, desired: Mode) -> Mode {
        if desired >= self.current {
            self.current = desired;
            self.pending_since = None;
        } else {
            let since = *self.pending_since.get_or_insert(now);
            if now >= since.saturating_add(self.exit_delay_ms()) {
                self.current = desired;
                self.pending_since = None;
            }
        }
        self.current
    }
    pub fn deadline_ms(&self) -> Option<u64> {
        self.pending_since
            .map(|since| since.saturating_add(self.exit_delay_ms()))
    }
    fn exit_delay_ms(&self) -> u64 {
        match self.current {
            Mode::Game => self.game_delay_ms,
            Mode::Work => 5000,
            Mode::Desktop => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_deadline_survives_changes_of_lower_target() {
        let mut p = Planner::default();
        assert_eq!(p.update_ms(0, Mode::Game), Mode::Game);
        assert_eq!(p.update_ms(1000, Mode::Work), Mode::Game);
        assert_eq!(p.deadline_ms(), Some(3000));
        assert_eq!(p.update_ms(2200, Mode::Desktop), Mode::Game);
        assert_eq!(p.deadline_ms(), Some(3000));
        assert_eq!(p.update_ms(3000, Mode::Desktop), Mode::Desktop);
    }

    #[test]
    fn game_return_resets_timer_and_work_keeps_five_seconds() {
        let mut p = Planner::with_game_delay(4);
        p.update_ms(0, Mode::Game);
        p.update_ms(1000, Mode::Desktop);
        assert_eq!(p.update_ms(2500, Mode::Game), Mode::Game);
        assert_eq!(p.deadline_ms(), None);
        p.update_ms(3000, Mode::Work);
        assert_eq!(p.deadline_ms(), Some(7000));
        assert_eq!(p.update_ms(7000, Mode::Work), Mode::Work);
        assert_eq!(p.update_ms(8000, Mode::Desktop), Mode::Work);
        assert_eq!(p.deadline_ms(), Some(13000));
        assert_eq!(p.update_ms(13000, Mode::Desktop), Mode::Desktop);
    }

    #[test]
    fn zero_game_delay_exits_immediately() {
        let mut p = Planner::with_game_delay(0);
        p.update_ms(0, Mode::Game);
        assert_eq!(p.update_ms(1, Mode::Work), Mode::Work);
        assert_eq!(p.deadline_ms(), None);
        assert_eq!(p.update_ms(2, Mode::Desktop), Mode::Work);
        assert_eq!(p.update_ms(5002, Mode::Desktop), Mode::Desktop);
    }
}
