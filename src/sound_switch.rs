//! Two song-scoped controller switches. Only explicitly confirmed mappings
//! are serialized. The device index and macro IDs are resolved on the UI.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Absolute,
    Momentary,
    Toggle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub port: String,
    pub channel: u8,
    pub cc: u8,
    pub mode: Mode,
    pub name: String,
    pub amount: u8,
}

pub type Bindings = [Option<Binding>; 2];
pub fn empty(b: &Bindings) -> bool {
    b.iter().all(Option::is_none)
}

// Bank, expression sensors, sustain and channel-mode messages cannot be
// repurposed. CC 66/68 are intentionally not presumed to be either button.
pub fn eligible(cc: u8) -> bool {
    !matches!(cc,0..=2|32..=34|64|120..=255)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub id: u32,
    pub rig: u8,
    pub base: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub device: u32,
    pub channel: u8,
    pub cc: u8,
    pub mode: Mode,
    pub amount: u8,
    pub targets: [Option<Target>; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Plan {
    pub song: usize,
    pub slots: [Option<Slot>; 2],
}
