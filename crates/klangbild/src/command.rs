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
    /// Seconds of history that a panel shows, and with it all linked ones. In a frozen picture the
    /// position on the axis of the timeline keeps its place.
    Span(PanelId, f32, Option<f64>),
    /// Looks at another part of the frozen picture, so many samples later.
    Pan(f64),
    Audit(PathBuf),
    /// Does something for this window instead of the one in use.
    In(u32, Box<Command>),
    /// Measures a file as a reference for a panel.
    Reference(PanelId, PathBuf),
    /// Asks for a name of the reference with this ID.
    AskName(String),
    /// Gives the reference that was asked about a name.
    NameReference(String),
    /// Deletes a reference and its file.
    DeleteReference(String),
    Import(PathBuf),
    Export(PathBuf),
    SaveAs(String),
    Rename(String),
    /// Opens the command palette with this text.
    Search(String),
}
