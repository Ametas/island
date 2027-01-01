//! Пружина: сохраняет скорость при смене цели, поэтому анимации можно прерывать без рывков.

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub target: f32,
    stiffness: f32,
    damping: f32,
    /// Отклонение, при котором движение считается законченным.
    eps: f32,
}

const STEP: f32 = 1.0 / 480.0;

impl Spring {
    /// `response` — примерный период в секундах, `ratio` — затухание (1.0 — без отскока).
    pub fn new(x: f32, response: f32, ratio: f32, eps: f32) -> Self {
        let omega = std::f32::consts::TAU / response;
        Self { x, v: 0.0, target: x, stiffness: omega * omega, damping: 2.0 * ratio * omega, eps }
    }

    pub fn step(&mut self, dt: f32) {
        if self.settled() {
            return self.snap();
        }
        let mut left = dt;
        while left > 0.0 {
            let h = left.min(STEP);
            self.v += (self.stiffness * (self.target - self.x) - self.damping * self.v) * h;
            self.x += self.v * h;
            left -= h;
        }
        if self.settled() {
            self.snap();
        }
    }

    pub fn snap(&mut self) {
        self.x = self.target;
        self.v = 0.0;
    }

    pub fn settled(&self) -> bool {
        (self.x - self.target).abs() < self.eps && self.v.abs() < self.eps * 10.0
    }
}
