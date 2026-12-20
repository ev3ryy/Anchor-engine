use ash::{Device, Instance, vk};

/// Whole-frame GPU duration from two Vulkan timestamp queries. Disabled when the device has no
/// graphics timestamps or query-pool creation fails.
pub(crate) struct FrameTimer {
    inner: Option<Inner>,
}

struct Inner {
    device: Device,
    pool: vk::QueryPool,
    period_ms: f32,
    pending: bool,
    last_ms: Option<f32>,
}

impl FrameTimer {
    pub(crate) fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
    ) -> Self {
        Self {
            inner: Inner::new(instance, physical_device, device),
        }
    }

    pub(crate) fn collect(&mut self, device: &Device) {
        if let Some(inner) = self.inner.as_mut() {
            inner.collect(device);
        }
    }

    pub(crate) fn begin(&mut self, device: &Device, command_buffer: vk::CommandBuffer) {
        if let Some(inner) = self.inner.as_mut() {
            inner.pending = false;
            // SAFETY: `command_buffer` is recording and `pool` belongs to the same device.
            unsafe {
                device.cmd_reset_query_pool(command_buffer, inner.pool, 0, 2);
                device.cmd_write_timestamp2(
                    command_buffer,
                    vk::PipelineStageFlags2::TOP_OF_PIPE,
                    inner.pool,
                    0,
                );
            }
        }
    }

    pub(crate) fn end(&mut self, device: &Device, command_buffer: vk::CommandBuffer) {
        if let Some(inner) = self.inner.as_mut() {
            // SAFETY: `command_buffer` is recording and `pool` belongs to the same device.
            unsafe {
                device.cmd_write_timestamp2(
                    command_buffer,
                    vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                    inner.pool,
                    1,
                );
            }
        }
    }

    pub(crate) fn mark_submitted(&mut self) {
        if let Some(inner) = self.inner.as_mut() {
            inner.pending = true;
        }
    }

    pub(crate) fn discard(&mut self) {
        if let Some(inner) = self.inner.as_mut() {
            inner.pending = false;
            inner.last_ms = None;
        }
    }

    pub(crate) fn last_ms(&self) -> Option<f32> {
        self.inner.as_ref().and_then(|inner| inner.last_ms)
    }
}

impl Inner {
    fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: &Device,
    ) -> Option<Self> {
        // SAFETY: `physical_device` belongs to `instance` and is alive for the call.
        let properties = unsafe { instance.get_physical_device_properties(physical_device) };
        if properties.limits.timestamp_compute_and_graphics != vk::TRUE
            || properties.limits.timestamp_period == 0.0
        {
            return None;
        }
        let info = vk::QueryPoolCreateInfo::default()
            .query_type(vk::QueryType::TIMESTAMP)
            .query_count(2);
        // SAFETY: `info` is a valid timestamp query-pool description for a live device.
        let pool = unsafe { device.create_query_pool(&info, None) }.ok()?;
        Some(Self {
            device: device.clone(),
            pool,
            period_ms: properties.limits.timestamp_period * 1.0e-6,
            pending: false,
            last_ms: None,
        })
    }

    fn collect(&mut self, device: &Device) {
        self.last_ms = None;
        if !self.pending {
            return;
        }
        self.pending = false;
        let mut stamps = [0u64; 2];
        // SAFETY: the caller waits on the frame fence before collecting, so both queries are
        // available; `stamps` has exactly the two entries the pool holds.
        let result = unsafe {
            device.get_query_pool_results(
                self.pool,
                0,
                &mut stamps,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
            )
        };
        if result.is_ok() {
            let delta = stamps[1].wrapping_sub(stamps[0]);
            self.last_ms = Some((delta as f64 * f64::from(self.period_ms)) as f32);
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // SAFETY: `pool` was created by this device and is no longer referenced.
        unsafe { self.device.destroy_query_pool(self.pool, None) };
    }
}
