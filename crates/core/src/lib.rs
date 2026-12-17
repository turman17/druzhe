//! Shared vocabulary for browser-agent crates: refs, actions, flows, snapshots,
//! the `Browser`/`Confirm` traits and the daemon <-> extension relay protocol.

mod action;
mod browser;
mod error;
mod flow;
mod refs;
pub mod relay;
mod snapshot;
mod upload;

pub use action::{Action, Locator, Postcondition, Target, WaitCond};
pub use browser::{
    ActOutcome, Browser, Confirm, ConfirmRequest, Decision, Effects, Element, Field, Hold,
    Revealed, Sending, SnapshotOpts,
};
pub use error::{Code, Error, FILES_NOT_ATTACHED, MAY_HAVE_RUN, Result};
pub use flow::{Flow, Step, Tier};
pub use refs::Ref;
pub use snapshot::{RefInfo, Snapshot};
pub use upload::{UPLOAD_REFUSED, file_name, upload_file};
