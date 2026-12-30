//! Moving mods within a load order that may be only partly visible (search or filter active).

use std::collections::HashSet;

/// The load order after moving `block` to `slot`, or `None` if nothing can move.
///
/// `slot` counts visible rows: 0 is before the first, `visible.len()` after the last. The mods keep
/// their relative order and land next to a visible neighbour: directly above the first visible row
/// at or after the slot, or else directly below the last one before it.
pub fn move_to_slot(order: &[String], visible: &[String], block: &HashSet<String>, slot: usize) -> Option<Vec<String>> {
    let (moved, rest): (Vec<String>, Vec<String>) = order.iter().cloned().partition(|f| block.contains(f));
    if moved.is_empty() {
        return None;
    }
    let slot = slot.min(visible.len());
    let place = |f: &String| rest.iter().position(|r| r == f);
    let above = visible[slot..].iter().find(|f| !block.contains(*f)).and_then(place);
    let at = above.or_else(|| visible[..slot].iter().rev().find(|f| !block.contains(*f)).and_then(place).map(|i| i + 1))?;
    Some([&rest[..at], &moved, &rest[at..]].concat())
}

/// The load order after moving `block` to the very top or bottom.
pub fn move_to_edge(order: &[String], block: &HashSet<String>, top: bool) -> Vec<String> {
    let (moved, rest): (Vec<String>, Vec<String>) = order.iter().cloned().partition(|f| block.contains(f));
    if top { [moved, rest].concat() } else { [rest, moved].concat() }
}

/// The slot that moves `block` one visible row up or down, or `None` at the edge.
pub fn nudge_slot(visible: &[String], block: &HashSet<String>, up: bool) -> Option<usize> {
    let mut at = visible.iter().enumerate().filter(|(_, f)| block.contains(*f)).map(|(i, _)| i);
    let first = at.next()?;
    let last = at.next_back().unwrap_or(first);
    if up { first.checked_sub(1) } else { Some(last + 2).filter(|s| *s <= visible.len()) }
}
