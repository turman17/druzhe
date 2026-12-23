//! Page model over CDP: accessibility snapshots with durable `eN` refs, ref resolution, visible
//! text read and line diffs between snapshots. The snapshot and ref design is ported from
//! agent-browser (Apache-2.0); see NOTICE.

pub mod act;
mod ax;
mod browser;
mod capture;
mod dialogs;
mod diff;
mod effects;
pub mod overlay;
mod page;
mod read;
mod refs;
mod resolve;
pub mod screencast;
mod snapshot;

pub use ax::{AxNode, AxProperty, AxValue, parse_full_tree};
pub use browser::{CdpBrowser, READ_MAX_CHARS, UploadDirs, WAIT_TIMEOUT, halting};
pub use capture::capture;
pub use diff::{SnapshotDiff, diff_snapshots};
pub use page::Page;
pub use read::{read_text, truncate};
pub use refs::{RefEntry, RefMap};
pub use resolve::{ResolvedNode, resolve_ref};
pub use snapshot::{Capture, ChildFrame, CursorInfo, FrameCapture, render};
