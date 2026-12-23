//! Interactive terminal UI for pixmov runs.
//!
//! `model` holds the run-state reducer and activity log, `render` draws the
//! state into a ratatui frame, and `run` wires the interactive event loop.

pub mod model;
pub mod render;
pub mod run;
