//! Switch edges are handled before the matrix. Macro movement follows the
//! audio clock, including while the Wayland window is occluded.
use super::*;
use crate::sound_switch::{eligible, Mode, Plan, Target};

#[derive(Default, Clone, Copy)]
struct Button {
    down: bool,
    on: bool,
}

#[derive(Clone, Copy)]
struct Fade {
    target: Target,
    value: f32,
    goal: f32,
}

#[derive(Default)]
pub(super) struct Switches {
    plan: Plan,
    buttons: [Button; 2],
    // Enough for the full old and new plan during a song change.
    fades: [Option<Fade>; 32],
}

impl Switches {
    pub fn configure(&mut self, plan: Plan) {
        for (i, b) in self.buttons.iter_mut().enumerate() {
            let same = self.plan.song == plan.song
                && self.plan.slots[i].zip(plan.slots[i]).is_some_and(|(a, z)| {
                    (a.device, a.channel, a.cc, a.mode) == (z.device, z.channel, z.cc, z.mode)
                });
            if !same {
                *b = Button::default();
            }
        }
        self.plan = plan;
    }
    pub fn take(&mut self, source: SourceId, ch: u8, cc: u8, value: u8) -> bool {
        let SourceId::Hardware(device) = source else {
            return false;
        };
        if !eligible(cc) {
            return false;
        }
        for (slot, b) in self.plan.slots.iter().zip(&mut self.buttons) {
            let Some(s) = slot else { continue };
            if (s.device, s.channel, s.cc) != (device, ch, cc) {
                continue;
            }
            let down = value >= 64;
            match s.mode {
                Mode::Toggle if down && !b.down => b.on = !b.on,
                Mode::Toggle => {}
                Mode::Absolute | Mode::Momentary => b.on = down,
            }
            b.down = down;
            return true;
        }
        false
    }
    pub fn release(&mut self) {
        self.buttons.fill(Button::default());
    }
}

impl GraphEngine {
    pub(super) fn tick_sound_switches(&mut self, frames: usize) {
        let s = &mut self.sound_switches;
        let mut flags = 0u32;
        for f in s.fades.iter_mut().flatten() {
            f.goal = f.target.base;
        }
        for (i, (slot, b)) in s.plan.slots.iter().zip(&s.buttons).enumerate() {
            let Some(slot) = slot else { continue };
            for &target in slot.targets.iter().flatten() {
                if !self
                    .rig_zones
                    .get(target.rig as usize)
                    .is_some_and(|z| z.live)
                {
                    continue;
                }
                flags |= 4 << i;
                if !b.on {
                    continue;
                }
                flags |= 1 << i;
                let found = s
                    .fades
                    .iter()
                    .position(|f| f.is_some_and(|f| f.target.id == target.id));
                let Some(idx) = found.or_else(|| s.fades.iter().position(Option::is_none)) else {
                    continue;
                };
                let f = s.fades[idx].get_or_insert(Fade {
                    target,
                    value: target.base,
                    goal: target.base,
                });
                f.target = target;
                f.goal = slot.amount.min(127) as f32 / 127.0;
            }
        }
        self.edge_levels.switches.store(flags, Ordering::Relaxed);
        let step = frames as f32 / (0.12 * self.sample_rate as f32);
        for i in 0..self.sound_switches.fades.len() {
            let Some(f) = &mut self.sound_switches.fades[i] else {
                continue;
            };
            let before = f.value;
            let delta = f.goal - f.value;
            f.value = if delta.abs() <= step {
                f.goal
            } else {
                f.value + step.copysign(delta)
            };
            let (id, v, done) = (
                f.target.id,
                f.value,
                f.value == f.target.base && f.goal == f.target.base,
            );
            if done {
                self.sound_switches.fades[i] = None;
            }
            if v != before {
                self.apply_macro(id, v as f64);
            }
        }
    }
}
