#[cfg(feature = "alloc-metrics")]
#[global_allocator]
static GLOBAL: profile::TrackingAllocator<std::alloc::System> =
    profile::TrackingAllocator::new(std::alloc::System);

#[cfg(all(feature = "tracy", not(feature = "alloc-metrics")))]
#[global_allocator]
static GLOBAL: profile::ProfiledAllocator<std::alloc::System> =
    profile::ProfiledAllocator::new(std::alloc::System, 16);

fn main() {
    profile::start();
    app::run(game::Empty, app::Launch::from_args()).expect("event loop error");
    #[cfg(feature = "alloc-metrics")]
    profile::write_plugin_allocation_report("engine");
}
