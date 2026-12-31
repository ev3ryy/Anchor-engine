//! Per-client interest and priority hook evaluated before serialization.

use crate::schema::NetId;
use crate::state::EntityState;

/// `None` hides the entity from this viewer; a higher priority value is sent first under budget
/// pressure. The server always keeps the viewer's own entity regardless of the hook.
pub trait Interest: Send {
    fn relevance(&self, viewer: Option<NetId>, id: NetId, state: &EntityState) -> Option<u8>;
}

/// Default authoritative filter: every entity is relevant with normal priority.
#[derive(Clone, Copy, Debug, Default)]
pub struct AllVisible;

impl Interest for AllVisible {
    fn relevance(&self, _viewer: Option<NetId>, _id: NetId, _state: &EntityState) -> Option<u8> {
        Some(64)
    }
}
