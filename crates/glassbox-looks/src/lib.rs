//! GlassBox looks: whole-window pictures of a coding session.
//!
//! The app's normal view shows panels. A *look* shows the same session as one picture: a pocket
//! tape recorder, a toy town, a metro map, a fish tank, a departures board, a stained-glass
//! window, a cut-paper poster or a page of sheet music. Every look reads the same [`Story`]
//! (built from the app's own [`glassbox_core::model::Model`]; no extra data, no AI calls), so
//! what one shows is as true as what another shows.
//!
//! The pieces:
//!
//! * [`LookId`]: which look; [`options`]: what can be changed about each.
//! * [`story`]: what is happening, in a shape that is easy to draw.
//! * [`Look`]: the trait a look implements (a full-window form and a small HUD form).
//! * [`Host`]: owns the look on screen, its story and its clock; the app calls [`Host::ui`].
//! * [`kit`]: drawing tools (paths, letters, baked art, offscreen GPU targets, code blocks).
//! * [`demo`]: made-up sessions for previews and tests.
//!
//! Rules every look follows:
//!
//! * Drawing never changes the app: clicks go out as [`LookAction`]s.
//! * No look asks egui for repaints. A look moves on [`Cx::flow`] (which only runs while the
//!   agent works) and asks for frames of a transition with [`Cx::frame`]. An idle look draws
//!   nothing.
//! * "Needs you" has one colour in each look and that colour means nothing else. GlassBox cannot
//!   answer for the user, so it offers to open the chat instead of a fake Allow button.

pub mod demo;
pub mod host;
pub mod kit;
pub mod looks;
pub mod options;
pub mod story;

pub use host::{Cx, Host, HostInput, HostOutput, Look, LookAction, Pace};
pub use looks::LookId;
pub use options::{OptDef, OptKind, OptVal, Opts};
pub use story::{Kind, Mood, Scope, Story};
