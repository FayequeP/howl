//! Guide mode: "where is X" and "show me where X is" find a control and say where it
//! is without acting on it. Parsing and locating are read-only. The one action here,
//! opening a menu the user asked to open, is handed to the instruction loop.

use super::{
    MatchMode, SENTENCE_END, Targets, contains_words, exact_matches, find_matches, impact_for,
    normalize_name, same_name,
    speech::{clean_start, trim_politeness},
    strip_prefix_ci, strip_target, target_words, unquote,
};
use crate::{
    actions::contract::{Action, Operation},
    safety::contract::Proposal,
    uia::contract::{Element, Role, Snapshot, TreeQuality},
};

/// Words guide phrasing adds to the command vocabulary.
pub(super) const GUIDE_WORDS: &[&str] = &[
    "where", "is", "are", "show", "find", "point", "at", "i", "do", "it", "that", "menu",
    "located", "yes",
];

const PREFIXES: &[&str] = &[
    "show me where ",
    "where can i find ",
    "where do i find ",
    "where is ",
    "where's ",
    "where are ",
    "point me to ",
    "point to ",
    "point at ",
];

const OPEN_SUFFIXES: &[&str] = &[
    " and open it",
    " then open it",
    " and open the menu",
    " and open that menu",
    " open it",
];

const OPEN_REPLIES: &[&str] = &[
    "open it",
    "open that",
    "open the menu",
    "open that menu",
    "yes open it",
    "ok open it",
    "okay open it",
];

/// Where common commands live in a standard Windows menu bar. Menu items are not in
/// the accessibility tree until their menu opens, so this is how a closed item is found.
const STANDARD_MENUS: &[(&str, &[&str])] = &[
    (
        "file",
        &[
            "new",
            "new tab",
            "new window",
            "open",
            "open recent",
            "save",
            "save as",
            "save all",
            "page setup",
            "print",
            "print preview",
            "export",
            "close tab",
            "close window",
            "exit",
        ],
    ),
    (
        "edit",
        &[
            "undo",
            "redo",
            "cut",
            "copy",
            "paste",
            "find",
            "find next",
            "find previous",
            "replace",
            "go to",
            "select all",
            "time/date",
        ],
    ),
    (
        "view",
        &[
            "zoom",
            "zoom in",
            "zoom out",
            "restore default zoom",
            "status bar",
            "word wrap",
            "full screen",
        ],
    ),
    ("format", &["font"]),
    ("tools", &["options"]),
    (
        "help",
        &["about", "view help", "help topics", "send feedback"],
    ),
];

const ALL_ROLES: &[Role] = &[
    Role::Button,
    Role::Other,
    Role::Checkbox,
    Role::Edit,
    Role::Document,
];
const NAME_LIMIT: usize = 32;
const MAX_SUGGESTIONS: usize = 3;

/// A guide-mode instruction: point at a control and do nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuideRequest {
    /// The control the user is looking for, as they said it.
    pub target: String,
    /// The user also asked to open the menu the control is in.
    pub open_menu: bool,
}

/// Parse guide phrasing: "where is X", "where's X", "show me where X is",
/// "where can I find X", "point to X", optionally followed by "and open it".
pub fn parse(command: &str) -> Option<GuideRequest> {
    let text = clean_start(trim_politeness(command.trim()))
        .trim()
        .trim_end_matches(SENTENCE_END)
        .trim();
    let (mut text, open_menu) = match OPEN_SUFFIXES
        .iter()
        .find_map(|suffix| strip_suffix_ci(text, suffix))
    {
        Some(head) => (head.trim_end_matches([',', '.', '?', '!', ' ']), true),
        None => (text, false),
    };
    text = PREFIXES
        .iter()
        .find_map(|prefix| strip_prefix_ci(text, prefix))?
        .trim();
    for suffix in [" located", " is", " are"] {
        if let Some(head) = strip_suffix_ci(text, suffix) {
            text = head.trim_end();
        }
    }
    let target = text.trim_end_matches(SENTENCE_END).trim();
    (!target.is_empty()).then(|| GuideRequest {
        target: target.to_string(),
        open_menu,
    })
}

/// The user's follow-up to a guide answer asking to open the menu it named.
pub fn is_open_reply(reply: &str) -> bool {
    let reply = normalize_name(clean_start(trim_politeness(reply.trim())));
    let reply = reply.replace(',', "");
    OPEN_REPLIES.contains(&reply.as_str())
}

/// Where the requested control is in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Located<'s> {
    /// The control is in the window.
    Here(&'s Element),
    /// The control is in a closed menu; `menu` is the menu's opener.
    InMenu { menu: &'s Element },
    /// More than one control matched.
    Several(Vec<&'s Element>),
    /// Nothing matched. Holds the closest names, best first.
    Missing(Vec<String>),
    /// The window's controls could not be read.
    Unreadable,
}

/// Find `target` in `snapshot` the way the command grammar finds a click target.
/// `opens_menu` tells whether a control really opens a menu; only such a control is
/// named as the menu that holds a closed item.
pub fn locate<'s>(
    target: &str,
    snapshot: &'s Snapshot,
    mut opens_menu: impl FnMut(&Element) -> bool,
) -> Located<'s> {
    if snapshot.quality == TreeQuality::Unavailable {
        return Located::Unreadable;
    }
    let phrase = normalize_name(&wanted(target));
    match exact_matches(snapshot, &phrase, ALL_ROLES) {
        Ok(element) => return Located::Here(element),
        Err(matches) if !matches.is_empty() => return Located::Several(matches),
        Err(_) => {}
    }
    if let Some(found) = in_standard_menu(&phrase, snapshot, &mut opens_menu) {
        return found;
    }
    // A menu command such as "close tab" never points at a control that names only
    // part of it, such as a window's Close button.
    let catalog = menu_of(&phrase).is_some();
    let names_it = |element: &Element| !catalog || names_all_of(&element.name, &phrase);
    let targets = Targets {
        snapshot,
        mode: MatchMode::Partial,
        window_title: None,
    };
    let matches = match find_matches(targets, target, ALL_ROLES) {
        Ok(element) => vec![element],
        Err(matches) => matches,
    };
    let mut matches: Vec<_> = matches
        .into_iter()
        .filter(|element| names_it(element))
        .collect();
    if matches.is_empty() && catalog {
        // The best partial match named only part of it; a control that names all of it,
        // such as "Close tab (Ctrl+W)", is still the one.
        matches = snapshot.elements.iter().filter(|e| names_it(e)).collect();
    }
    match matches.as_slice() {
        [] => {}
        [element] => return Located::Here(element),
        _ => return Located::Several(matches),
    }
    if catalog {
        return Located::Missing(suggestions(target, snapshot));
    }
    let stripped = bare_item(target);
    if let Some(found) = in_standard_menu(&stripped, snapshot, &mut opens_menu) {
        return found;
    }
    Located::Missing(suggestions(target, snapshot))
}

/// The candidates a reply to "Say which one." names: an exact name first, then the
/// ones whose name contains the reply's words.
pub fn pick<'s>(reply: &str, candidates: &[&'s Element]) -> Vec<&'s Element> {
    let reply = normalize_name(&wanted(reply));
    let exact: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|element| normalize_name(&element.name) == reply)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    let needle = target_words(&reply);
    candidates
        .iter()
        .copied()
        .filter(|element| {
            let name = normalize_name(&element.name);
            contains_words(&target_words(&name), &needle)
        })
        .collect()
}

/// The answer shown on the label, for what `locate` found.
pub fn message(target: &str, located: &Located<'_>) -> String {
    let wanted = brief(&wanted(target));
    match located {
        Located::Here(element) => format!("Here is \"{}\".", shown(element, &wanted)),
        Located::InMenu { menu } => {
            let menu = brief(menu.name.trim()).replace('&', "");
            format!("\"{wanted}\" is usually in the {menu} menu. Say \"open it\" to open {menu}.")
        }
        Located::Several(elements) => {
            let names = distinct(elements.iter().map(|element| element.name.trim()));
            match names.as_slice() {
                [a, b, ..] => format!(
                    "More than one \"{wanted}\" here, such as \"{a}\" and \"{b}\". Say which one."
                ),
                _ => format!("More than one \"{wanted}\" here. Say which one."),
            }
        }
        Located::Missing(names) => match names.as_slice() {
            [] => format!("No \"{wanted}\" in this window."),
            [a] => format!("No \"{wanted}\" here. Closest: \"{a}\"."),
            [a, b] => format!("No \"{wanted}\" here. Closest: \"{a}\", \"{b}\"."),
            [a, b, c, ..] => format!("No \"{wanted}\" here. Closest: \"{a}\", \"{b}\", \"{c}\"."),
        },
        Located::Unreadable => {
            format!("Can't read this window's controls, so I can't find \"{wanted}\".")
        }
    }
}

/// The note shown beside each control on the way to the requested one, step by step:
/// the control itself, or the menu to open and then the item in it. Empty when no one
/// control was found.
pub fn step_notes(target: &str, located: &Located<'_>) -> Vec<String> {
    let wanted = brief(&wanted(target));
    match located {
        Located::Here(element) => vec![format!("\"{}\" is here", shown(element, &wanted))],
        Located::InMenu { menu } => menu_step_notes(&menu.name, target),
        Located::Several(_) | Located::Missing(_) | Located::Unreadable => Vec::new(),
    }
}

/// The notes for opening the menu named `menu`, then choosing `target` in it.
pub fn menu_step_notes(menu: &str, target: &str) -> Vec<String> {
    vec![
        format!("Open {}", brief(menu.trim()).replace('&', "")),
        format!("Choose \"{}\"", brief(&wanted(target))),
    ]
}

/// The answer for a control that is in the window but has no visible area on screen.
pub fn not_visible_message(element: &Element) -> String {
    format!(
        "\"{}\" is in this window but not visible. Scroll or resize the window to find it.",
        brief(element.name.trim()).replace('&', "")
    )
}

/// The item named `target` among `items`, the controls a menu showed when it opened:
/// the one whose name, without a shortcut such as "\tCtrl+S" or " (Ctrl+W)", is the
/// target as said, else, unless the target as said is itself a menu command such as
/// "Close tab", the target as [`locate`] matched it to a menu ("the Save as option" is
/// "Save as"). `None` when the menu lists no such item, or more than one.
pub fn find_in_menu<'s>(target: &str, items: &[&'s Element]) -> Option<&'s Element> {
    let named = |phrase: &str| -> Vec<&'s Element> {
        items
            .iter()
            .copied()
            .filter(|item| normalize_name(without_shortcut(&item.name)) == phrase)
            .collect()
    };
    let phrase = normalize_name(&wanted(target));
    let found = match named(&phrase).as_slice() {
        [] if menu_of(&phrase).is_none() => named(&bare_item(target)),
        found => found.to_vec(),
    };
    match found.as_slice() {
        [one] => Some(one),
        _ => None,
    }
}

/// The item `target` names without a leading "the" or a trailing "option", "button",
/// "item" or the like, as [`locate`] looks it up in a standard menu.
fn bare_item(target: &str) -> String {
    let stripped = normalize_name(strip_target(target));
    strip_suffix_ci(&stripped, " option")
        .unwrap_or(&stripped)
        .to_string()
}

/// A menu item's name without the shortcut after a tab or in final brackets.
pub(crate) fn without_shortcut(name: &str) -> &str {
    let name = name.split('\t').next().unwrap_or(name).trim_end();
    match name
        .strip_suffix(')')
        .and_then(|head| head.rsplit_once(" ("))
    {
        Some((label, keys)) if is_shortcut(keys) => label,
        _ => name,
    }
}

/// Whether `keys` names a key or chord, such as "Ctrl+Shift+S", "F5" or "Del".
fn is_shortcut(keys: &str) -> bool {
    let function_key = keys
        .strip_prefix('F')
        .is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()));
    keys.contains('+') || function_key || matches!(keys, "Del" | "Delete" | "Esc" | "Enter")
}

/// The click that opens `menu`, the opener a guide answer outlined. It goes through the
/// instruction loop's safety check like any other click.
pub fn open_menu_proposal(menu: &Element) -> Proposal {
    Proposal {
        impact: impact_for(&menu.name, &Operation::Invoke),
        action: Action {
            target: menu.reference,
            operation: Operation::Invoke,
        },
    }
}

/// The target as the user said it, without quotes or a leading "the".
fn wanted(target: &str) -> String {
    let target = unquote(target.trim().trim_end_matches(SENTENCE_END)).trim();
    strip_prefix_ci(target, "the ")
        .unwrap_or(target)
        .trim()
        .to_string()
}

fn shown(element: &Element, wanted: &str) -> String {
    match element.name.trim() {
        "" => wanted.to_string(),
        name => brief(name),
    }
}

/// Whether `name` holds the words of `phrase` together and in order, as "Close tab
/// (Ctrl+W)" holds "close tab" and "Close tabs to the right" does not.
fn names_all_of(name: &str, phrase: &str) -> bool {
    let name = normalize_name(name);
    let words = target_words(&name);
    let wanted = target_words(phrase);
    !wanted.is_empty()
        && words
            .windows(wanted.len())
            .any(|run| run == wanted.as_slice())
}

/// The standard menu that usually holds `item`.
fn menu_of(item: &str) -> Option<&'static str> {
    STANDARD_MENUS
        .iter()
        .find(|(_, items)| items.contains(&item))
        .map(|(menu, _)| *menu)
}

fn in_standard_menu<'s>(
    item: &str,
    snapshot: &'s Snapshot,
    opens_menu: &mut impl FnMut(&Element) -> bool,
) -> Option<Located<'s>> {
    let menu = menu_of(item)?;
    let openers: Vec<_> = snapshot
        .elements
        .iter()
        .filter(|element| normalize_name(&element.name) == *menu && opens_menu(element))
        .collect();
    match openers.as_slice() {
        [] => None,
        [menu] => Some(Located::InMenu { menu }),
        _ => Some(Located::Several(openers)),
    }
}

/// Names in the snapshot that look like `target`: sharing a word, or a near spelling.
fn suggestions(target: &str, snapshot: &Snapshot) -> Vec<String> {
    let wanted = normalize_name(strip_target(target));
    let wanted_words = target_words(&wanted);
    if wanted_words.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, usize, &str)> = snapshot
        .elements
        .iter()
        .filter_map(|element| {
            let display = element.name.trim();
            let name = normalize_name(display);
            if name.is_empty() {
                return None;
            }
            let words = target_words(&name);
            let shared = wanted_words
                .iter()
                .filter(|word| words.iter().any(|other| close_word(word, other)))
                .count();
            let distance = edit_distance(&wanted, &name);
            let near = distance <= (wanted.chars().count() / 3).max(1);
            (shared > 0 || near).then_some((shared, distance, display))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut names = distinct(scored.into_iter().map(|(_, _, name)| name));
    names.truncate(MAX_SUGGESTIONS);
    names
}

fn distinct<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if !name.is_empty() && !out.iter().any(|seen| same_name(seen, name)) {
            out.push(brief(name));
        }
    }
    out
}

fn close_word(a: &str, b: &str) -> bool {
    a == b || (a.chars().count() >= 4 && b.chars().count() >= 4 && edit_distance(a, b) <= 1)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != *cb));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

fn brief(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() > NAME_LIMIT {
        let head: String = text.chars().take(NAME_LIMIT - 1).collect();
        format!("{}…", head.trim_end())
    } else {
        text.to_string()
    }
}

fn strip_suffix_ci<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let split = text.len().checked_sub(suffix.len())?;
    let (head, tail) = (text.get(..split)?, text.get(split..)?);
    (tail.eq_ignore_ascii_case(suffix) && !head.trim().is_empty()).then_some(head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::contract::ElementRef;

    fn snapshot(items: &[(u64, Role, &str)]) -> Snapshot {
        Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: items
                .iter()
                .map(|&(id, role, name)| Element {
                    reference: ElementRef { snapshot: 1, id },
                    role,
                    name: name.into(),
                })
                .collect(),
        }
    }

    /// A menu bar's items open menus; nothing else in these fixtures does.
    fn menu_bar(element: &Element) -> bool {
        element.role == Role::Other
            && matches!(
                element.name.as_str(),
                "File" | "Edit" | "View" | "Format" | "Help"
            )
    }

    fn notepad() -> Snapshot {
        snapshot(&[
            (1, Role::Other, "File"),
            (2, Role::Other, "Edit"),
            (3, Role::Other, "View"),
            (4, Role::Edit, "Text editor"),
            (5, Role::Button, "Settings"),
            (6, Role::Button, "Save draft"),
        ])
    }

    fn request(target: &str, open_menu: bool) -> Option<GuideRequest> {
        Some(GuideRequest {
            target: target.into(),
            open_menu,
        })
    }

    #[test]
    fn guide_phrasing_parses_and_other_commands_do_not() {
        assert_eq!(parse("where is Save as"), request("Save as", false));
        assert_eq!(
            parse("Where's the Settings button?"),
            request("the Settings button", false)
        );
        assert_eq!(parse("show me where Save as is"), request("Save as", false));
        assert_eq!(
            parse("Show me where the font option is."),
            request("the font option", false)
        );
        assert_eq!(parse("where can I find Print"), request("Print", false));
        assert_eq!(
            parse("hey howl, where is Save as please"),
            request("Save as", false)
        );
        assert_eq!(
            parse("can you show me where Save as is"),
            request("Save as", false)
        );
        assert_eq!(parse("point to Settings"), request("Settings", false));
        assert_eq!(
            parse("where is Save as and open it"),
            request("Save as", true)
        );
        assert_eq!(
            parse("where is Save as? Open it."),
            request("Save as", true)
        );
        assert_eq!(parse("where is Paste located"), request("Paste", false));
        for other in [
            "click Save",
            "open Settings",
            "type where is it in Search",
            "where is",
            "show me where",
            "save",
        ] {
            assert_eq!(parse(other), None, "{other}");
        }
    }

    #[test]
    fn speech_vocabulary_includes_guide_words() {
        let words = crate::commands::vocabulary(&notepad());
        for word in ["where", "show", "find", "open", "it"] {
            assert!(words.iter().any(|known| known == word), "{word}");
        }
    }

    #[test]
    fn open_replies_are_recognized() {
        for reply in [
            "open it",
            "Open it.",
            "yes, open it",
            "please open the menu",
        ] {
            assert!(is_open_reply(reply), "{reply}");
        }
        for reply in ["open Settings", "click it", "no"] {
            assert!(!is_open_reply(reply), "{reply}");
        }
    }

    #[test]
    fn a_visible_control_is_found_by_its_name_or_part_of_it() {
        let snapshot = notepad();
        assert_eq!(
            locate("the Settings button", &snapshot, menu_bar),
            Located::Here(&snapshot.elements[4])
        );
        assert_eq!(
            locate("draft", &snapshot, menu_bar),
            Located::Here(&snapshot.elements[5])
        );
        assert_eq!(
            message("Settings", &locate("Settings", &snapshot, menu_bar)),
            "Here is \"Settings\"."
        );
    }

    #[test]
    fn a_standard_menu_item_points_at_its_menu_when_the_menu_is_closed() {
        let snapshot = notepad();
        let located = locate("Save as", &snapshot, menu_bar);
        assert_eq!(
            located,
            Located::InMenu {
                menu: &snapshot.elements[0]
            }
        );
        assert_eq!(
            message("Save as", &located),
            "\"Save as\" is usually in the File menu. Say \"open it\" to open File."
        );
        assert_eq!(
            locate("the font option", &snapshot, menu_bar),
            Located::Missing(Vec::new()),
            "no Format menu here, so no menu hint"
        );
        assert_eq!(
            locate("Zoom in", &snapshot, menu_bar),
            Located::InMenu {
                menu: &snapshot.elements[2]
            }
        );
    }

    #[test]
    fn only_a_real_menu_opener_is_named_as_the_menu() {
        let snapshot = snapshot(&[
            (1, Role::Button, "Edit"),
            (2, Role::Other, "Help"),
            (3, Role::Button, "Settings"),
        ]);
        let located = locate("Copy", &snapshot, |_| false);
        assert_eq!(located, Located::Missing(Vec::new()));
        assert_eq!(message("Copy", &located), "No \"Copy\" in this window.");
        assert_eq!(
            locate("About", &snapshot, |_| false),
            Located::Missing(Vec::new())
        );
        assert_eq!(
            locate("Copy", &snapshot, |element| element.reference.id == 1),
            Located::InMenu {
                menu: &snapshot.elements[0]
            }
        );
    }

    #[test]
    fn catalog_phrases_match_as_whole_phrases_before_their_words() {
        let snapshot = snapshot(&[
            (1, Role::Other, "File"),
            (2, Role::Button, "Close"),
            (3, Role::Button, "New"),
        ]);
        let located = locate("close tab", &snapshot, menu_bar);
        assert_eq!(
            located,
            Located::InMenu {
                menu: &snapshot.elements[0]
            }
        );
        assert_eq!(
            message("new tab", &locate("new tab", &snapshot, menu_bar)),
            "\"new tab\" is usually in the File menu. Say \"open it\" to open File."
        );
        assert_eq!(
            locate("close", &snapshot, menu_bar),
            Located::Here(&snapshot.elements[1])
        );
    }

    #[test]
    fn two_real_menus_of_one_name_are_several() {
        let snapshot = snapshot(&[(1, Role::Other, "File"), (2, Role::Other, "File")]);
        assert!(matches!(
            locate("Save as", &snapshot, menu_bar),
            Located::Several(ref found) if found.len() == 2
        ));
    }

    #[test]
    fn a_reply_picks_among_the_several_candidates() {
        let snapshot = snapshot(&[
            (1, Role::Button, "Save draft"),
            (2, Role::Button, "Save copy"),
        ]);
        let candidates: Vec<_> = snapshot.elements.iter().collect();
        assert_eq!(pick("Save copy", &candidates), [&snapshot.elements[1]]);
        assert_eq!(pick("the draft", &candidates), [&snapshot.elements[0]]);
        assert_eq!(pick("save", &candidates).len(), 2);
        assert!(pick("Search history", &candidates).is_empty());
    }

    #[test]
    fn an_open_menu_item_is_found_directly() {
        let snapshot = snapshot(&[
            (1, Role::Other, "File"),
            (2, Role::Other, "Save as"),
            (3, Role::Other, "Save"),
        ]);
        assert_eq!(
            locate("Save as", &snapshot, menu_bar),
            Located::Here(&snapshot.elements[1])
        );
    }

    #[test]
    fn no_match_says_so_and_suggests_the_closest_names() {
        let snapshot = notepad();
        let located = locate("Setings", &snapshot, menu_bar);
        assert_eq!(located, Located::Missing(vec!["Settings".into()]));
        assert_eq!(
            message("Setings", &located),
            "No \"Setings\" here. Closest: \"Settings\"."
        );
        assert_eq!(
            locate("save copy", &snapshot, menu_bar),
            Located::Missing(vec!["Save draft".into()])
        );
        let located = locate("Bluetooth", &snapshot, menu_bar);
        assert_eq!(located, Located::Missing(Vec::new()));
        assert_eq!(
            message("Bluetooth", &located),
            "No \"Bluetooth\" in this window."
        );
    }

    #[test]
    fn several_matches_ask_which_one() {
        let snapshot = snapshot(&[
            (1, Role::Button, "Save draft"),
            (2, Role::Button, "Save copy"),
        ]);
        let located = locate("save", &snapshot, menu_bar);
        assert!(matches!(located, Located::Several(ref found) if found.len() == 2));
        assert_eq!(
            message("save", &located),
            "More than one \"save\" here, such as \"Save draft\" and \"Save copy\". Say which one."
        );
    }

    #[test]
    fn an_unreadable_window_is_reported() {
        let snapshot = Snapshot {
            version: 0,
            quality: TreeQuality::Unavailable,
            elements: Vec::new(),
        };
        assert_eq!(locate("Save", &snapshot, menu_bar), Located::Unreadable);
    }

    #[test]
    fn a_long_name_is_shortened_on_the_label() {
        let snapshot = snapshot(&[(
            1,
            Role::Button,
            "Export the quarterly report to the shared finance folder",
        )]);
        let text = message(
            "quarterly report",
            &locate("quarterly report", &snapshot, menu_bar),
        );
        assert_eq!(text, "Here is \"Export the quarterly report to…\".");
    }

    #[test]
    fn step_notes_name_the_control_or_the_menu_then_its_item() {
        let window = notepad();
        let here = locate("the settings button", &window, menu_bar);
        assert_eq!(
            step_notes("the settings button", &here),
            ["\"Settings\" is here"]
        );
        let in_menu = locate("Save as", &window, menu_bar);
        assert_eq!(
            step_notes("Save as", &in_menu),
            ["Open File", "Choose \"Save as\""]
        );
        let missing = locate("Frobnicate", &window, menu_bar);
        assert!(step_notes("Frobnicate", &missing).is_empty(), "{missing:?}");
    }

    #[test]
    fn an_opened_menu_item_is_found_by_its_name_without_the_shortcut() {
        let menu = snapshot(&[
            (10, Role::Other, "Save\tCtrl+S"),
            (11, Role::Other, "Save as\tCtrl+Shift+S"),
            (12, Role::Other, "Save all"),
            (13, Role::Other, "Close tab (Ctrl+W)"),
            (14, Role::Other, "Find (F3)"),
            (15, Role::Other, "Print..."),
        ]);
        let items: Vec<&Element> = menu.elements.iter().collect();
        let found = |target| find_in_menu(target, &items).map(|item| item.reference.id);
        assert_eq!(found("Save"), Some(10));
        assert_eq!(found("Save as"), Some(11));
        assert_eq!(found("Save all"), Some(12));
        assert_eq!(found("close tab"), Some(13));
        assert_eq!(found("Find"), Some(14));
        assert_eq!(found("Print"), Some(15));
        assert_eq!(found("Save as PDF"), None);
        assert_eq!(found("Close"), None, "never a longer name");
        assert_eq!(found("the Save as option"), Some(11));
        assert_eq!(found("Save all item"), Some(12));
    }
}
