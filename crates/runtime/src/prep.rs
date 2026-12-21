#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FramePrepMode {
    #[default]
    Auto,
    Serial,
    Jobs,
}
