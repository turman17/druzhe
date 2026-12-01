use bagent_core::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptchaKind {
    Recaptcha,
    Hcaptcha,
    Turnstile,
    /// A generic "verify you are human" style interstitial.
    Challenge,
}

const MARKERS: &[(&str, CaptchaKind)] = &[
    ("recaptcha", CaptchaKind::Recaptcha),
    ("google.com/recaptcha", CaptchaKind::Recaptcha),
    ("hcaptcha", CaptchaKind::Hcaptcha),
    ("challenges.cloudflare.com", CaptchaKind::Turnstile),
    ("turnstile", CaptchaKind::Turnstile),
    ("verify you are human", CaptchaKind::Challenge),
    ("verify that you are human", CaptchaKind::Challenge),
    ("i'm not a robot", CaptchaKind::Challenge),
    ("i am not a robot", CaptchaKind::Challenge),
    ("are you a robot", CaptchaKind::Challenge),
    ("checking your browser", CaptchaKind::Challenge),
    ("just a moment...", CaptchaKind::Challenge),
];

/// Heuristic captcha check over a snapshot's URL, title, text, ref names and frame ids. On a
/// hit the caller hands over to the user; we never try to solve or evade it.
pub fn detect_captcha(snap: &Snapshot) -> Option<CaptchaKind> {
    let fields = [snap.url.as_str(), snap.title.as_str(), snap.text.as_str()]
        .into_iter()
        .chain(snap.refs.iter().map(|r| r.name.as_str()))
        .chain(snap.refs.iter().filter_map(|r| r.frame_id.as_deref()));
    let hay = fields
        .map(|f| f.to_lowercase().replace('\u{2019}', "'"))
        .collect::<Vec<_>>()
        .join("\n");
    MARKERS
        .iter()
        .find(|(m, _)| hay.contains(m))
        .map(|(_, k)| *k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::{Ref, RefInfo};

    fn text(t: &str) -> Snapshot {
        Snapshot {
            url: "https://x.test/".into(),
            text: t.into(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn iframes() {
        assert_eq!(
            detect_captcha(&text("- iframe \"reCAPTCHA\" [ref=e3]")),
            Some(CaptchaKind::Recaptcha)
        );
        assert_eq!(
            detect_captcha(&text(
                "- iframe \"Widget containing checkbox for hCaptcha security challenge\""
            )),
            Some(CaptchaKind::Hcaptcha)
        );
        let s = Snapshot {
            refs: vec![RefInfo {
                r#ref: Ref(1),
                role: "checkbox".into(),
                name: "Verify".into(),
                frame_id: Some("https://challenges.cloudflare.com/cdn-cgi/x".into()),
            }],
            ..text("")
        };
        assert_eq!(detect_captcha(&s), Some(CaptchaKind::Turnstile));
    }

    #[test]
    fn challenge_text() {
        assert_eq!(
            detect_captcha(&text("Please Verify You Are Human to continue")),
            Some(CaptchaKind::Challenge)
        );
        assert_eq!(
            detect_captcha(&text("I\u{2019}m not a robot")),
            Some(CaptchaKind::Challenge)
        );
    }

    #[test]
    fn ordinary_page() {
        assert_eq!(
            detect_captcha(&text("- button \"Submit\" [ref=e1]\nWelcome back")),
            None
        );
    }
}
