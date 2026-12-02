use bagent_core::{Action, Element, Locator, Snapshot, Step, Target};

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
    "book",
    "reserve",
    "donate",
    "withdraw",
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

/// Phrases matched in order, with up to [`PHRASE_GAP`] other tokens between words ("Place
/// your order").
const PHRASES: &[&[&str]] = &[
    &["place", "order"],
    &["order", "now"],
    &["complete", "order"],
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

const PHRASE_GAP: usize = 2;

/// True when `phrase` occurs in `t` starting at `start`, its words at most `PHRASE_GAP`
/// tokens apart.
fn phrase_at(t: &[String], start: usize, phrase: &[&str]) -> bool {
    let Some((first, rest)) = phrase.split_first() else {
        return true;
    };
    t.get(start).is_some_and(|w| w == first)
        && (rest.is_empty()
            || (start + 1..=start + 1 + PHRASE_GAP).any(|next| phrase_at(t, next, rest)))
}

/// True when a button, link or form label reads like an irreversible commit.
pub(crate) fn is_irreversible_text(s: &str) -> bool {
    let t = tokens(s);
    t.iter().any(|w| WORDS.contains(&w.as_str()))
        || PHRASES
            .iter()
            .any(|p| (0..t.len()).any(|i| phrase_at(&t, i, p)))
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
/// - Typing a newline presses Enter in the target, so it is judged like Enter there.
/// - Filling and navigation never commit on their own.
///
/// This judges what a step says about itself (names a caller wrote); [`live_reason`] judges
/// the element the page has at act time, which is what the guard enforces.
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
        Action::Type { text, .. } if has_newline(text) => focus_reason(Some(step)),
        _ => None,
    }
}

/// [`irreversible_reason`] for `action` about to run on `locators`, before it is a stored
/// step.
pub fn action_reason(
    action: &Action,
    locators: &[Locator],
    prev: Option<&Step>,
    snap: Option<&Snapshot>,
) -> Option<String> {
    let probe = Step {
        action: action.clone(),
        locators: locators.to_vec(),
        postcondition: None,
        irreversible: false,
        note: None,
    };
    irreversible_reason(&probe, prev, snap)
}

fn has_newline(s: &str) -> bool {
    s.contains(['\n', '\r'])
}

/// Roles that activate on Enter or Space like a click.
const ACTIVATE_ROLES: &[&str] = &[
    "button",
    "link",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "tab",
    "option",
];

/// Why `action` needs confirmation, judged from the live element it acts on (`el`, from
/// `Browser::describe` at act time) and, for key presses, the focused element (`focus`).
/// Fails closed: an element that cannot be described, or has no name, asks.
///
/// - Click and Check: the element's accessible name.
/// - Upload: always (local data leaves the machine).
/// - Enter or Space: judged on the focused element: a button or link as a click on it,
///   Space in a text field types, Enter in a search field searches, Enter in any other field
///   may submit or send, nothing focused (body) does nothing.
/// - Type: into a button or link it activates it (a click); a newline is Enter on the target.
/// - Fill, Select, Navigate, Scroll, Wait never commit on their own.
pub(crate) fn live_reason(
    action: &Action,
    el: Option<&Element>,
    focus: Option<&Element>,
) -> Option<String> {
    match action {
        Action::Click { .. } | Action::Check { .. } => activate_reason(el),
        Action::Upload { .. } => Some("upload sends local files to the site".into()),
        Action::Press { key } if activates(key) => key_reason(key, focus),
        Action::Type { text, .. } => match el {
            Some(e) if is_activator(e) => activate_reason(el),
            _ if has_newline(text) => key_reason("Enter", el),
            // A typed space toggles a checkbox, radio or switch.
            Some(_) if text.contains(' ') => key_reason(" ", el),
            _ => None,
        },
        _ => None,
    }
}

fn is_activator(e: &Element) -> bool {
    ACTIVATE_ROLES.contains(&e.role.as_str())
        || matches!(e.tag.as_str(), "button" | "a")
        || e.submits
}

fn is_field(e: &Element) -> bool {
    FIELD_ROLES.contains(&e.role.as_str())
        || e.role == "searchbox"
        || matches!(e.tag.as_str(), "input" | "textarea" | "select")
}

/// A click (or the same by keyboard) on `el`. A form's submit button commits whatever it
/// is called ("Continue" on a checkout form), unless the form is a search.
fn activate_reason(el: Option<&Element>) -> Option<String> {
    let Some(e) = el else {
        return Some("the target could not be checked on the page".into());
    };
    if e.submits && !e.search {
        return Some(format!("{} submits a form", element_label(e)));
    }
    let name = e.name.trim();
    if name.is_empty() {
        return Some(format!(
            "the target {} has no name to judge",
            element_label(e)
        ));
    }
    // A harmless aria-label must not hide a visible "Pay".
    [name, e.text.trim()]
        .into_iter()
        .find(|t| is_irreversible_text(t))
        .map(|t| format!("target {t:?} looks irreversible"))
}

fn key_reason(key: &str, focus: Option<&Element>) -> Option<String> {
    let Some(e) = focus else {
        return Some("key press with unknown focus may submit a form".into());
    };
    let space = key == " "
        || key
            .rsplit('+')
            .next()
            .is_some_and(|k| matches!(k.to_ascii_lowercase().as_str(), "space" | "spacebar"));
    if is_activator(e) {
        return activate_reason(Some(e));
    }
    if is_field(e) {
        let text =
            matches!(e.role.as_str(), "textbox" | "searchbox" | "combobox") || e.tag == "textarea";
        return match (space, text) {
            (true, true) => None,
            // Space toggles a checkbox, radio or switch: like a click on it.
            (true, false) => activate_reason(Some(e)),
            (false, _) if e.search || e.role == "searchbox" => None,
            (false, _) => Some("Enter in a form field may submit or send it".into()),
        };
    }
    if matches!(e.tag.as_str(), "body" | "html") {
        return None;
    }
    activate_reason(Some(e))
}

/// e.g. `button "Place order"`, or the tag when the role is empty.
pub(crate) fn element_label(e: &Element) -> String {
    let kind = if e.role.is_empty() { &e.tag } else { &e.role };
    if e.name.trim().is_empty() {
        kind.clone()
    } else {
        format!("{kind} {:?}", e.name)
    }
}

/// Keys that submit a form from a field or activate a focused button (with any modifiers).
fn activates(key: &str) -> bool {
    // The page's key parser takes any case ("enter", "Control+SPACE").
    let k = if key == " " {
        key.to_string()
    } else {
        key.rsplit('+').next().unwrap_or(key).to_ascii_lowercase()
    };
    matches!(
        k.as_str(),
        "enter" | "numpadenter" | "return" | "space" | "spacebar" | " "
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
    fn real_commit_labels() {
        // H3: labels from live checkout, booking, donation and banking pages.
        for s in [
            "Place your order",
            "Place your order and pay",
            "Book now",
            "Reserve",
            "Reserve a table",
            "Order now",
            "Donate $25",
            "Complete order",
            "Complete your order",
            "Withdraw funds",
            "Transfer money",
        ] {
            assert!(is_irreversible_text(s), "{s}");
        }
        // Gaps are bounded: the words must stay close.
        assert!(!is_irreversible_text("Place to see your past order"));
        assert!(!is_irreversible_text("Order history"));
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
    fn tab_actions_are_never_irreversible() {
        let email = filled(Locator::role("textbox", "Email"));
        let focus = Element {
            role: "textbox".into(),
            tag: "input".into(),
            in_form: true,
            ..Element::default()
        };
        for a in [
            Action::OpenTab {
                url: "https://x.test/".into(),
                tab: "t2".into(),
            },
            Action::SwitchTab { tab: "t1".into() },
            Action::CloseTab { tab: "t2".into() },
        ] {
            assert!(irreversible_reason(&step(a.clone()), Some(&email), None).is_none());
            assert!(live_reason(&a, None, Some(&focus)).is_none(), "{a:?}");
        }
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

    #[test]
    fn typed_newline_is_enter_in_the_field() {
        let typed = |text: &str, l: Locator| Step {
            locators: vec![l.clone()],
            ..step(Action::Type {
                target: l.into(),
                text: text.into(),
            })
        };
        let email = Locator::role("textbox", "Email");
        assert!(irreversible_reason(&typed("me@x.test\n", email.clone()), None, None).is_some());
        assert!(irreversible_reason(&typed("a\rb", email.clone()), None, None).is_some());
        assert!(irreversible_reason(&typed("me@x.test", email), None, None).is_none());
        let search = Locator::role("searchbox", "Search");
        assert!(irreversible_reason(&typed("shoes\n", search), None, None).is_none());
    }

    fn el(role: &str, name: &str, tag: &str) -> Element {
        Element {
            role: role.into(),
            name: name.into(),
            tag: tag.into(),
            ..Element::default()
        }
    }

    fn click() -> Action {
        Action::Click {
            target: Locator::css("#x").into(),
        }
    }

    #[test]
    fn live_click_judges_the_resolved_element_not_the_locator() {
        // A css-only target, or one whose locator says "Order", is judged by what it is.
        let pay = el("button", "Delete order", "button");
        assert!(live_reason(&click(), Some(&pay), None).is_some());
        let next = el("button", "Next", "button");
        assert!(live_reason(&click(), Some(&next), None).is_none());
        let mut hidden = el("button", "Next", "button");
        hidden.text = "Pay $20".into();
        assert!(live_reason(&click(), Some(&hidden), None).is_some());
    }

    #[test]
    fn a_submit_button_in_a_form_asks_whatever_its_name() {
        // H3: `<button type=submit>Continue</button>` in a checkout form never asked.
        let mut cont = el("button", "Continue", "button");
        cont.submits = true;
        cont.in_form = true;
        assert!(live_reason(&click(), Some(&cont), None).is_some());
        // Enter on it, or in that form's fields, asks too.
        let enter = Action::Press {
            key: "Enter".into(),
        };
        assert!(live_reason(&enter, None, Some(&cont)).is_some());
        let mut zip = el("textbox", "ZIP code", "input");
        zip.in_form = true;
        assert!(live_reason(&enter, None, Some(&zip)).is_some());
        // A search form's submit button does not.
        let mut go = el("button", "Go", "button");
        go.submits = true;
        go.in_form = true;
        go.search = true;
        assert!(live_reason(&click(), Some(&go), None).is_none());
        // A plain button outside a form is judged by its name.
        let next = el("button", "Continue", "button");
        assert!(live_reason(&click(), Some(&next), None).is_none());
    }

    #[test]
    fn live_click_fails_closed() {
        assert!(live_reason(&click(), None, None).is_some());
        let unnamed = el("button", "  ", "button");
        assert!(live_reason(&click(), Some(&unnamed), None).is_some());
        let check = Action::Check {
            target: Locator::css("#x").into(),
            checked: true,
        };
        assert!(live_reason(&check, None, None).is_some());
    }

    #[test]
    fn live_type_newline_or_into_a_button_is_judged() {
        let ty = |text: &str| Action::Type {
            target: Locator::css("#x").into(),
            text: text.into(),
        };
        let mut email = el("textbox", "Email", "input");
        email.in_form = true;
        assert!(live_reason(&ty("me@x.test\n"), Some(&email), None).is_some());
        assert!(live_reason(&ty("me@x.test"), Some(&email), None).is_none());
        let mut search = el("combobox", "Search", "input");
        search.search = true;
        assert!(live_reason(&ty("shoes\n"), Some(&search), None).is_none());
        // A typed space or Enter on a focused button activates it.
        let send = el("button", "Send", "button");
        assert!(live_reason(&ty(" "), Some(&send), None).is_some());
        let next = el("button", "Next", "button");
        assert!(live_reason(&ty(" "), Some(&next), None).is_none());
        // Unknown target with a newline fails closed.
        assert!(live_reason(&ty("x\n"), None, None).is_some());
    }

    #[test]
    fn live_keys_judge_the_focused_element() {
        let press = |k: &str| Action::Press { key: k.into() };
        let mut search = el("searchbox", "Search", "input");
        search.search = true;
        assert!(live_reason(&press("Enter"), None, Some(&search)).is_none());
        let email = el("textbox", "Email", "input");
        assert!(live_reason(&press("Enter"), None, Some(&email)).is_some());
        assert!(live_reason(&press("Space"), None, Some(&email)).is_none());
        let chat = el("textbox", "Message", "div");
        assert!(live_reason(&press("Enter"), None, Some(&chat)).is_some());
        let submit = el("button", "Submit application", "button");
        assert!(live_reason(&press("Space"), None, Some(&submit)).is_some());
        let next = el("link", "Next page", "a");
        assert!(live_reason(&press("Enter"), None, Some(&next)).is_none());
        let terms = el("checkbox", "Delete my data", "input");
        assert!(live_reason(&press("Space"), None, Some(&terms)).is_some());
        let body = el("", "", "body");
        assert!(live_reason(&press("Enter"), None, Some(&body)).is_none());
        assert!(live_reason(&press("Enter"), None, None).is_some());
        assert!(live_reason(&press("Tab"), None, None).is_none());
        // The page's key parser is case-insensitive, so the guard is too.
        for k in ["enter", "RETURN", "Control+enter", "space"] {
            assert!(live_reason(&press(k), None, Some(&submit)).is_some(), "{k}");
            assert!(
                irreversible_reason(&step(press(k)), None, None).is_some(),
                "{k}"
            );
        }
    }

    #[test]
    fn live_typed_space_toggles_a_checkbox() {
        let ty = Action::Type {
            target: Locator::css("#x").into(),
            text: " ".into(),
        };
        let terms = el("checkbox", "Delete my data", "input");
        assert!(live_reason(&ty, Some(&terms), None).is_some());
        let field = el("textbox", "Delete reason", "input");
        assert!(live_reason(&ty, Some(&field), None).is_none());
    }
}
