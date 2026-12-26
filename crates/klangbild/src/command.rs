//! What the interface asks the app to do, collected while drawing and run afterwards.

use std::path::PathBuf;

use klangbild_core::SourceId;

use crate::{
    action::Action,
    layout::{Axis, PanelId},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Action(Action),
    /// Focuses a panel and runs an action on it.
    On(PanelId, Action),
    Source(SourceId),
    Layout(String),
    /// Exact share of the nearest divider.
    Share(PanelId, Axis, f32),
    Audit(PathBuf),
    Import(PathBuf),
    Export(PathBuf),
    SaveAs(String),
    Rename(String),
    /// Opens the command palette with this text.
    Search(String),
}
