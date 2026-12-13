//! The pages the window keeps (ADR 0198): the one it shows, and the pages of
//! machines it showed lately, still loaded behind it, so switching back to
//! one shows it as it was rather than loading it again. A page costs about a
//! browser tab, so only one is kept, the least lately shown let go first.
//! This decides which; the window does it.

/// How many pages are kept besides the one shown. A page kept costs about
/// 280 MB in WebKitGTK with a large store's UI in it; on a machine with 8 GB,
/// beside the daemon, an agent and an editor, one is what's left to spare,
/// and it's all going back and forth between two machines needs.
pub const KEPT: usize = 1;

/// A page the window made: which backend's UI it shows, and at which origin,
/// to know a daemon that moved since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub label: String,
    pub backend: String,
    pub origin: String,
    /// When it was last shown, as switches are counted.
    shown_at: u64,
}

/// What the window does to switch to another backend.
#[derive(Debug, PartialEq, Eq)]
pub enum Switch {
    /// Shows the page kept for it, and hides the one shown.
    Show { label: String, hide: Option<String> },
    /// Makes a page for it and shows that, hides the one shown, and closes
    /// the pages let go of: one past what's kept, or one whose daemon moved.
    New { label: String, hide: Option<String>, close: Vec<String> },
}

#[derive(Debug, Default)]
pub struct Pages {
    shown: Option<Page>,
    kept: Vec<Page>,
    /// Switches so far, and pages made so far.
    switches: u64,
    made: u32,
}

impl Pages {
    /// The page the window starts with, showing nothing yet.
    pub fn start(label: &str) -> Self {
        Self {
            shown: Some(Page { label: label.to_owned(), backend: String::new(), origin: String::new(), shown_at: 0 }),
            made: 1,
            ..Self::default()
        }
    }

    pub fn shown(&self) -> Option<&Page> {
        self.shown.as_ref()
    }

    /// The page with `label`, shown or kept.
    pub fn page(&self, label: &str) -> Option<&Page> {
        self.shown.iter().chain(&self.kept).find(|page| page.label == label)
    }

    /// The shown page now shows `backend`'s UI at `origin`: the first time,
    /// or after its daemon moved and the page followed it.
    pub fn showing(&mut self, backend: &str, origin: &str) {
        if let Some(shown) = &mut self.shown {
            backend.clone_into(&mut shown.backend);
            origin.clone_into(&mut shown.origin);
        }
    }

    /// Switches to `backend`, whose UI is at `origin`.
    pub fn switch_to(&mut self, backend: &str, origin: &str) -> Switch {
        self.switches += 1;
        let now = self.switches;
        let mut close = Vec::new();
        if let Some(at) = self.kept.iter().position(|page| page.backend == backend) {
            let mut page = self.kept.remove(at);
            if page.origin == origin {
                page.shown_at = now;
                let label = page.label.clone();
                let hide = self.keep_shown(page);
                return Switch::Show { label, hide };
            }
            // Its daemon started again elsewhere: the page kept is of a UI that's gone.
            close.push(page.label);
        }
        let label = format!("page-{}", self.made);
        self.made += 1;
        let page = Page { label: label.clone(), backend: backend.to_owned(), origin: origin.to_owned(), shown_at: now };
        let starting = self.shown.as_ref().is_some_and(|shown| shown.backend.is_empty());
        let hide = self.keep_shown(page);
        if starting {
            // The starting page showed no backend's UI: nothing to keep.
            close.extend(hide);
            return Switch::New { label, hide: None, close };
        }
        while self.kept.len() > KEPT {
            let oldest = self.kept.iter().enumerate().min_by_key(|(_, page)| page.shown_at).map(|(at, _)| at);
            if let Some(at) = oldest {
                close.push(self.kept.remove(at).label);
            }
        }
        // A page let go of isn't hidden first.
        let hide = hide.filter(|label| !close.contains(label));
        Switch::New { label, hide, close }
    }

    /// Shows `page`, keeping the one shown behind it unless it showed
    /// nothing yet; gives the one to hide.
    fn keep_shown(&mut self, page: Page) -> Option<String> {
        let was = self.shown.replace(page)?;
        let label = was.label.clone();
        if !was.backend.is_empty() {
            self.kept.push(was);
        }
        Some(label)
    }

    /// Forgets a page that's gone, as one whose daemon stopped.
    pub fn forget(&mut self, label: &str) {
        self.kept.retain(|page| page.label != label);
    }

    /// Keeps only the page `label`, now showing `backend` at `origin`, as the
    /// window does when it can't keep pages; gives the others to close.
    pub fn only(&mut self, label: &str, backend: &str, origin: &str) -> Vec<String> {
        let others = self.shown.iter().chain(&self.kept).map(|page| page.label.clone()).filter(|other| other != label).collect();
        self.kept.clear();
        self.shown = Some(Page {
            label: label.to_owned(),
            backend: backend.to_owned(),
            origin: origin.to_owned(),
            shown_at: self.switches,
        });
        others
    }

    /// Lets go of the page kept for `backend`, as a machine removed or
    /// disconnected; gives it to close. The page shown is left to the
    /// window, which goes to another backend.
    pub fn let_go(&mut self, backend: &str) -> Option<String> {
        let at = self.kept.iter().position(|page| page.backend == backend)?;
        Some(self.kept.remove(at).label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> Pages {
        let mut pages = Pages::start("page-0");
        pages.showing("native", "http://127.0.0.1:1");
        pages
    }

    #[test]
    fn a_backend_shown_before_is_shown_from_its_kept_page() {
        let mut pages = started();
        assert_eq!(
            pages.switch_to("ssh:desk", "http://127.0.0.1:2"),
            Switch::New { label: "page-1".into(), hide: Some("page-0".into()), close: vec![] }
        );
        assert_eq!(
            pages.switch_to("native", "http://127.0.0.1:1"),
            Switch::Show { label: "page-0".into(), hide: Some("page-1".into()) }
        );
        assert_eq!(pages.shown().map(|page| page.label.as_str()), Some("page-0"));
        assert!(pages.page("page-1").is_some(), "the desktop's page is kept behind");
    }

    #[test]
    fn a_page_whose_daemon_moved_is_closed_and_made_again() {
        let mut pages = started();
        pages.switch_to("ssh:desk", "http://127.0.0.1:2");
        assert_eq!(
            pages.switch_to("native", "http://127.0.0.1:9"),
            Switch::New { label: "page-2".into(), hide: Some("page-1".into()), close: vec!["page-0".into()] }
        );
    }

    #[test]
    fn past_what_is_kept_the_page_least_lately_shown_goes() {
        let mut pages = started();
        pages.switch_to("ssh:a", "http://127.0.0.1:2");
        // This computer's page, kept behind `a`'s, is let go of for `b`'s.
        assert_eq!(
            pages.switch_to("ssh:b", "http://127.0.0.1:3"),
            Switch::New { label: "page-2".into(), hide: Some("page-1".into()), close: vec!["page-0".into()] }
        );
        assert!(pages.page("page-0").is_none());
        // Back to `a`, kept: shown, and `b`'s kept behind it.
        assert_eq!(
            pages.switch_to("ssh:a", "http://127.0.0.1:2"),
            Switch::Show { label: "page-1".into(), hide: Some("page-2".into()) }
        );
        assert_eq!(
            pages.switch_to("native", "http://127.0.0.1:1"),
            Switch::New { label: "page-3".into(), hide: Some("page-1".into()), close: vec!["page-2".into()] }
        );
    }

    #[test]
    fn a_machine_let_go_of_has_its_kept_page_closed() {
        let mut pages = started();
        pages.switch_to("ssh:desk", "http://127.0.0.1:2");
        pages.switch_to("native", "http://127.0.0.1:1");
        assert_eq!(pages.let_go("ssh:desk"), Some("page-1".into()));
        assert_eq!(pages.let_go("ssh:desk"), None);
        assert!(matches!(pages.switch_to("ssh:desk", "http://127.0.0.1:2"), Switch::New { .. }), "made again when shown again");
    }

    #[test]
    fn falling_back_to_one_page_closes_the_others() {
        let mut pages = started();
        pages.switch_to("ssh:a", "http://127.0.0.1:2");
        let mut closed = pages.only("page-1", "ssh:a", "http://127.0.0.1:2");
        closed.sort();
        assert_eq!(closed, vec!["page-0".to_owned()]);
        assert_eq!(pages.shown().map(|page| (page.label.as_str(), page.backend.as_str())), Some(("page-1", "ssh:a")));
        assert!(pages.page("page-0").is_none());
    }

    #[test]
    fn the_starting_page_showing_nothing_is_not_kept() {
        let mut pages = Pages::start("page-0");
        assert_eq!(
            pages.switch_to("ssh:desk", "http://127.0.0.1:2"),
            Switch::New { label: "page-1".into(), hide: None, close: vec!["page-0".into()] }
        );
        assert!(pages.page("page-0").is_none(), "it showed no backend's UI");
    }
}
