#[cfg(not(feature = "tracy"))]
use ash::vk;
#[cfg(feature = "tracy")]
use ash::vk::{self, Handle};

#[cfg(feature = "tracy")]
mod table {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    use super::*;

    static LIVE: LazyLock<Mutex<HashMap<u64, (u64, bool)>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    pub(crate) fn allocated(memory: vk::DeviceMemory, bytes: vk::DeviceSize, device_local: bool) {
        profile::track_gpu_memory(bytes as i64, device_local);
        LIVE.lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(memory.as_raw(), (bytes, device_local));
    }

    pub(crate) fn freed(memory: vk::DeviceMemory) {
        let Some((bytes, device_local)) = LIVE
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&memory.as_raw())
        else {
            return;
        };
        profile::track_gpu_memory(-(bytes as i64), device_local);
    }
}

#[cfg(not(feature = "tracy"))]
mod table {
    use super::*;

    pub(crate) fn allocated(
        _memory: vk::DeviceMemory,
        _bytes: vk::DeviceSize,
        _device_local: bool,
    ) {
    }

    pub(crate) fn freed(_memory: vk::DeviceMemory) {}
}

pub(crate) use table::{allocated, freed};
