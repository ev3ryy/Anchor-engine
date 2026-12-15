//! Typed multi-component queries.
//!
//! A query is a tuple of `&T` (read) and `&mut T` (write) accessors, two to six of them. Reads
//! yield `&T`; writes yield [`Mut`], which stamps the scene's change epoch when written through.
//! Iteration follows the first element's column: two queries over the same components see the
//! same entity sequence.

use crate::column::ErasedColumn;
use super::{Component, ComponentId, Mut};
use crate::{Column, Entity, Scene};

/// Most components one query may name.
pub const MAX_QUERY_ARITY: usize = 6;

/// One tuple element: `&T` reads, `&mut T` writes.
pub trait Element {
    /// The component type this accessor names.
    type Typed: Component;
    /// What one entity yields.
    type Item<'a>;
    /// The column borrow held while entities are visited.
    type Fetch<'a>;

    fn id() -> ComponentId;
    fn read_fetch<'a>(column: &'a dyn ErasedColumn) -> Option<Self::Fetch<'a>>;
    fn write_fetch<'a>(column: &'a mut dyn ErasedColumn) -> Option<Self::Fetch<'a>>;
    fn get<'a>(fetch: Self::Fetch<'a>, entity: Entity, epoch: u64) -> Option<Self::Item<'a>>;
}

/// A read-only tuple element: building a fetch never needs `&mut`.
pub trait ReadElement: Element {}

impl<T: Component> Element for &T {
    type Typed = T;
    type Item<'a> = &'a T;
    type Fetch<'a> = &'a Column<T>;

    fn id() -> ComponentId {
        T::id()
    }

    fn read_fetch<'a>(column: &'a dyn ErasedColumn) -> Option<Self::Fetch<'a>> {
        column.as_any().downcast_ref::<Column<T>>()
    }

    fn write_fetch<'a>(column: &'a mut dyn ErasedColumn) -> Option<Self::Fetch<'a>> {
        column.as_any_mut().downcast_ref::<Column<T>>()
    }

    fn get<'a>(fetch: Self::Fetch<'a>, entity: Entity, _epoch: u64) -> Option<Self::Item<'a>> {
        fetch.get(entity)
    }
}

impl<T: Component> ReadElement for &T {}

impl<T: Component> Element for &mut T {
    type Typed = T;
    type Item<'a> = Mut<'a, T>;
    type Fetch<'a> = &'a mut Column<T>;

    fn id() -> ComponentId {
        T::id()
    }

    fn read_fetch<'a>(_column: &'a dyn ErasedColumn) -> Option<Self::Fetch<'a>> {
        None
    }

    fn write_fetch<'a>(column: &'a mut dyn ErasedColumn) -> Option<Self::Fetch<'a>> {
        column.as_any_mut().downcast_mut::<Column<T>>()
    }

    fn get<'a>(fetch: Self::Fetch<'a>, entity: Entity, epoch: u64) -> Option<Self::Item<'a>> {
        fetch.get_mut(entity, epoch)
    }
}

/// A query over immutable accessors.
pub trait ReadQuery {
    const ARITY: usize;
    type Item<'a>;
    type Fetch<'a>;

    fn ids() -> [ComponentId; MAX_QUERY_ARITY];
    fn fetch<'a>(scene: &'a Scene, slots: &[usize; MAX_QUERY_ARITY]) -> Option<Self::Fetch<'a>>;
    fn get<'a>(
        fetch: Self::Fetch<'a>,
        entity: Entity,
        epoch: u64,
    ) -> Option<Self::Item<'a>>;
}

/// A query over any accessors, mutable ones included.
pub trait QueryMut {
    const ARITY: usize;
    type Item<'a>;
    type Fetch<'a>;

    fn ids() -> [ComponentId; MAX_QUERY_ARITY];
    fn fetch<'a>(scene: &'a mut Scene, slots: &[usize; MAX_QUERY_ARITY]) -> Option<Self::Fetch<'a>>;
    fn get<'a>(
        fetch: Self::Fetch<'a>,
        entity: Entity,
        epoch: u64,
    ) -> Option<Self::Item<'a>>;
}

#[allow(non_snake_case)]
macro_rules! query_tuple {
    ($arity:expr; $($element:ident $index:tt),+) => {
        impl<$($element: ReadElement),+> ReadQuery for ($($element,)+) {
            const ARITY: usize = $arity;
            type Item<'a> = ($($element::Item<'a>,)+);
            type Fetch<'a> = ($($element::Fetch<'a>,)+);

            fn ids() -> [ComponentId; MAX_QUERY_ARITY] {
                let mut ids = [ComponentId::Name; MAX_QUERY_ARITY];
                let mut index = 0;
                $(ids[index] = <$element as Element>::id(); index += 1;)+
                let _ = index;
                ids
            }

            fn fetch<'a>(
                scene: &'a Scene,
                slots: &[usize; MAX_QUERY_ARITY],
            ) -> Option<Self::Fetch<'a>> {
                let mut fetches: [Option<&'a dyn ErasedColumn>; MAX_QUERY_ARITY] =
                    [None; MAX_QUERY_ARITY];
                for (fetch, slot) in fetches.iter_mut().zip(slots.iter()).take($arity) {
                    *fetch = scene.columns.get(*slot)?.as_deref();
                }
                let mut cursor = fetches.iter();
                Some(($(
                    <$element as Element>::read_fetch((*cursor.next()?)?)?,
                )+))
            }

            fn get<'a>(
                fetch: Self::Fetch<'a>,
                entity: Entity,
                epoch: u64,
            ) -> Option<Self::Item<'a>> {
                #[allow(non_snake_case)]
                let ($($element,)+) = fetch;
                Some(($(<$element as Element>::get($element, entity, epoch)?,)+))
            }

        }

        impl<$($element: Element),+> QueryMut for ($($element,)+) {
            const ARITY: usize = $arity;
            type Item<'a> = ($($element::Item<'a>,)+);
            type Fetch<'a> = ($($element::Fetch<'a>,)+);

            fn ids() -> [ComponentId; MAX_QUERY_ARITY] {
                let mut ids = [ComponentId::Name; MAX_QUERY_ARITY];
                let mut index = 0;
                $(ids[index] = <$element as Element>::id(); index += 1;)+
                let _ = index;
                ids
            }

            fn fetch<'a>(
                scene: &'a mut Scene,
                slots: &[usize; MAX_QUERY_ARITY],
            ) -> Option<Self::Fetch<'a>> {
                // `get_disjoint_mut` wants a fixed-size array literal of exactly `ARITY` indices.
                let Ok(borrowed) = scene.columns.get_disjoint_mut([$(slots[$index]),+]) else {
                    return None;
                };
                #[allow(unused_mut, non_snake_case)]
                let [$(mut $element),+] = borrowed;
                Some(($(
                    <$element as Element>::write_fetch({
                        let boxed: &mut Box<dyn ErasedColumn> = $element.as_mut()?;
                        &mut **boxed
                    })?,
                )+))
            }

            fn get<'a>(
                fetch: Self::Fetch<'a>,
                entity: Entity,
                epoch: u64,
            ) -> Option<Self::Item<'a>> {
                #[allow(non_snake_case)]
                let ($($element,)+) = fetch;
                Some(($(<$element as Element>::get($element, entity, epoch)?,)+))
            }

        }
    };
}

query_tuple!(2; A 0, B 1);
query_tuple!(3; A 0, B 1, C 2);
query_tuple!(4; A 0, B 1, C 2, D 3);
query_tuple!(5; A 0, B 1, C 2, D 3, E 4);
query_tuple!(6; A 0, B 1, C 2, D 3, E 4, F 5);

impl Scene {
    /// Every entity holding all components of `Q`, in the driver column's dense order.
    pub fn query<'a, Q: ReadQuery>(&'a self) -> QueryIter<'a, Q> {
        let _ = profile::span!("scene query", profile::COLOR_SCENE);
        let ids = Q::ids();
        let slots = self.query_slots(&ids, Q::ARITY);
        let count = self
            .columns
            .get(slots[0])
            .and_then(|column| column.as_ref())
            .map_or(0, |column| column.len());
        QueryIter {
            scene: self,
            slots,
            count,
            cursor: 0,
            _query: std::marker::PhantomData,
        }
    }

    /// Calls `f` for every entity holding all components of `Q`. Writing through a [`Mut`] stamps
    /// the scene's current epoch.
    pub fn for_each_mut<Q: QueryMut>(&mut self, mut f: impl FnMut(Entity, Q::Item<'_>)) {
        let _ = profile::span!("scene query", profile::COLOR_SCENE);
        let ids = Q::ids();
        let slots = self.query_slots(&ids, Q::ARITY);
        if slots[0] == usize::MAX || !distinct(&slots[..Q::ARITY]) {
            return;
        }
        let epoch = self.change_tick;
        let count = self
            .columns
            .get(slots[0])
            .and_then(|column| column.as_ref())
            .map_or(0, |column| column.len());
        for index in 0..count {
            let Some(entity) = self.columns[slots[0]]
                .as_ref()
                .and_then(|column| column.entity_at(index))
            else {
                continue;
            };
            let Some(fetch) = Q::fetch(self, &slots) else {
                continue;
            };
            if let Some(item) = Q::get(fetch, entity, epoch) {
                f(entity, item);
            }
        }
    }

    /// Every live entity holding every component in `ids`, in slot order.
    pub fn query_ids<'a>(
        &'a self,
        ids: &'a [ComponentId],
    ) -> impl Iterator<Item = Entity> + 'a {
        self.live_entities().filter(move |entity| {
            ids.iter().all(|id| {
                self.columns
                    .get(id.index())
                    .and_then(|column| column.as_ref())
                    .is_some_and(|column| column.contains_entity(*entity))
            })
        })
    }

    fn query_slots(
        &self,
        ids: &[ComponentId; MAX_QUERY_ARITY],
        arity: usize,
    ) -> [usize; MAX_QUERY_ARITY] {
        let mut slots = [usize::MAX; MAX_QUERY_ARITY];
        for (slot, id) in slots.iter_mut().zip(ids.iter()).take(arity) {
            *slot = if self
                .columns
                .get(id.index())
                .is_some_and(|column| column.is_some())
            {
                id.index()
            } else {
                usize::MAX
            };
        }
        slots
    }
}

fn distinct(slots: &[usize]) -> bool {
    slots.iter().enumerate().all(|(index, slot)| {
        *slot != usize::MAX && !slots[..index].contains(slot)
    })
}

pub struct QueryIter<'a, Q: ReadQuery> {
    scene: &'a Scene,
    slots: [usize; MAX_QUERY_ARITY],
    count: usize,
    cursor: usize,
    _query: std::marker::PhantomData<Q>,
}

impl<'a, Q: ReadQuery> Iterator for QueryIter<'a, Q> {
    type Item = (Entity, Q::Item<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        if !distinct(&self.slots[..Q::ARITY]) {
            self.cursor = self.count;
            return None;
        }
        while self.cursor < self.count {
            let entity = self
                .scene
                .columns
                .get(self.slots[0])?
                .as_ref()?
                .entity_at(self.cursor)?;
            self.cursor += 1;
            let Some(fetch) = Q::fetch(self.scene, &self.slots) else {
                return None;
            };
            if let Some(item) = Q::get(fetch, entity, 0) {
                return Some((entity, item));
            }
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, Some(self.count.saturating_sub(self.cursor)))
    }
}
