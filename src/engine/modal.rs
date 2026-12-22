//! Motor modal central: `Normal / Interact / Visual`; operator-pending es
//! transitorio dentro de Normal.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Interact,
    Visual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Modal {
    mode: Mode,
    pending_op: Option<char>,
    count: Option<u32>,
}

impl Modal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn pending_op(&self) -> Option<char> {
        self.pending_op
    }

    pub fn count(&self) -> Option<u32> {
        self.count
    }

    fn reset_pending(&mut self) {
        self.pending_op = None;
        self.count = None;
    }

    pub fn enter_interact(&mut self) {
        self.reset_pending();
        self.mode = Mode::Interact;
    }

    /// `Esc`: Interact/Visual vuelven a Normal. Devuelve true si cambió de modo.
    pub fn escape(&mut self) -> bool {
        match self.mode {
            Mode::Normal => {
                self.reset_pending();
                false
            }
            Mode::Interact | Mode::Visual => {
                self.mode = Mode::Normal;
                self.reset_pending();
                true
            }
        }
    }

    pub fn enter_visual(&mut self) {
        if self.mode == Mode::Normal {
            self.mode = Mode::Visual;
            self.reset_pending();
        }
    }

    pub fn push_pending_op(&mut self, op: char) {
        if self.mode == Mode::Normal {
            self.pending_op = Some(op);
        }
    }

    pub fn take_pending_op(&mut self) -> Option<char> {
        self.pending_op.take()
    }

    pub fn push_count(&mut self, digit: char) {
        if self.mode != Mode::Normal {
            return;
        }
        if let Some(d) = digit.to_digit(10) {
            let n = self.count.unwrap_or(0).saturating_mul(10).saturating_add(d);
            self.count = Some(n);
        }
    }

    pub fn take_count(&mut self) -> Option<u32> {
        self.count.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interact_roundtrip() {
        let mut m = Modal::new();
        m.enter_interact();
        assert_eq!(m.mode(), Mode::Interact);
        assert!(m.escape());
        assert_eq!(m.mode(), Mode::Normal);
        assert!(!m.escape());
    }

    #[test]
    fn visual_returns_to_normal() {
        let mut m = Modal::new();
        m.enter_visual();
        assert_eq!(m.mode(), Mode::Visual);
        m.escape();
        assert_eq!(m.mode(), Mode::Normal);
    }

    #[test]
    fn operator_pending_is_transient() {
        let mut m = Modal::new();
        m.push_pending_op('d');
        assert_eq!(m.pending_op(), Some('d'));
        assert_eq!(m.take_pending_op(), Some('d'));
        assert_eq!(m.pending_op(), None);
    }

    #[test]
    fn counts_accumulate_and_reset() {
        let mut m = Modal::new();
        m.push_count('1');
        m.push_count('2');
        assert_eq!(m.count(), Some(12));
        assert_eq!(m.take_count(), Some(12));
        assert_eq!(m.count(), None);
    }
}
