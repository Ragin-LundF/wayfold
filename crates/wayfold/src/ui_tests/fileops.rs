//! Tests of the file commands and transfers (`ui::fileops`).

mod admin;
mod drop;
pub(super) mod fda;
pub(super) mod file_commands;
mod move_to;
mod open_with;
mod other_pane;
mod permissions;
mod transfer_undo;
pub(super) mod transfers;
pub(super) mod trash;

use super::harness;
