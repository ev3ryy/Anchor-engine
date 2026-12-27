//! A project crate exports its concrete `game::Project` through the runtime macro.

use anchor::game::{DiagnosticsContext, Project, StateCoverage};

#[derive(Default)]
struct FixtureProject;

impl Project for FixtureProject {
    fn write_diagnostics(
        &self,
        _ctx: &DiagnosticsContext<'_>,
        out: &mut Vec<u8>,
    ) -> Result<StateCoverage, &'static str> {
        out.extend_from_slice(b"fixture-project");
        Ok(StateCoverage::Covered)
    }
}

anchor::export_runtime_plugin!(FixtureProject);

#[test]
fn macro_exports_the_canonical_runtime_descriptor() {
    unsafe extern "C" {
        fn plugin_get_desc_runtime() -> *const anchor::runtime::plugin::PluginDesc;
    }
    let desc = unsafe { plugin_get_desc_runtime() };
    assert!(!desc.is_null());
}
