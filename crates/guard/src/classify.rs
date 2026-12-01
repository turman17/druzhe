use bagent_core::{Action, Locator, Snapshot, Step, Target};

/// Single words that mark an element as committing something. Matched as whole tokens,
/// case-insensitively, so "Posts" or "Submitted" do not match. Multilingual-lite: en, es,
/// fr, de, pt, it, ru, uk.
const WORDS: &[&str] = &[
    // en
    "submit",
    "publish",
    "post",
    "send",
    "pay",
    "buy",
    "purchase",
    "checkout",
    "delete",
    "remove",
    "apply",
    "confirm",
    "transfer",
    "subscribe",
    "unsubscribe",
    "tweet",
    // es / pt
    "enviar",
    "publicar",
    "pagar",
    "comprar",
    "eliminar",
    "borrar",
    "confirmar",
    "aplicar",
    "postular",
    "excluir",
    "candidatar",
    "finalizar",
    // fr
    "envoyer",
    "publier",
    "payer",
    "acheter",
    "supprimer",
    "confirmer",
    "postuler",
    "valider",
    "commander",
    // de
    "senden",
    "absenden",
    "veröffentlichen",
    "bezahlen",
    "kaufen",
    "löschen",
    "entfernen",
    "bestätigen",
    "bewerben",
    "bestellen",
    // it
    "invia",
    "pubblica",
    "paga",
    "acquista",
    "elimina",
    "conferma",
    "candidati",
    // ru / uk
    "отправить",
    "опубликовать",
    "оплатить",
    "купить",
    "удалить",
    "подтвердить",
    "надіслати",
    "опублікувати",
    "оплатити",
    "купити",
    "видалити",
    "підтвердити",
];

/// Phrases matched as consecutive tokens.
const PHRASES: &[&[&str]] = &[
    &["place", "order"],
    &["check", "out"],
    &["sign", "and", "submit"],
    &["jetzt", "kaufen"],
    &["kostenpflichtig", "bestellen"],
];

fn tokens(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// True when a button, link or form label reads like an irreversible commit.
pub fn is_irreversible_text(s: &str) -> bool {
    let t = tokens(s);
    t.iter().any(|w| WORDS.contains(&w.as_str()))
        || PHRASES.iter().any(|p| {
            t.windows(p.len())
                .any(|w| w.iter().zip(p.iter()).all(|(a, b)| a == b))
        })
}

/// Roles that hold form input; Enter or Space there may submit the form.
const FIELD_ROLES: &[&str] = &[
    "textbox",
    "combobox",
    "checkbox",
    "radio",
    "spinbutton",
    "slider",
    "switch",
    "listbox",
];

/// Why `step` needs out-of-band confirmation, or `None`. Fails closed: when the target or
/// focus cannot be judged, it asks.
///
/// - The flag on the step wins.
/// - Clicks and checks are judged by the target's accessible name (from `snap` for refs)
///   and, for locators, also by label and nearby text. A ref with no name from any source
///   is irreversible.
/// - Uploads always are: local data leaves the machine.
/// - Enter or Space acts on the focused element, taken from `prev` (the step before):
///   a form field submits, a search box does not, a clicked button is judged by its name,
///   and unknown focus is irreversible.
/// - Typing, filling and navigation never commit on their own.
pub fn irreversible_reason(
    step: &Step,
    prev: Option<&Step>,
    snap: Option<&Snapshot>,
) -> Option<String> {
    if step.irreversible {
        return Some("step marked irreversible".into());
    }
    match &step.action {
        Action::Click { target } | Action::Check { target, .. } => {
            target_reason(target, &step.locators, snap)
        }
        Action::Upload { .. } => Some("upload sends local files to the site".into()),
        Action::Press { key } if activates(key) => focus_reason(prev),
        _ => None,
    }
}

/// Keys that submit a form from a field or activate a focused button (with any modifiers).
fn activates(key: &str) -> bool {
    let k = if key == " " {
        key
    } else {
        key.rsplit('+').next().unwrap_or(key)
    };
    matches!(
        k,
        "Enter" | "NumpadEnter" | "Return" | "Space" | "Spacebar" | " "
    )
}

/// `prev`'s refs point into an older snapshot, so only its locators are trusted here.
fn focus_reason(prev: Option<&Step>) -> Option<String> {
    let unknown = || Some("key press with unknown focus may submit a form".to_string());
    let Some(prev) = prev else {
        return unknown();
    };
    let target = match &prev.action {
        Action::Click { target }
        | Action::Check { target, .. }
        | Action::Fill { target, .. }
        | Action::Type { target, .. }
        | Action::Select { target, .. }
        | Action::Upload { target, .. } => target,
        _ => return unknown(),
    };
    let role = prev
        .locators
        .iter()
        .chain(match target {
            Target::Locator(l) => Some(l),
            Target::Ref(_) => None,
        })
        .find_map(|l| l.role.as_deref());
    match (&prev.action, role) {
        (_, Some("searchbox")) => None,
        (Action::Click { .. }, Some(r)) if !FIELD_ROLES.contains(&r) => {
            target_reason(target, &prev.locators, None)
        }
        (Action::Click { .. }, None) => unknown(),
        _ => Some("Enter or Space in a form field submits it".into()),
    }
}

fn target_reason(target: &Target, locators: &[Locator], snap: Option<&Snapshot>) -> Option<String> {
    let names: Vec<&str> = match target {
        Target::Ref(r) => snap
            .and_then(|s| s.get(*r))
            .map(|i| vec![i.name.as_str()])
            .unwrap_or_default(),
        Target::Locator(l) => [&l.name, &l.label, &l.text_near]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect(),
    };
    let extra = locators.iter().flat_map(|l| [&l.name, &l.label]);
    let names: Vec<&str> = names
        .into_iter()
        .chain(extra.flatten().map(String::as_str))
        .filter(|n| !n.trim().is_empty())
        .collect();
    if let Some(n) = names.iter().find(|n| is_irreversible_text(n)) {
        return Some(format!("target {n:?} looks irreversible"));
    }
    match target {
        Target::Ref(r) if names.is_empty() => {
            Some(format!("target {} has no name to judge", r.id()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::{Ref, RefInfo};

    fn step(action: Action) -> Step {
        Step {
            action,
            locators: vec![],
            postcondition: None,
            irreversible: false,
            note: None,
        }
    }

    #[test]
    fn english_words_and_phrases() {
        for s in [
            "Submit application",
            "Publish",
            "Post",
            "Send message",
            "Pay $20",
            "Buy now",
            "Place order",
            "Delete account",
            "Remove",
            "Apply",
            "Confirm",
            "Check out",
            "SUBMIT",
        ] {
            assert!(is_irreversible_text(s), "{s}");
        }
    }

    #[test]
    fn harmless_labels() {
        for s in [
            "Next",
            "Search",
            "Posts",
            "Submitted",
            "Cancel",
            "Save draft",
            "Order history",
            "Checkbox",
            "",
        ] {
            assert!(!is_irreversible_text(s), "{s}");
        }
    }

    #[test]
    fn multilingual_lite() {
        for s in [
            "Enviar solicitud",
            "Publier",
            "Jetzt kaufen",
            "Löschen",
            "Acquista ora",
            "Отправить",
            "Видалити",
        ] {
            assert!(is_irreversible_text(s), "{s}");
        }
    }

    #[test]
    fn explicit_flag_wins() {
        let mut s = step(Action::Scroll {
            target: None,
            dx: 0,
            dy: 100,
        });
        assert!(irreversible_reason(&s, None, None).is_none());
        s.irreversible = true;
        assert!(irreversible_reason(&s, None, None).is_some());
    }

    fn press(key: &str) -> Step {
        step(Action::Press { key: key.into() })
    }

    fn filled(l: Locator) -> Step {
        Step {
            locators: vec![l.clone()],
            ..step(Action::Fill {
                target: l.into(),
                value: "x".into(),
            })
        }
    }

    #[test]
    fn enter_or_space_in_a_form_field_submits() {
        let email = filled(Locator::role("textbox", "Email"));
        for key in ["Enter", "NumpadEnter", "Control+Enter", "Space", " "] {
            assert!(
                irreversible_reason(&press(key), Some(&email), None).is_some(),
                "{key}"
            );
        }
        // A field found only by css is still a field.
        let css = filled(Locator::css("#email"));
        assert!(irreversible_reason(&press("Enter"), Some(&css), None).is_some());
        assert!(irreversible_reason(&press("Tab"), Some(&email), None).is_none());
    }

    #[test]
    fn enter_with_unknown_focus_fails_closed() {
        assert!(irreversible_reason(&press("Enter"), None, None).is_some());
        let nav = step(Action::Navigate {
            url: "https://x.test".into(),
        });
        assert!(irreversible_reason(&press("Enter"), Some(&nav), None).is_some());
    }

    #[test]
    fn enter_in_a_search_box_or_on_a_harmless_button_is_allowed() {
        let search = filled(Locator::role("searchbox", "Search"));
        assert!(irreversible_reason(&press("Enter"), Some(&search), None).is_none());
        let next = click_step(Locator::role("button", "Next"));
        assert!(irreversible_reason(&press("Enter"), Some(&next), None).is_none());
        let send = click_step(Locator::role("button", "Send"));
        assert!(irreversible_reason(&press("Space"), Some(&send), None).is_some());
    }

    fn click_step(l: Locator) -> Step {
        Step {
            locators: vec![l.clone()],
            ..step(Action::Click { target: l.into() })
        }
    }

    #[test]
    fn upload_is_irreversible() {
        let s = step(Action::Upload {
            target: Locator::role("button", "Choose file").into(),
            paths: vec!["/tmp/cv.pdf".into()],
        });
        assert!(irreversible_reason(&s, None, None).is_some());
    }

    #[test]
    fn unnamed_or_unknown_ref_fails_closed() {
        let click = step(Action::Click {
            target: Ref(9).into(),
        });
        assert!(irreversible_reason(&click, None, None).is_some());
        let snap = Snapshot {
            refs: vec![RefInfo {
                r#ref: Ref(1),
                role: "button".into(),
                name: "  ".into(),
                frame_id: None,
            }],
            ..Snapshot::default()
        };
        assert!(irreversible_reason(&click, None, Some(&snap)).is_some());
        let unnamed = step(Action::Click {
            target: Ref(1).into(),
        });
        assert!(irreversible_reason(&unnamed, None, Some(&snap)).is_some());
        // The recorded locators can still name a ref the snapshot no longer has.
        let named = Step {
            locators: vec![Locator::role("button", "Next")],
            ..click
        };
        assert!(irreversible_reason(&named, None, None).is_none());
    }

    #[test]
    fn ref_click_uses_snapshot_name() {
        let snap = Snapshot {
            refs: vec![
                RefInfo {
                    r#ref: Ref(1),
                    role: "button".into(),
                    name: "Submit application".into(),
                    frame_id: None,
                },
                RefInfo {
                    r#ref: Ref(2),
                    role: "button".into(),
                    name: "Next".into(),
                    frame_id: None,
                },
            ],
            ..Snapshot::default()
        };
        let click = |n| {
            step(Action::Click {
                target: Ref(n).into(),
            })
        };
        assert!(irreversible_reason(&click(1), None, Some(&snap)).is_some());
        assert!(irreversible_reason(&click(2), None, Some(&snap)).is_none());
    }

    #[test]
    fn locator_click_uses_name_label_and_fallbacks() {
        let s = step(Action::Click {
            target: Locator::role("link", "Publish").into(),
        });
        assert!(irreversible_reason(&s, None, None).is_some());
        let mut s = step(Action::Click {
            target: Locator::css("#go").into(),
        });
        assert!(irreversible_reason(&s, None, None).is_none());
        s.locators = vec![Locator::role("button", "Place order")];
        assert!(irreversible_reason(&s, None, None).is_some());
    }

    #[test]
    fn fill_never_commits() {
        let s = step(Action::Fill {
            target: Locator::role("textbox", "Delete reason").into(),
            value: "submit".into(),
        });
        assert!(irreversible_reason(&s, None, None).is_none());
    }
}
