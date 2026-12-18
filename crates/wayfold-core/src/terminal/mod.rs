//! Integrated terminal (T01/T02): PTY sessions, shell integration and directory follow.

mod agent;
mod follow;
mod keys;
mod osc;
mod process;
mod program_status;
mod session;
mod shell;
mod snapshot;

pub use agent::{AGENTS, AgentActivity, AgentSample, AgentState, AgentTracker, QUIET_AFTER};
pub use follow::{CdWatch, FollowController, FollowMode, FollowOutput, PromptState, same_dir};
pub use keys::{KeyMods, MouseInput, MouseMode, MouseTracking, PointerButton, encode_key, encode_mouse};
pub use osc::ShellEvent;
pub use process::{ForegroundProcess, ForegroundQuery};
pub use program_status::{AgentStatus, BlockedKind, ProgramState};
pub use session::{NO_SYNC_IN_PROGRAM, SCROLLBACK_LINES, SelectKind, Session, SessionConfig};
pub use shell::{INTEGRATION_OFF, Integration, ShellKind, available_shells};
pub use snapshot::{CellStyle, SnapshotCell, TerminalSnapshot};
