//! One attached page: owns its ref map and commits a new one only when a snapshot succeeds.

use std::collections::HashMap;
use std::sync::Arc;

use bagent_cdp::CdpTransport;
use bagent_core::{Ref, Result, Snapshot, SnapshotOpts};

use crate::refs::RefMap;
use crate::resolve::{ResolvedNode, resolve_ref};
use crate::{capture, read, snapshot};

pub struct Page {
    cdp: Arc<dyn CdpTransport>,
    session: Option<String>,
    frame_sessions: HashMap<String, String>,
    refs: RefMap,
}

impl Page {
    /// `session` is the flat session id of the attached page target.
    pub fn new(cdp: Arc<dyn CdpTransport>, session: Option<String>) -> Self {
        Self {
            cdp,
            session,
            frame_sessions: HashMap::new(),
            refs: RefMap::new(),
        }
    }

    pub fn cdp(&self) -> &Arc<dyn CdpTransport> {
        &self.cdp
    }

    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    pub fn refs(&self) -> &RefMap {
        &self.refs
    }

    /// Registers (or with `None` removes) the session of an out-of-process iframe.
    pub fn set_frame_session(&mut self, frame_id: &str, session: Option<String>) {
        match session {
            Some(s) => self.frame_sessions.insert(frame_id.to_string(), s),
            None => self.frame_sessions.remove(frame_id),
        };
    }

    pub async fn snapshot(&mut self, opts: &SnapshotOpts) -> Result<Snapshot> {
        let cap = capture::capture(
            self.cdp.as_ref(),
            self.session.as_deref(),
            &self.frame_sessions,
            opts.scope.as_deref(),
        )
        .await?;
        let (snap, staged) = snapshot::render(&cap, opts, &self.refs)?;
        self.refs = staged;
        Ok(snap)
    }

    pub async fn resolve(&self, r: Ref) -> Result<ResolvedNode> {
        resolve_ref(
            self.cdp.as_ref(),
            self.session.as_deref(),
            &self.frame_sessions,
            &self.refs,
            r,
        )
        .await
    }

    pub async fn read_text(&self, selector: Option<&str>, max_chars: usize) -> Result<String> {
        read::read_text(
            self.cdp.as_ref(),
            self.session.as_deref(),
            selector,
            max_chars,
        )
        .await
    }
}
