//! Check decisions for verified content identities.
//! Reece Kalmar
//! Last modified: December 4 2026

use synced_core::{Action, reconcile};

/// Keep downloaded bytes instead of sending the same content back.
#[test]
fn keep_matching_content() {
    assert_eq!(reconcile("old", "new", "new"), Action::Keep);
}

/// Transfer one-sided edits but preserve competing edits.
#[test]
fn distinguish_edits_from_conflicts() {
    assert_eq!(reconcile("a", "b", "a"), Action::Upload);
    assert_eq!(reconcile("a", "a", "b"), Action::Download);
    assert_eq!(reconcile("a", "b", "c"), Action::Conflict);
}
