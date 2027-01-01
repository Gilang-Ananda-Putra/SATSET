//! Cross-platform child-process containment used by the supervisor.
//!
//! Windows uses a Job Object. Linux prefers a delegated cgroup v2 when one is
//! available and otherwise uses a process group. macOS uses a process group.
//! The selected mechanism and its escape guarantees are observable at runtime.

use std::{io, time::Duration};

use tokio::process::{Child, Command};

pub use child_tree::{Backend, Containment, Escapes, TreeState};

/// Maximum time to wait for a killed process tree to settle.
pub const TREE_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

/// A Tokio process tree whose descendants are managed with the root process.
pub type ProcessTree = child_tree::tokio::Tree;

/// Spawn a command as a contained process tree.
///
/// This fails closed when the operating system cannot establish the selected
/// containment mechanism. It does not fall back to killing only the root.
pub fn spawn(command: &mut Command) -> io::Result<(Child, ProcessTree)> {
    child_tree::tokio::spawn(command)
}
