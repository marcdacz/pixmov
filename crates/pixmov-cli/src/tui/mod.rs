//! Interactive terminal UI for pixmov runs.
//!
//! `model` holds the run-state reducer and activity log, `render` draws the
//! state into a ratatui frame, and `run` wires the interactive event loop.

pub mod model;
pub mod render;
pub mod run;

#[cfg(test)]
pub(crate) mod test_support {
    use pixmov_core::report::{ItemRecord, ItemStatus};
    use std::path::PathBuf;

    use crate::tui::model::TuiEvent;

    pub(crate) fn item(src: &str, status: ItemStatus, size: u64) -> TuiEvent {
        TuiEvent::Item(ItemRecord {
            source: PathBuf::from(src),
            status,
            size_bytes: size,
        })
    }
}
