use bagent_core::{Action, Snapshot, Step, Target};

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

/// Why `step` needs out-of-band confirmation, or `None`. The flag on the step wins; otherwise
/// clicks and checks are judged by the target's accessible name (from `snap` for refs) and,
/// for locators, also by label and nearby text. Typing, filling and navigation never commit
/// on their own.
pub fn irreversible_reason(step: &Step, snap: Option<&Snapshot>) -> Option<String> {
    if step.irreversible {
        return Some("step marked irreversible".into());
    }
    let target = match &step.action {
        Action::Click { target } | Action::Check { target, .. } => target,
        _ => return None,
    };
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
    let extra = step.locators.iter().flat_map(|l| [&l.name, &l.label]);
    names
        .into_iter()
        .chain(extra.flatten().map(String::as_str))
        .find(|n| is_irreversible_text(n))
        .map(|n| format!("target {n:?} looks irreversible"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bagent_core::{Locator, Ref, RefInfo};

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
        let mut s = step(Action::Press {
            key: "Enter".into(),
        });
        assert!(irreversible_reason(&s, None).is_none());
        s.irreversible = true;
        assert!(irreversible_reason(&s, None).is_some());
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
        assert!(irreversible_reason(&click(1), Some(&snap)).is_some());
        assert!(irreversible_reason(&click(2), Some(&snap)).is_none());
    }

    #[test]
    fn locator_click_uses_name_label_and_fallbacks() {
        let s = step(Action::Click {
            target: Locator::role("link", "Publish").into(),
        });
        assert!(irreversible_reason(&s, None).is_some());
        let mut s = step(Action::Click {
            target: Locator::css("#go").into(),
        });
        assert!(irreversible_reason(&s, None).is_none());
        s.locators = vec![Locator::role("button", "Place order")];
        assert!(irreversible_reason(&s, None).is_some());
    }

    #[test]
    fn fill_never_commits() {
        let s = step(Action::Fill {
            target: Locator::role("textbox", "Delete reason").into(),
            value: "submit".into(),
        });
        assert!(irreversible_reason(&s, None).is_none());
    }
}
