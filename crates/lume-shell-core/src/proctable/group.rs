//! Processes into apps, the way the task manager's sampler does it
//! (scripts/procmon.py `group_all`): what starts below a launcher (systemd,
//! the user manager, the compositor) is a tree of one app, a job run from a
//! terminal's shell is its own.

use std::collections::{HashMap, HashSet};

use super::Id;
use super::names::{SHELLS, TERMINALS};

/// What it takes to place a process.
#[derive(Debug, Clone, Copy)]
pub(super) struct Node<'a> {
    pub id: Id,
    pub ppid: u32,
    pub comm: &'a str,
    pub kernel: bool,
    pub mine: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Forest {
    /// The process each one's group starts at. Kernel threads have none.
    pub root: HashMap<u32, u32>,
    pub launchers: HashSet<u32>,
    pub compositor: Option<u32>,
}

const COMPOSITORS: [&str; 2] = ["lume-comp", "Hyprland"];
const STARTERS: [&str; 2] = ["start-hyprland", "lume-session-co"];

/// `hyprland`: this runs in a session of Hyprland's, which is then the
/// session's compositor whatever else runs (scripts/procmon.py `group_all`).
pub(super) fn plant(nodes: &[Node<'_>], hyprland: bool) -> Forest {
    let by_pid: HashMap<u32, &Node<'_>> = nodes.iter().map(|n| (n.id.pid, n)).collect();
    let mut out = Forest::default();
    out.launchers.extend([1, 2]);
    // The session's, not one that runs in a window of it.
    let nested = |n: &Node<'_>| {
        let mut seen = HashSet::new();
        let mut at = n.ppid;
        while at > 1 && seen.insert(at) {
            let Some(p) = by_pid.get(&at) else { return false };
            if COMPOSITORS.contains(&p.comm) {
                return true;
            }
            at = p.ppid;
        }
        false
    };
    out.compositor = nodes
        .iter()
        .filter(|n| n.mine && COMPOSITORS.contains(&n.comm) && !nested(n))
        .min_by_key(|n| ((n.comm == "Hyprland") != hyprland, n.id.start))
        .map(|n| n.id.pid);
    out.launchers.extend(out.compositor);
    out.launchers
        .extend(nodes.iter().filter(|n| (n.comm == "systemd" && n.mine) || STARTERS.contains(&n.comm)).map(|n| n.id.pid));

    let terminal_shell =
        |n: &Node<'_>| SHELLS.contains(&n.comm) && by_pid.get(&n.ppid).is_some_and(|p| TERMINALS.contains(&p.comm));
    for n in nodes.iter().filter(|n| !n.kernel) {
        let mut path = Vec::new();
        let mut at = n;
        let root = loop {
            if let Some(root) = out.root.get(&at.id.pid) {
                break *root;
            }
            // A table read while processes come and go may tie a knot.
            if path.contains(&at.id.pid) {
                break at.id.pid;
            }
            path.push(at.id.pid);
            if out.launchers.contains(&at.id.pid) {
                break at.id.pid;
            }
            match by_pid.get(&at.ppid) {
                Some(p) if !out.launchers.contains(&at.ppid) && !terminal_shell(p) => at = p,
                _ => break at.id.pid,
            }
        };
        // What starts the compositor goes with it.
        let starter = by_pid.get(&root).is_some_and(|r| STARTERS.contains(&r.comm));
        let root = if starter { out.compositor.unwrap_or(root) } else { root };
        out.root.extend(path.into_iter().map(|pid| (pid, root)));
    }
    out
}

/// The terminal a job was started from, by its shell.
pub(super) fn is_job(parent: Option<&Node<'_>>, grandparent: Option<&Node<'_>>) -> bool {
    parent.is_some_and(|p| SHELLS.contains(&p.comm)) && grandparent.is_some_and(|g| TERMINALS.contains(&g.comm))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(pid: u32, ppid: u32, comm: &'static str) -> Node<'static> {
        Node { id: Id { pid, start: pid as u64 }, ppid, comm, kernel: false, mine: pid > 9 }
    }

    #[test]
    fn an_app_is_its_whole_tree_and_a_terminal_s_job_is_its_own() {
        let nodes = [
            node(1, 0, "systemd"),
            node(10, 1, "systemd"),
            node(11, 1, "lume-session-co"),
            node(12, 11, "lume-comp"),
            node(20, 12, "chrome"),
            node(21, 20, "chrome"),
            node(22, 21, "chrome"),
            node(30, 12, "kitty"),
            node(31, 30, "zsh"),
            node(32, 31, "claude"),
            node(33, 32, "node"),
            node(40, 10, "pipewire"),
            // A compositor in a window, and what runs in it.
            node(50, 12, "lume-comp"),
            node(51, 50, "foot"),
            Node { kernel: true, ..node(3, 2, "kworker") },
        ];
        let f = plant(&nodes, false);
        assert_eq!(f.compositor, Some(12));
        let root = |pid: u32| f.root.get(&pid).copied();
        assert_eq!([20, 21, 22].map(root), [Some(20); 3]);
        assert_eq!([30, 31].map(root), [Some(30); 2]);
        assert_eq!([32, 33].map(root), [Some(32); 2]);
        assert_eq!(root(40), Some(40));
        assert_eq!([50, 51].map(root), [Some(50); 2]);
        assert_eq!([11, 12].map(root), [Some(12); 2], "what starts the session goes with the compositor");
        assert_eq!(root(3), None);
    }

    #[test]
    fn the_session_s_compositor_is_the_one_it_says() {
        let nodes = [node(1, 0, "systemd"), node(12, 1, "lume-comp"), node(13, 1, "Hyprland"), node(14, 1, "Hyprland")];
        assert_eq!(plant(&nodes, false).compositor, Some(12));
        assert_eq!(plant(&nodes, true).compositor, Some(13));
        assert_eq!(plant(&nodes[..2], true).compositor, Some(12));
        assert_eq!(plant(&nodes[2..], false).compositor, Some(13));
    }

    #[test]
    fn a_knot_of_parents_ends() {
        let f = plant(&[node(20, 21, "a"), node(21, 20, "b")], false);
        assert_eq!(f.root[&20], f.root[&21]);
    }
}
