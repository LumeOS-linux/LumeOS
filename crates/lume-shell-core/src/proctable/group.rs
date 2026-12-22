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
    /// One of the session's (`names::is_piece`).
    pub piece: bool,
    /// The systemd unit it runs in.
    pub unit: &'a str,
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
        let mut chain = vec![n];
        while let Some(&at) = chain.last()
            && !out.launchers.contains(&at.id.pid)
            && let Some(&p) = by_pid.get(&at.ppid)
            && !out.launchers.contains(&at.ppid)
            && !terminal_shell(p)
        {
            // A table read while processes come and go may tie a knot: it
            // starts at the same one for all of it.
            if let Some(from) = chain.iter().position(|c| c.id.pid == p.id.pid) {
                let first = (from..chain.len()).min_by_key(|i| chain[*i].id.pid).unwrap_or(from);
                chain.truncate(first + 1);
                break;
            }
            chain.push(p);
        }
        // Below a piece of the session a unit is an app of its own: Settings,
        // which the bar started, is no part of the bar.
        if chain.iter().any(|c| c.piece) {
            let same = chain.iter().take_while(|c| c.unit == n.unit).count();
            chain.truncate(same.max(1));
        }
        let root = chain.last().map_or(n.id.pid, |c| c.id.pid);
        // What starts the compositor goes with it.
        let starter = by_pid.get(&root).is_some_and(|r| STARTERS.contains(&r.comm));
        let root = if starter { out.compositor.unwrap_or(root) } else { root };
        out.root.insert(n.id.pid, root);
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
        Node { id: Id { pid, start: pid as u64 }, ppid, comm, kernel: false, mine: pid > 9, piece: false, unit: "" }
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
    fn what_a_piece_opens_in_a_unit_of_its_own_is_an_app() {
        let of = |pid, ppid, comm, unit, piece| Node { piece, unit, ..node(pid, ppid, comm) };
        let f = plant(
            &[
                node(12, 1, "lume-comp"),
                of(13, 12, "bash", "session-2.scope", true),
                of(14, 13, "lume-bar", "run-1.scope", true),
                of(15, 14, "pactl", "run-1.scope", false),
                of(16, 14, "lume-settings", "run-2.scope", false),
                of(17, 16, "gjs", "run-2.scope", false),
                // Not below a piece: its helper stays its own.
                of(20, 12, "chrome", "app-a-20.scope", false),
                of(21, 20, "chrome", "x.scope", false),
            ],
            false,
        );
        let root = |pid: u32| f.root[&pid];
        assert_eq!([13, 14, 15, 16, 17, 20, 21].map(root), [13, 14, 14, 16, 16, 20, 20]);
    }

    #[test]
    fn a_knot_of_parents_ends() {
        let f = plant(&[node(20, 21, "a"), node(21, 20, "b")], false);
        assert_eq!(f.root[&20], f.root[&21]);
    }
}
