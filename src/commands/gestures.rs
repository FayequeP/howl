//! Fixed wording for pointer gestures and menus. Like the rest of the grammar it matches
//! fixed verbs against accessible names, with no model.
//!
//! - `right-click|right click <name>`, `double-click|double click <name>`,
//!   `left-click|left click <name>`
//! - `drag [and drop] <name> to|onto|into|on <name>`, and `drag <slider> to <number>`
//! - `open the <name> menu|list|drop-down|dropdown`, and
//!   `open the context menu of|for|on <name>`
//! - `choose|select|pick|click <item> from|in|on the <name> menu|list|drop-down|box`,
//!   `choose <item> from <name>`, `choose <item> from the context menu of <name>`, and
//!   `right-click <name> and choose <item>`, and
//!   `open the <name> menu and choose|select|pick <item>`
//!
//! Window controls match as elsewhere in the grammar (exactly first, then by whole
//! words when unambiguous). A menu item is not on screen until its menu opens, so its
//! name is kept in the user's words and must later equal an item's name exactly
//! (`actions::gesture::menu_item`).

use super::{MatchMode, Targets, find_matches, named_impact, splits, strip_prefix_ci, unquote};
use crate::{
    actions::gesture::{Click, Gesture, MenuSource, slide_value},
    safety::contract::Impact,
    uia::contract::{Element, Role, Snapshot, TreeQuality},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GestureProposal {
    pub gesture: Gesture,
    /// A hint from the names involved. Dispatch assesses each touched control again,
    /// as a click, through `actions::gesture::run`.
    pub impact: Impact,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GestureResolution {
    Gesture(GestureProposal),
    /// Not gesture or menu wording, or no control has the name.
    Unmatched,
    /// The names of the controls that matched equally well.
    Ambiguous(Vec<String>),
}

const CLICK_ROLES: &[Role] = &[
    Role::Button,
    Role::Other,
    Role::Checkbox,
    Role::Edit,
    Role::Document,
];
const OPENER_ROLES: &[Role] = &[Role::Other, Role::Button, Role::Edit];
const MENU_SUFFIXES: &[&str] = &[
    " menu",
    " drop-down",
    " dropdown",
    " drop down",
    " list",
    " combo box",
    " combobox",
    " box",
];
const CONTEXT_MENU: &[&str] = &[
    "the context menu of ",
    "the context menu for ",
    "the context menu on ",
    "context menu of ",
    "context menu for ",
    "context menu on ",
    "the right-click menu of ",
    "the right-click menu for ",
];
const CHOOSE_VERBS: &[&str] = &["choose", "select", "pick"];
/// "open the File menu and choose Save as" is one menu choice, as "choose Save as from
/// the File menu" is.
const CHOOSE_AFTER_OPEN: &[&str] = &[
    " and choose ",
    " and select ",
    " and pick ",
    " then choose ",
    " and then choose ",
];

/// The words gesture commands use beyond the main grammar's, for speech vocabularies.
pub const GESTURE_WORDS: &[&str] = &[
    "right", "left", "double", "click", "drag", "drop", "onto", "menu", "context", "from", "of",
    "pick", "choose", "list", "dropdown", "combo",
];

/// Resolve gesture and menu wording. Try this before `Grammar`: it matches only the
/// wording above, which the main grammar does not handle.
pub fn resolve_gesture(command: &str, snapshot: &Snapshot) -> GestureResolution {
    if snapshot.quality == TreeQuality::Unavailable {
        return GestureResolution::Unmatched;
    }
    let targets = Targets {
        snapshot,
        mode: MatchMode::Partial,
        window_title: None,
    };
    let command = super::trim_command(command).trim_end_matches(super::SENTENCE_END);
    let lower = command.to_ascii_lowercase();
    let after = |prefixes: &[&str]| {
        prefixes.iter().find_map(|prefix| {
            lower
                .starts_with(prefix)
                .then(|| command[prefix.len()..].trim())
                .filter(|rest| !rest.is_empty())
        })
    };

    if let Some(rest) = after(&["right-click ", "right click ", "rightclick "]) {
        let chosen = splits(
            rest,
            &[
                " and choose ",
                " and select ",
                " and pick ",
                " then choose ",
            ],
        )
        .into_iter()
        .map(|(target, item)| choose(targets, Opener::Context(target), item));
        return one_of(chosen.chain([click(targets, rest, Click::Right)]));
    }
    if let Some(rest) = after(&["double-click ", "double click ", "doubleclick "]) {
        return click(targets, rest, Click::Double);
    }
    if let Some(rest) = after(&["left-click ", "left click "]) {
        return click(targets, rest, Click::Left);
    }
    if let Some(rest) = after(&["drag and drop ", "drag & drop ", "drag "]) {
        return one_of(
            splits(rest, &[" to ", " onto ", " into ", " on ", " over "])
                .into_iter()
                .map(|(from, to)| drag(targets, from, to)),
        );
    }
    if let Some(rest) = after(&["open "]) {
        let chosen: Vec<_> = splits(rest, CHOOSE_AFTER_OPEN)
            .into_iter()
            .filter_map(|(menu, item)| {
                if let Some(target) = context_target(menu) {
                    Some(choose(targets, Opener::Context(target), item))
                } else {
                    menu_name(menu, true).map(|name| choose(targets, Opener::Named(name), item))
                }
            })
            .collect();
        if !chosen.is_empty() {
            return one_of(chosen);
        }
        if let Some(target) = context_target(rest) {
            return opener(targets, Opener::Context(target));
        }
        return match menu_name(rest, true) {
            Some(name) => opener(targets, Opener::Named(name)),
            None => GestureResolution::Unmatched,
        };
    }
    for verb in CHOOSE_VERBS {
        let Some(rest) = after(&[&format!("{verb} ")]) else {
            continue;
        };
        let mut readings = Vec::new();
        for (keyword, from) in [(" from ", true), (" in ", false), (" on ", false)] {
            for (item, menu) in splits(rest, &[keyword]) {
                readings.push(if let Some(target) = context_target(menu) {
                    choose(targets, Opener::Context(target), item)
                } else if let Some(name) = menu_name(menu, from) {
                    choose(targets, Opener::Named(name), item)
                } else if from {
                    choose(targets, Opener::Named(menu), item)
                } else {
                    GestureResolution::Unmatched
                });
            }
        }
        return one_of(readings);
    }
    GestureResolution::Unmatched
}

#[derive(Clone, Copy)]
enum Opener<'a> {
    Named(&'a str),
    Context(&'a str),
}

/// "the File menu" -> "File". None without a menu or list word. A bare "box" counts
/// only after "from" or "open", so "click OK in the Settings box" is not a menu.
fn menu_name(text: &str, allow_box: bool) -> Option<&str> {
    let text = text.trim().trim_end_matches(',').trim_end();
    let text = strip_prefix_ci(text, "the ").map_or(text, str::trim_start);
    MENU_SUFFIXES.iter().find_map(|suffix| {
        if *suffix == " box" && !allow_box {
            return None;
        }
        let split = text.len().checked_sub(suffix.len())?;
        let (head, tail) = (text.get(..split)?, text.get(split..)?);
        (tail.eq_ignore_ascii_case(suffix) && !head.trim().is_empty()).then(|| head.trim())
    })
}

fn context_target(text: &str) -> Option<&str> {
    let lower = text.trim().to_ascii_lowercase();
    CONTEXT_MENU.iter().find_map(|prefix| {
        lower
            .starts_with(prefix)
            .then(|| text.trim()[prefix.len()..].trim())
            .filter(|rest| !rest.is_empty())
    })
}

/// The item name in the user's words, without quotes. Wording such as "the Bold item"
/// is kept: the open menu decides what it names (`actions::gesture::menu_item`).
fn item_name(text: &str) -> &str {
    unquote(text.trim())
}

enum Found<'s> {
    One(&'s Element),
    Many(Vec<&'s Element>),
    None,
}

fn find<'s>(targets: Targets<'s>, name: &str, roles: &[Role]) -> Found<'s> {
    for mode in [MatchMode::Exact, MatchMode::Partial] {
        match find_matches(Targets { mode, ..targets }, name, roles) {
            Ok(element) => return Found::One(element),
            Err(matches) if !matches.is_empty() => return Found::Many(matches),
            Err(_) => {}
        }
    }
    Found::None
}

fn ambiguous(elements: &[&Element]) -> GestureResolution {
    let mut names: Vec<String> = Vec::new();
    for element in elements {
        let name = element.name.trim();
        if !name.is_empty() && !names.iter().any(|known| super::same_name(known, name)) {
            names.push(name.to_owned());
        }
    }
    GestureResolution::Ambiguous(names)
}

fn proposal(gesture: Gesture, names: &[&str]) -> GestureResolution {
    GestureResolution::Gesture(GestureProposal {
        gesture,
        impact: gravest(names),
    })
}

fn gravest(names: &[&str]) -> Impact {
    names
        .iter()
        .map(|name| named_impact(name))
        .fold(Impact::Routine, gravest_of)
}

fn gravest_of(a: Impact, b: Impact) -> Impact {
    const ORDER: [Impact; 6] = [
        Impact::AdminOrUac,
        Impact::Install,
        Impact::Pay,
        Impact::Delete,
        Impact::Send,
        Impact::Permissions,
    ];
    let rank = |impact| {
        ORDER
            .iter()
            .position(|&grave| grave == impact)
            .unwrap_or(ORDER.len())
    };
    if rank(b) < rank(a) { b } else { a }
}

fn click(targets: Targets, name: &str, click: Click) -> GestureResolution {
    match find(targets, name, CLICK_ROLES) {
        Found::One(element) => proposal(
            Gesture::Click {
                target: element.reference,
                click,
            },
            &[&element.name],
        ),
        Found::Many(elements) => ambiguous(&elements),
        Found::None => GestureResolution::Unmatched,
    }
}

fn drag(targets: Targets, from: &str, to: &str) -> GestureResolution {
    // A number is a value: a slider is set through RangeValue, and only a control
    // without it is dropped onto the control named exactly that number. "slider" is the
    // user's word only when no control has the name with it.
    let to_value = to.trim();
    if slide_value(to_value).is_some() {
        let named = from.trim();
        let without_slider = named
            .len()
            .checked_sub(" slider".len())
            .filter(|&at| named.is_char_boundary(at) && named[at..].eq_ignore_ascii_case(" slider"))
            .map(|at| &named[..at]);
        let found = match (find(targets, named, CLICK_ROLES), without_slider) {
            (Found::None, Some(name)) => find(targets, name, CLICK_ROLES),
            (found, _) => found,
        };
        let Found::One(slider) = found else {
            return match found {
                Found::Many(elements) => ambiguous(&elements),
                _ => GestureResolution::Unmatched,
            };
        };
        let onto: Vec<&Element> = targets
            .snapshot
            .elements
            .iter()
            .filter(|element| {
                element.reference != slider.reference && super::same_name(&element.name, to_value)
            })
            .collect();
        if onto.len() > 1 {
            return ambiguous(&onto);
        }
        return proposal(
            Gesture::Slide {
                target: slider.reference,
                to: to_value.to_owned(),
                onto: onto.first().map(|element| element.reference),
            },
            &[&slider.name],
        );
    }
    match (
        find(targets, from, CLICK_ROLES),
        find(targets, to, CLICK_ROLES),
    ) {
        (Found::One(from), Found::One(to)) if from.reference != to.reference => proposal(
            Gesture::Drag {
                from: from.reference,
                to: to.reference,
            },
            &[&from.name, &to.name],
        ),
        (Found::Many(elements), _) | (_, Found::Many(elements)) => ambiguous(&elements),
        _ => GestureResolution::Unmatched,
    }
}

fn opener(targets: Targets, opener: Opener) -> GestureResolution {
    let (name, roles, source): (_, _, fn(_) -> _) = match opener {
        Opener::Named(name) => (name, OPENER_ROLES, MenuSource::Opener),
        Opener::Context(name) => (name, CLICK_ROLES, MenuSource::ContextOf),
    };
    match find(targets, name, roles) {
        Found::One(element) => proposal(
            Gesture::OpenMenu(source(element.reference)),
            &[&element.name],
        ),
        Found::Many(elements) => ambiguous(&elements),
        Found::None => GestureResolution::Unmatched,
    }
}

fn choose(targets: Targets, menu: Opener, item: &str) -> GestureResolution {
    let item = item_name(item);
    if item.is_empty() {
        return GestureResolution::Unmatched;
    }
    match opener(targets, menu) {
        GestureResolution::Gesture(GestureProposal {
            gesture: Gesture::OpenMenu(source),
            impact,
        }) => GestureResolution::Gesture(GestureProposal {
            gesture: Gesture::Choose {
                menu: source,
                item: item.to_owned(),
            },
            impact: gravest_of(impact, named_impact(item)),
        }),
        other => other,
    }
}

/// The one gesture among the readings of a command; distinct gestures are ambiguous.
fn one_of(readings: impl IntoIterator<Item = GestureResolution>) -> GestureResolution {
    let mut found = GestureResolution::Unmatched;
    for reading in readings {
        found = match (found, reading) {
            (found, GestureResolution::Unmatched) => found,
            (GestureResolution::Unmatched, reading) => reading,
            (GestureResolution::Gesture(a), GestureResolution::Gesture(b)) if a == b => {
                GestureResolution::Gesture(a)
            }
            (GestureResolution::Ambiguous(mut names), GestureResolution::Ambiguous(more)) => {
                for name in more {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                GestureResolution::Ambiguous(names)
            }
            (GestureResolution::Ambiguous(names), _) | (_, GestureResolution::Ambiguous(names)) => {
                GestureResolution::Ambiguous(names)
            }
            (GestureResolution::Gesture(_), GestureResolution::Gesture(_)) => {
                GestureResolution::Ambiguous(Vec::new())
            }
        };
    }
    found
}
