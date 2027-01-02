use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ash::vk;
use ash::vk::Handle;

static DEVICE_BYTES: AtomicU64 = AtomicU64::new(0);
static HOST_BYTES: AtomicU64 = AtomicU64::new(0);

static LIVE: LazyLock<Mutex<HashMap<u64, (u64, bool)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn allocated(memory: vk::DeviceMemory, bytes: vk::DeviceSize, device_local: bool) {
    if device_local {
        DEVICE_BYTES.fetch_add(bytes, Ordering::Relaxed);
    } else {
        HOST_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
    #[cfg(feature = "tracy")]
    profile::track_gpu_memory(bytes as i64, device_local);
    LIVE.lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(memory.as_raw(), (bytes, device_local));
}

pub(crate) fn freed(memory: vk::DeviceMemory) {
    let removed = LIVE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(&memory.as_raw());
    let Some((bytes, device_local)) = removed else {
        return;
    };
    if device_local {
        DEVICE_BYTES.fetch_sub(bytes, Ordering::Relaxed);
    } else {
        HOST_BYTES.fetch_sub(bytes, Ordering::Relaxed);
    }
    #[cfg(feature = "tracy")]
    profile::track_gpu_memory(-(bytes as i64), device_local);
}

pub(crate) fn device_bytes() -> u64 {
    DEVICE_BYTES.load(Ordering::Relaxed)
}

#[allow(dead_code)]
pub(crate) fn host_bytes() -> u64 {
    HOST_BYTES.load(Ordering::Relaxed)
}
