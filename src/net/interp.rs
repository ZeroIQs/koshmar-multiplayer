use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub recv_ms: u64,
    pub seq: u32,
    pub pos: [f64; 3],
    pub rot: [f64; 3],
    pub vel: [f64; 3],
    pub flags: u16,
}

#[derive(Default)]
pub struct InterpBuffer {
    samples: VecDeque<Snapshot>,
    last_seq: u32,
}

/// 55ms interpolation buffer smooths out internet Steam P2P jitter without noticeable lag.
const INTERP_DELAY_MS: u64 = 55;
const MAX_EXTRAP_SEC: f64 = 0.08;

impl InterpBuffer {
    pub fn push(&mut self, snap: Snapshot) {
        if self.samples.back().map_or(false, |b| snap.seq <= b.seq && snap.seq.wrapping_sub(b.seq) > 0x8000_0000) {
            return;
        }
        self.last_seq = snap.seq;
        self.samples.push_back(snap);
        while self.samples.len() > 16 {
            self.samples.pop_front();
        }
    }

    pub fn sample(&self, now_ms: u64) -> Option<([f64; 3], [f64; 3], [f64; 3], u16)> {
        if self.samples.is_empty() {
            return None;
        }
        if self.samples.len() == 1 {
            let s = self.samples[0];
            return Some((s.pos, s.rot, s.vel, s.flags));
        }

        let render_ms = now_ms.saturating_sub(INTERP_DELAY_MS);

        // Find bracketing pair [a, b] where a.recv_ms <= render_ms <= b.recv_ms
        for i in 0..self.samples.len() - 1 {
            let a = self.samples[i];
            let b = self.samples[i + 1];
            if a.recv_ms <= render_ms && render_ms <= b.recv_ms {
                let dt = (b.recv_ms - a.recv_ms).max(1) as f64;
                let t = ((render_ms - a.recv_ms) as f64 / dt).clamp(0.0, 1.0);
                let pos = lerp3(a.pos, b.pos, t);
                let rot = [
                    lerp_angle(a.rot[0], b.rot[0], t),
                    lerp_angle(a.rot[1], b.rot[1], t),
                    lerp_angle(a.rot[2], b.rot[2], t),
                ];
                let vel = lerp3(a.vel, b.vel, t);
                return Some((pos, rot, vel, b.flags));
            }
        }

        // Extrapolate slightly forward from latest snapshot using velocity
        let last = *self.samples.back()?;
        let dt_sec = ((now_ms.saturating_sub(last.recv_ms)) as f64 / 1000.0).min(MAX_EXTRAP_SEC);
        let pos = [
            last.pos[0] + last.vel[0] * dt_sec,
            last.pos[1] + last.vel[1] * dt_sec,
            last.pos[2] + last.vel[2] * dt_sec,
        ];
        Some((pos, last.rot, last.vel, last.flags))
    }
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn lerp_angle(a: f64, b: f64, t: f64) -> f64 {
    let mut diff = (b - a) % 360.0;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    a + diff * t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_midpoint_and_wraps_yaw() {
        let mut buf = InterpBuffer::default();
        buf.push(Snapshot {
            recv_ms: 100,
            seq: 1,
            pos: [0.0, 0.0, 0.0],
            rot: [0.0, 170.0, 0.0],
            vel: [100.0, 0.0, 0.0],
            flags: 0,
        });
        buf.push(Snapshot {
            recv_ms: 120,
            seq: 2,
            pos: [100.0, 0.0, 0.0],
            rot: [0.0, -170.0, 0.0],
            vel: [100.0, 0.0, 0.0],
            flags: 1,
        });
        // render_ms = 165 - 55 = 110 (exact midpoint between 100 and 120)
        let (pos, rot, _, flags) = buf.sample(165).expect("sample");
        assert!((pos[0] - 50.0).abs() < 1e-6);
        assert!((rot[1] - 180.0).abs() < 1e-6);
        assert_eq!(flags, 1);
    }
}
