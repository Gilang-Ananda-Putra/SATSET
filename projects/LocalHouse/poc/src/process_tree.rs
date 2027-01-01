//! Cross-platform child-process containment used by the supervisor.
//!
//! Windows uses a Job Object. Linux prefers a delegated cgroup v2 when one is
//! available and otherwise uses a process group. macOS uses a process group.
//! The selected mechanism and its escape guarantees are observable at runtime.

use std::{io, time::Duration};

use tokio::process::{Child, Command};

pub use child_tree::{Backend, Containment, Escapes, Options, TreeState};

/// Maximum time to wait for a killed process tree to settle.
pub const TREE_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

/// A Tokio process tree whose descendants are managed with the root process.
pub type ProcessTree = child_tree::tokio::Tree;

/// Spawn a command as a contained process tree.
pub fn spawn(command: &mut Command) -> io::Result<(Child, ProcessTree)> {
    let options = Options::new().drain_limit(TREE_DRAIN_TIMEOUT);
    child_tree::tokio::spawn_with(command, &options)
}
