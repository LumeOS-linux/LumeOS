// SPDX-License-Identifier: MIT OR Apache-2.0
//! lume: the search in a whole window with one question. Dive asks it before
//! each thing it does, and would otherwise go through the window node by node.

use std::collections::HashMap;

use accesskit_atspi_common::{NodeId, PlatformNode};
use zbus::{fdo, interface, names::OwnedUniqueName};

use crate::atspi::{ObjectId, OwnedObjectAddress};

/// States, attributes, roles and interfaces, each with how it has to match,
/// and whether what does not is what is wanted: `(aiia{ss}iaiiasib)`.
type Rule = (
    Vec<i32>,
    i32,
    HashMap<String, String>,
    i32,
    Vec<i32>,
    i32,
    Vec<String>,
    i32,
    bool,
);

const ALL: i32 = 1;
const ANY: i32 = 2;
const NONE: i32 = 3;

pub(crate) struct CollectionInterface {
    bus_name: OwnedUniqueName,
    node: PlatformNode,
}

impl CollectionInterface {
    pub fn new(bus_name: OwnedUniqueName, node: PlatformNode) -> Self {
        Self { bus_name, node }
    }
}

/// The words of 32 bits of a set, as the bus has them, in one.
fn joined(words: &[i32]) -> u128 {
    words
        .iter()
        .take(4)
        .enumerate()
        .fold(0, |all, (i, word)| all | u128::from(*word as u32) << (32 * i))
}

/// Whether what a thing `has` is as `asked`. Nothing asked is nothing against.
fn fits(has: u128, asked: u128, how: i32) -> Option<bool> {
    if asked == 0 {
        return Some(true);
    }
    match how {
        ALL => Some(has & asked == asked),
        ANY => Some(has & asked != 0),
        NONE => Some(has & asked == 0),
        _ => None,
    }
}

#[interface(name = "org.a11y.atspi.Collection")]
impl CollectionInterface {
    /// In the order of the tree; `count` 0 is all there are. By states and
    /// roles only.
    fn get_matches(
        &self,
        rule: Rule,
        _sort: u32,
        count: i32,
        _traverse: bool,
    ) -> fdo::Result<Vec<OwnedObjectAddress>> {
        let (states, how_states, attributes, _, roles, how_roles, interfaces, _, invert) = rule;
        if !attributes.is_empty() || !interfaces.is_empty() {
            return Err(fdo::Error::NotSupported("only states and roles".into()));
        }
        let error = |error| crate::util::map_error_from_node(&self.node, error);
        let states = joined(&states);
        let role_asked = |role: u32| {
            roles.get(role as usize / 32)
                .is_some_and(|word| *word as u32 & (1 << (role % 32)) != 0)
        };
        let any_role = roles.iter().any(|word| *word != 0);

        let children = |node: &PlatformNode| node.map_children::<Vec<NodeId>, _>(|id| id);
        let mut found = Vec::new();
        let mut next: Vec<NodeId> = children(&self.node).map_err(error)?;
        next.reverse();
        while let Some(id) = next.pop() {
            let node = self.node.relative(id);
            // Gone since it was listed: the next reading has another number.
            let inside: Result<Vec<NodeId>, _> = children(&node);
            let (Ok(role), Ok(mut inside)) = (node.role(), inside) else {
                continue;
            };
            inside.reverse();
            next.extend(inside);

            let of_role = match (any_role, how_roles) {
                (false, _) => true,
                // One thing has one role: all of several is none.
                (true, ALL | ANY) => role_asked(role as u32),
                (true, NONE) => !role_asked(role as u32),
                _ => return Err(fdo::Error::InvalidArgs("how the roles match".into())),
            };
            let of_state = fits(u128::from(node.state().bits()), states, how_states)
                .ok_or_else(|| fdo::Error::InvalidArgs("how the states match".into()))?;
            if (of_role && of_state) != invert {
                found.push(
                    ObjectId::Node {
                        adapter: self.node.adapter_id(),
                        node: id,
                    }
                    .to_address(self.bus_name.inner()),
                );
                if count > 0 && found.len() >= count as usize {
                    break;
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atspi::{State, StateSet};

    #[test]
    fn the_states_are_read_as_the_bus_has_them() {
        // As Dive asks who has the keyboard: the 12th bit of the first word.
        let asked = joined(&[1 << 12, 0]);
        let has = |set: StateSet| u128::from(set.bits());
        let focused = has(StateSet::new(State::Focused | State::Enabled));
        assert_eq!(fits(focused, asked, ALL), Some(true));
        assert_eq!(fits(has(State::Enabled.into()), asked, ALL), Some(false));
        assert_eq!(fits(focused, asked, NONE), Some(false));
        // The last bit of a word is no sign.
        assert_eq!(joined(&[i32::MIN, 1]), 1 << 31 | 1 << 32);
    }

    #[test]
    fn nothing_asked_is_nothing_against() {
        for how in [ALL, ANY, NONE, 0] {
            assert_eq!(fits(0b101, 0, how), Some(true));
        }
        assert_eq!(fits(0b101, 0b111, ALL), Some(false));
        assert_eq!(fits(0b101, 0b110, ANY), Some(true));
        assert_eq!(fits(0b101, 1, 9), None, "not a way there is");
    }
}
