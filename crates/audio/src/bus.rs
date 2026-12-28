use scene::AudioBus;

use crate::MAX_VOLUME;
use crate::dsp::Ramp;

pub(crate) const BUS_COUNT: usize = 4;

pub(crate) struct Buses {
    volumes: [f32; BUS_COUNT],
    muted: [bool; BUS_COUNT],
    gains: [Ramp; BUS_COUNT],
}

impl Buses {
    pub(crate) fn new() -> Self {
        Self {
            volumes: [1.0; BUS_COUNT],
            muted: [false; BUS_COUNT],
            gains: [Ramp::new(1.0); BUS_COUNT],
        }
    }

    fn index(bus: AudioBus) -> usize {
        bus.index() as usize
    }

    pub(crate) fn set_volume(&mut self, bus: AudioBus, volume: f32, smooth: u32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, MAX_VOLUME)
        } else {
            0.0
        };
        let index = Self::index(bus);
        self.volumes[index] = volume;
        let target = if self.muted[index] { 0.0 } else { volume };
        self.gains[index].set_target(target, smooth);
    }

    pub(crate) fn set_mute(&mut self, bus: AudioBus, mute: bool, smooth: u32) {
        let index = Self::index(bus);
        self.muted[index] = mute;
        let target = if mute { 0.0 } else { self.volumes[index] };
        self.gains[index].set_target(target, smooth);
    }

    pub(crate) fn advance(&mut self) -> [f32; BUS_COUNT] {
        let mut gains = [0.0f32; BUS_COUNT];
        for (index, gain) in gains.iter_mut().enumerate() {
            *gain = self.gains[index].next();
        }
        gains
    }
}
