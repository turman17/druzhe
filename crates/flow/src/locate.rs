//! Turns a step's stored locators into a live target. Locators are tried in order; the
//! first one that picks exactly one element wins.
//!
//! role/name/label/text_near are scored against the snapshot refs (no browser round
//! trip); css/xpath are checked on the page with `ElementPresent`. `frame_url_pattern` is
//! passed through but not used for scoring: snapshot refs carry frame ids, not URLs.

use bagent_core::{Browser, Locator, Postcondition, RefInfo, Result, Snapshot, Target};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    /// Which of the given locators matched.
    pub index: usize,
    pub target: Target,
}

/// How far (in snapshot lines) `text_near` looks from the text to the element.
const NEAR_LINES: usize = 3;

pub async fn resolve(
    browser: &dyn Browser,
    snap: &Snapshot,
    locators: &[Locator],
) -> Result<Option<Located>> {
    for (index, l) in locators.iter().enumerate() {
        if let Some(info) = best(l, snap) {
            return Ok(Some(Located {
                index,
                target: info.r#ref.into(),
            }));
        }
        if l.css.is_some() || l.xpath.is_some() {
            let sel = Locator {
                css: l.css.clone(),
                xpath: l.xpath.clone(),
                frame_url_pattern: l.frame_url_pattern.clone(),
                ..Locator::default()
            };
            if browser
                .check(&Postcondition::ElementPresent(sel.clone()))
                .await?
            {
                return Ok(Some(Located {
                    index,
                    target: sel.into(),
                }));
            }
        }
    }
    Ok(None)
}

/// The single highest-scoring ref, or None when nothing matches or the top score is tied.
fn best<'s>(l: &Locator, snap: &'s Snapshot) -> Option<&'s RefInfo> {
    let lines: Vec<String> = snap.text.lines().map(norm).collect();
    let mut top: Option<(u32, &RefInfo)> = None;
    let mut tied = false;
    for info in &snap.refs {
        let Some(s) = score(l, info, &lines) else {
            continue;
        };
        match top {
            Some((t, _)) if s < t => {}
            Some((t, _)) if s == t => tied = true,
            _ => {
                top = Some((s, info));
                tied = false;
            }
        }
    }
    top.filter(|_| !tied).map(|(_, info)| info)
}

/// None means "not this element". Exact name beats label beats contains beats nearby text.
fn score(l: &Locator, info: &RefInfo, lines: &[String]) -> Option<u32> {
    if l.role.is_none() && l.name.is_none() && l.label.is_none() && l.text_near.is_none() {
        return None;
    }
    let name = norm(&info.name);
    let mut s = 0;
    if let Some(role) = &l.role {
        if norm(role) != norm(&info.role) {
            return None;
        }
        s += 10;
    }
    for (want, exact, partial) in [(&l.name, 100, 40), (&l.label, 90, 35)] {
        if let Some(want) = want {
            s += text_score(&norm(want), &name, exact, partial)?;
        }
    }
    if let Some(text) = &l.text_near {
        s += near_score(&norm(text), info, lines)?;
    }
    Some(s)
}

fn text_score(want: &str, name: &str, exact: u32, partial: u32) -> Option<u32> {
    if name == want {
        Some(exact)
    } else if !want.is_empty() && name.contains(want) {
        Some(partial)
    } else {
        None
    }
}

/// Fields usually follow their caption, so an element below the text scores a bit higher
/// than one the same distance above.
fn near_score(text: &str, info: &RefInfo, lines: &[String]) -> Option<u32> {
    let marker = format!("[ref={}]", info.r#ref.id());
    let at = lines.iter().position(|l| l.contains(&marker))?;
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.contains(text))
        .filter_map(|(i, _)| {
            let d = at.abs_diff(i);
            let d = u32::try_from(d).ok().filter(|_| d <= NEAR_LINES)?;
            Some(if at >= i { 30 - 5 * d } else { 25 - 5 * d })
        })
        .max()
}

fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
