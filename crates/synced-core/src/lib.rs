//! Decide how to reconcile observations of an existing file.
//! Reece Kalmar
//! Last modified: December 4 2026

/// Describe the next step without touching local or remote data.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Keep identical bytes in place.
    Keep,
    /// Send a local edit to Drive.
    Upload,
    /// Apply a Drive edit locally.
    Download,
    /// Preserve competing edits for resolution.
    Conflict,
}

/// Compare the last shared, local and remote content IDs to select an action.
/// All three files must exist and their IDs must use the same digest algorithm.
pub fn reconcile(base: &str, local: &str, remote: &str) -> Action {
    if local == remote {
        Action::Keep
    } else if local == base {
        Action::Download
    } else if remote == base {
        Action::Upload
    } else {
        Action::Conflict
    }
}
