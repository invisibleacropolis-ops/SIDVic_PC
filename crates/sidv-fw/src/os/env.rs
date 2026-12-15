//! The software envelope: one component for the filter envelope and the four mod
//! envelopes. Attack, decay and release are 0-127 stage times in updates
//! (`curves::filter_env_updates`); sustain is a level 0-127.

use super::curves;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Envelope {
    stage: Stage,
    level: f32,
}

impl Envelope {
    /// Start the attack (from the current level).
    pub fn trigger(&mut self) {
        self.stage = Stage::Attack;
    }

    /// Start the release (from the current level); nothing when idle.
    pub fn release(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    pub fn idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// The level, 0..1.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// One update.
    pub fn update(&mut self, attack: u8, decay: u8, sustain: u8, release: u8) {
        let sus = f32::from(sustain) / 127.0;
        match self.stage {
            Stage::Idle | Stage::Sustain => {}
            Stage::Attack => {
                self.level += 1.0 / curves::filter_env_updates(attack);
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.level -= (1.0 - sus) / curves::filter_env_updates(decay);
                if self.level <= sus {
                    self.level = sus;
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Release => {
                self.level -= 1.0 / curves::filter_env_updates(release);
                if self.level <= 0.0 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        if self.stage == Stage::Sustain {
            self.level = sus;
        }
    }
}
