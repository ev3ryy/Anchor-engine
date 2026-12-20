//! Baseline fixture project: the scaffolded project layer plus process-wide allocation counters
//! printed after a baseline-driven exit.

#[global_allocator]
static GLOBAL: anchor::profile::CountingAllocator<std::alloc::System> =
    anchor::profile::CountingAllocator::new(std::alloc::System);

use anchor::game::{Context, Project, TickContext};
use anchor::scene::Entity;
use anchor::script::BridgeValue;

#[derive(Clone, anchor::scene::Component, Default)]
#[component(name = "health", version = 1, default = true, crate = anchor::scene)]
struct Health {
    current: f32,
    max: f32,
}

#[derive(Default)]
struct Game {
    damage: Vec<(Entity, f32)>,
}

struct Shield {
    points: u32,
}

impl Project for Game {
    fn register_components(&self, registry: &mut anchor::scene::Registry) {
        registry
            .register::<Health>()
            .expect("project component registration");
    }

    fn play(&mut self, ctx: &mut Context<'_>) {
        self.damage.clear();
        let characters: Vec<Entity> = ctx
            .scene
            .iter::<anchor::scene::Character>()
            .map(|(entity, _)| entity)
            .collect();
        for entity in characters {
            let _ = ctx
                .scene
                .insert(entity, Health { current: 100.0, max: 100.0 });
        }
    }

    fn update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        for call in ctx.calls {
            if call.call != FIRE {
                continue;
            }
            let (Some(BridgeValue::Entity(shooter)), Some(BridgeValue::Vector(_origin))) =
                (call.args.first(), call.args.get(1))
            else {
                continue;
            };
            self.damage.push((*shooter, 10.0));
        }
    }

    fn tick(&mut self, ctx: &mut TickContext<'_>) {
        for (entity, health) in ctx.scene.iter::<Health>() {
            if health.current > 0.0 {
                continue;
            }
            let shield = ctx.resources.get_or_insert_with(|| Shield { points: 5 });
            shield.points = shield.points.saturating_sub(1);
            let _ = entity;
        }
    }

    fn bridge(&self) -> Option<&dyn anchor::script::GameApi> {
        Some(self)
    }
}

const FIRE: u32 = 0;

impl anchor::script::GameApi for Game {
    fn calls(&self) -> &'static [&'static str] {
        &["fire"]
    }

    fn snapshot(
        &self,
        scene: &anchor::scene::Scene,
        out: &mut Vec<(Entity, &'static str, anchor::script::BridgeValue)>,
    ) {
        for (entity, health) in scene.iter::<Health>() {
            out.push((
                entity,
                "health",
                anchor::script::BridgeValue::Number(f64::from(health.current)),
            ));
        }
    }
}

fn main() {
    anchor::profile::start();
    let result = anchor::app::run(Game::default(), anchor::app::Launch::from_args());
    let stats = anchor::profile::allocation_stats();
    println!(
        "baseline allocations: alloc={} realloc={} dealloc={}",
        stats.allocs, stats.reallocs, stats.deallocs,
    );
    result.expect("event loop error");
}
