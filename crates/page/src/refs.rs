//! Ref map: which `eN` points at which DOM node, in which document.
//!
//! Ported from agent-browser (Apache-2.0, https://github.com/vercel-labs/agent-browser,
//! `cli/src/native/element.rs`, `RefMap`). Changed: refs are `bagent_core::Ref`, selector and
//! exact-node entries dropped, resolution lives in `resolve.rs`.

use std::collections::HashMap;

use bagent_core::Ref;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefEntry {
    pub backend_node_id: Option<i64>,
    pub role: String,
    pub name: String,
    /// Index among same role+name refs, set only when the snapshot had duplicates.
    pub nth: Option<usize>,
    pub frame_id: Option<String>,
    /// Session and loader of the document the ref was issued in, when known.
    pub document: Option<(Option<String>, String)>,
}

#[derive(Debug, Clone)]
struct DocumentRefs {
    session: Option<String>,
    loader: String,
    refs: HashMap<i64, Ref>,
}

/// Keyed by (page session, frame id); `None` is the top document.
type DocKey = (Option<String>, Option<String>);

/// Refs are durable while their document lives: the same DOM node keeps its ref across
/// snapshots, and ids are monotonic, never recycled, so an old ref can never silently point
/// at a new element.
#[derive(Debug, Clone)]
pub struct RefMap {
    map: HashMap<Ref, RefEntry>,
    documents: HashMap<DocKey, DocumentRefs>,
    next_ref: u32,
}

impl Default for RefMap {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            documents: HashMap::new(),
            next_ref: 1,
        }
    }
}

fn key(page_session: Option<&str>, frame: Option<&str>) -> DocKey {
    (page_session.map(str::to_string), frame.map(str::to_string))
}

impl RefMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, r: Ref) -> Option<&RefEntry> {
        self.map.get(&r)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Entries in ref order.
    pub fn entries(&self) -> Vec<(Ref, &RefEntry)> {
        let mut v: Vec<_> = self.map.iter().map(|(r, e)| (*r, e)).collect();
        v.sort_by_key(|(r, _)| *r);
        v
    }

    /// A replacement map for the next snapshot: same durable identities and counter, no live
    /// refs. Committed only when the snapshot succeeds, so a failed one keeps the old refs.
    pub fn staged(&self) -> Self {
        Self {
            map: HashMap::new(),
            documents: self.documents.clone(),
            next_ref: self.next_ref,
        }
    }

    /// Records the document behind a page/frame. Returns false for an unknown document, whose
    /// refs are never reused; a changed session or loader starts a fresh bucket.
    pub fn observe_document(
        &mut self,
        page_session: Option<&str>,
        frame: Option<&str>,
        session: Option<&str>,
        loader: Option<&str>,
    ) -> bool {
        let Some(loader) = loader.filter(|l| !l.is_empty()) else {
            self.invalidate_frame(page_session, frame);
            return false;
        };
        let k = key(page_session, frame);
        let changed = self
            .documents
            .get(&k)
            .is_none_or(|d| d.session.as_deref() != session || d.loader != loader);
        if changed {
            if frame.is_none() {
                // A new top document replaces every frame below it.
                self.documents
                    .retain(|(p, _), _| p.as_deref() != page_session);
            }
            self.documents.insert(
                k,
                DocumentRefs {
                    session: session.map(str::to_string),
                    loader: loader.to_string(),
                    refs: HashMap::new(),
                },
            );
        }
        true
    }

    fn invalidate_frame(&mut self, page_session: Option<&str>, frame: Option<&str>) {
        if frame.is_none() {
            self.documents
                .retain(|(p, _), _| p.as_deref() != page_session);
        } else {
            self.documents.remove(&key(page_session, frame));
        }
    }

    /// Returns the durable ref for a node, allocating one when `document_known`; otherwise a
    /// fresh ref that is not remembered.
    pub fn allocate(
        &mut self,
        page_session: Option<&str>,
        frame: Option<&str>,
        backend_node_id: Option<i64>,
        document_known: bool,
    ) -> Ref {
        let doc = backend_node_id
            .filter(|_| document_known)
            .and_then(|id| Some((id, self.documents.get_mut(&key(page_session, frame))?)));
        if let Some((id, doc)) = doc {
            if let Some(r) = doc.refs.get(&id) {
                return *r;
            }
            let r = Ref(self.next_ref);
            self.next_ref += 1;
            doc.refs.insert(id, r);
            return r;
        }
        let r = Ref(self.next_ref);
        self.next_ref += 1;
        r
    }

    /// Adds a live entry, bound to the recorded document of its page/frame when there is one.
    pub fn insert(
        &mut self,
        r: Ref,
        mut entry: RefEntry,
        page_session: Option<&str>,
        frame: Option<&str>,
    ) {
        entry.document = self
            .documents
            .get(&key(page_session, frame))
            .map(|d| (d.session.clone(), d.loader.clone()));
        self.map.insert(r, entry);
    }

    /// Forgets all documents of a page (tab closed or detached). The counter is kept.
    pub fn invalidate_page(&mut self, page_session: Option<&str>) {
        self.documents
            .retain(|(p, _), _| p.as_deref() != page_session);
        self.map.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(m: &mut RefMap, loader: Option<&str>, session: Option<&str>, bid: i64) -> Ref {
        let known = m.observe_document(Some("page"), None, session, loader);
        m.allocate(Some("page"), None, Some(bid), known)
    }

    #[test]
    fn same_document_keeps_ref() {
        let mut m = RefMap::new();
        let a = snap(&mut m, Some("L1"), Some("page"), 42);
        let b = snap(&mut m, Some("L1"), Some("page"), 42);
        assert_eq!(a, b);
    }

    #[test]
    fn new_loader_never_reuses_ref() {
        let mut m = RefMap::new();
        let a = snap(&mut m, Some("L1"), Some("page"), 42);
        let b = snap(&mut m, Some("L2"), Some("page"), 42);
        assert_ne!(a, b);
        assert!(b.0 > a.0, "ids are monotonic");
    }

    #[test]
    fn new_session_never_reuses_ref() {
        let mut m = RefMap::new();
        let a = snap(&mut m, Some("L1"), Some("s1"), 42);
        let b = snap(&mut m, Some("L1"), Some("s2"), 42);
        assert_ne!(a, b);
    }

    #[test]
    fn unknown_document_breaks_continuity() {
        let mut m = RefMap::new();
        let refs: Vec<Ref> = [None, None, Some("L1"), None, Some("L1")]
            .into_iter()
            .map(|l| snap(&mut m, l, Some("page"), 42))
            .collect();
        let unique: std::collections::HashSet<_> = refs.iter().collect();
        assert_eq!(unique.len(), refs.len(), "{refs:?}");
    }

    #[test]
    fn top_navigation_drops_frame_documents() {
        let mut m = RefMap::new();
        m.observe_document(Some("page"), None, Some("page"), Some("L1"));
        let k = m.observe_document(Some("page"), Some("F"), Some("page"), Some("FL"));
        let a = m.allocate(Some("page"), Some("F"), Some(5), k);
        m.observe_document(Some("page"), None, Some("page"), Some("L2"));
        let k = m.observe_document(Some("page"), Some("F"), Some("page"), Some("FL"));
        assert_ne!(m.allocate(Some("page"), Some("F"), Some(5), k), a);
    }

    #[test]
    fn staged_map_keeps_identity_but_not_live_refs() {
        let mut m = RefMap::new();
        let r = snap(&mut m, Some("L1"), Some("page"), 42);
        m.insert(
            r,
            RefEntry {
                backend_node_id: Some(42),
                role: "button".into(),
                name: "Go".into(),
                nth: None,
                frame_id: None,
                document: None,
            },
            Some("page"),
            None,
        );
        assert_eq!(
            m.get(r).unwrap().document,
            Some((Some("page".into()), "L1".into()))
        );
        let mut s = m.staged();
        assert!(s.is_empty());
        assert_eq!(snap(&mut s, Some("L1"), Some("page"), 42), r);
        assert_eq!(m.len(), 1, "live map untouched by staging");
    }
}
