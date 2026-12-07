#[cfg(feature = "tracy")]
#[global_allocator]
static GLOBAL: profile::ProfiledAllocator<std::alloc::System> =
    profile::ProfiledAllocator::new(std::alloc::System, 16);

fn main() {
    profile::start();
    app::run().expect("event loop error");
}
