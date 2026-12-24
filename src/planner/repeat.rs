//! What Howl already sent to the app for the user, so that one request for a click or key
//! press is not carried out twice while nothing shows what the first one led to.

use super::{
    action::{ActId, Action, ControlId, Op, Point, Pointer},
    boundary::Snapshot,
};
use crate::commands;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

/// How far apart, in pixels of the screenshot, two uses of the pointer may be and still
/// be the same one.
const SAME_POINT: u32 = 16;

/// What an action would set off again if it were sent again.
#[derive(Clone, PartialEq, Eq)]
enum Target {
    /// A control. A button does the same whichever way it is pressed; any other control
    /// may open on a double-click what a click only selects.
    Control {
        id: ControlId,
        role: String,
        name: String,
        double: bool,
    },
    /// Keys, and the control they reach unless they are a shortcut of the window.
    Keys {
        keys: String,
        focus: Option<ControlId>,
    },
    Point {
        at: Point,
        pointer: Pointer,
    },
}

/// One action handed to the executor, and what the app held then.
struct Sent {
    act: ActId,
    target: Target,
    window: Option<u64>,
    /// The changes Howl had confirmed in that window by then, as in
    /// [`Deliveries::content`].
    content: HashMap<String, u64>,
    /// How many instructions the user had given.
    instructions: usize,
    screen: u64,
}

/// A window, by its handle or, where it has none, its title.
type Place = (Option<u64>, String);

/// The clicks and key presses sent for a task.
#[derive(Default)]
pub struct Deliveries {
    sent: Vec<Sent>,
    /// The latest change Howl confirmed to each field, checkbox and choice of each window,
    /// by the control's name, as a hash. The same action on other content is another
    /// action, but what another window holds says nothing about this one.
    content: HashMap<Place, HashMap<String, u64>>,
    /// The window each dialog an action opened belongs to: what is edited in the dialog
    /// is that window's content.
    dialogs: HashMap<Place, Place>,
    /// The window whose dialog the next screen shows.
    opened_from: Option<Place>,
}

impl Deliveries {
    /// The screen was read.
    pub fn saw(&mut self, now: &Snapshot) {
        if let Some(from) = self.opened_from.take()
            && from != place(now)
        {
            self.dialogs.insert(place(now), from);
        }
    }

    /// An action on the screen `before` shows opened a dialog.
    pub fn opened(&mut self, before: &Snapshot) {
        self.opened_from = Some(self.home(before));
    }

    /// `action` was handed to the executor on the screen `before` shows, after the user
    /// had given this many `instructions`.
    pub fn sent(&mut self, action: &Action, before: &Snapshot, instructions: usize) {
        if let Some(target) = target(&action.op, before) {
            self.sent.push(Sent {
                act: action.id,
                target,
                window: before.window_id,
                content: self.content_of(before),
                instructions,
                screen: screen(before),
            });
        }
    }

    /// Whether an action of the task opened the window on screen as a dialog.
    pub fn in_dialog(&self, now: &Snapshot) -> bool {
        self.dialogs.contains_key(&place(now))
    }

    fn home(&self, now: &Snapshot) -> Place {
        let place = place(now);
        self.dialogs.get(&place).cloned().unwrap_or(place)
    }

    fn content_of(&self, now: &Snapshot) -> HashMap<String, u64> {
        self.content
            .get(&self.home(now))
            .cloned()
            .unwrap_or_default()
    }

    /// `action` was confirmed by its own result, `seen`.
    pub fn changed(&mut self, action: &Action, seen: &str, before: &Snapshot) {
        let home = self.home(before);
        let content = self.content.entry(home).or_default();
        let to = match &action.op {
            Op::Type { text, .. } => text,
            Op::Select { option, .. } => option,
            Op::Toggle { .. } => seen,
            Op::Drag { .. } => {
                content.insert(action.op.signature(), 0);
                return;
            }
            _ => return,
        };
        let Some(row) = action.op.control().and_then(|id| before.control(id)) else {
            return;
        };
        let field = match row.name.trim() {
            "" => row.id.to_string(),
            name => format!("{} {name}", row.role),
        };
        content.insert(field, hash(to));
    }

    /// The latest action that `action` would do over again, on the screen `now` shows,
    /// more often than the user's `instructions` ask for. None when Howl changed something
    /// it works on since, or when it plainly goes one step further.
    pub fn repeats(
        &self,
        action: &Action,
        now: &Snapshot,
        instructions: &[String],
    ) -> Option<ActId> {
        let target = target(&action.op, now)?;
        let earlier: Vec<&Sent> = self
            .sent
            .iter()
            .filter(|sent| sent.window == now.window_id && target.is(&sent.target, now))
            .collect();
        let content = self.content_of(now);
        let last = earlier.iter().rfind(|sent| sent.content == content)?;
        if target.goes_further() && last.screen != screen(now) {
            return None;
        }
        // The latest instruction that asks for it is the request this action is for.
        let others: Vec<&str> = now.controls.iter().map(|row| row.name.as_str()).collect();
        let (given, wanted) = (1..=instructions.len())
            .rev()
            .find_map(|given| {
                Some((
                    given,
                    times_asked(target.words()?, &instructions[given - 1], &others)?,
                ))
            })
            .unwrap_or((0, 1));
        let since = earlier.iter().filter(|sent| sent.instructions >= given);
        (since.count() >= wanted).then_some(last.act)
    }
}

impl Target {
    /// Whether this is the target `earlier` was. A control the app made anew under the
    /// same name is; one of two such controls on screen together is not the other.
    fn is(&self, earlier: &Self, now: &Snapshot) -> bool {
        match (self, earlier) {
            (
                Self::Control {
                    id,
                    role,
                    name,
                    double,
                },
                Self::Control {
                    id: earlier_id,
                    role: earlier_role,
                    name: earlier_name,
                    double: earlier_double,
                },
            ) => {
                double == earlier_double
                    && (id == earlier_id
                        || role == earlier_role
                            && commands::same_name(name, earlier_name)
                            && now.control(*earlier_id).is_none())
            }
            (
                Self::Point { at, pointer },
                Self::Point {
                    at: earlier_at,
                    pointer: earlier_pointer,
                },
            ) => {
                let near = |a: &Point, b: &Point| {
                    a.x.abs_diff(b.x) <= SAME_POINT && a.y.abs_diff(b.y) <= SAME_POINT
                };
                near(at, earlier_at)
                    && match (pointer, earlier_pointer) {
                        (Pointer::Drag(to), Pointer::Drag(earlier_to)) => near(to, earlier_to),
                        (one, other) => one == other,
                    }
            }
            (one, other) => one == other,
        }
    }

    /// Whether doing it again goes one step further rather than doing the same thing
    /// twice, once the screen shows that the last one did.
    fn goes_further(&self) -> bool {
        const STEPS: [&str; 16] = [
            "next",
            "next page",
            "previous",
            "previous page",
            "back",
            "forward",
            "more",
            "show more",
            "load more",
            "increase",
            "decrease",
            "zoom in",
            "zoom out",
            "undo",
            "redo",
            "backspace",
        ];
        match self {
            Self::Control { name, .. } => {
                STEPS.iter().any(|step| commands::same_name(name, step))
                    || matches!(name.trim(), "+" | "-")
                    || number(&name.to_lowercase()).is_some_and(|digit| digit < 10)
            }
            Self::Keys { keys, .. } => {
                keys.chars().count() == 1
                    || matches!(keys.as_str(), "backspace" | "delete" | "ctrl+z" | "ctrl+y")
            }
            Self::Point { .. } => false,
        }
    }

    /// What the user would call it.
    fn words(&self) -> Option<&str> {
        match self {
            Self::Control { name, .. } => Some(name),
            Self::Keys { keys, .. } => Some(keys),
            Self::Point { .. } => None,
        }
    }
}

/// What sending `op` again would set off again, or None for one that shows its own result
/// or only moves the focus, the caret or the selection.
fn target(op: &Op, now: &Snapshot) -> Option<Target> {
    let control = |id, double| {
        let row = now.control(id)?;
        // A click there places the caret.
        (!matches!(row.role.as_str(), "edit" | "document")).then(|| Target::Control {
            id,
            role: row.role.clone(),
            name: row.name.clone(),
            double: double && row.role != "button",
        })
    };
    match op {
        Op::Click { control: id } => control(*id, false),
        Op::Double { control: id } => control(*id, true),
        Op::Press { control: id, keys } => {
            let keys = keys.to_lowercase();
            let focus = id.or(now.focus);
            let plain = keys.strip_prefix("shift+").unwrap_or(&keys);
            let plain = plain.strip_prefix("ctrl+").unwrap_or(plain);
            const MOVES: [&str; 10] = [
                "tab", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "esc",
            ];
            if MOVES.contains(&plain) || matches!(keys.as_str(), "ctrl+a" | "ctrl+c") {
                return None;
            }
            if matches!(keys.as_str(), "enter" | "space")
                && let Some(row) = focus.and_then(|id| now.control(id))
                && row.role == "button"
            {
                return control(row.id, false);
            }
            let shortcut = keys.contains('+');
            Some(Target::Keys {
                keys,
                focus: focus.filter(|_| !shortcut),
            })
        }
        Op::Point { at, pointer, .. } if op.only_seen_to_respond() => Some(Target::Point {
            at: *at,
            pointer: *pointer,
        }),
        _ => None,
    }
}

/// How often `instruction` asks for the control or keys called `name`, or None when it does
/// not ask for them. A button is asked for by its first word, as in "save it" for Save
/// event. `others` are the names on the screen.
///
/// Only a clause that is an order for `name` and nothing else counts: one with a word this
/// does not know may be about something else, so Howl asks the user instead.
fn times_asked(name: &str, instruction: &str, others: &[&str]) -> Option<usize> {
    let name = words(name);
    // What "save the copy" names when there is a Save copy too.
    let elsewhere: Vec<String> = others
        .iter()
        .map(|other| words(other))
        .filter(|other| other.first() == name.first())
        .flatten()
        .filter(|word| !name.contains(word))
        .collect();
    orders(instruction)
        .iter()
        .filter_map(|clause| times_ordered(clause, &name, &elsewhere))
        .max()
}

/// A part of an instruction.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Said {
    Word(String),
    /// Words in quotation marks: they name something and ask for nothing.
    Quoted(Vec<String>),
    /// A comma, a dash or a colon.
    Pause,
    /// The end of a sentence, and whether it was a question.
    End {
        asks: bool,
    },
}

impl Said {
    pub(super) fn is(&self, list: &[&str]) -> bool {
        matches!(self, Said::Word(word) if list.contains(&word.as_str()))
    }

    /// Whether it is what the user would call `name`, such as "save" for Save shift.
    fn names(&self, name: &[String]) -> bool {
        match self {
            Said::Word(word) => name.first() == Some(word),
            Said::Quoted(words) => {
                words.first() == name.first() && words.iter().all(|word| name.contains(word))
            }
            Said::Pause | Said::End { .. } => false,
        }
    }
}

/// Said before an order, and no part of it.
const POLITE: &[&str] = &[
    "please", "now", "also", "just", "ok", "okay", "yes", "can", "could", "would", "will", "you",
    "i", "i'd", "want", "need", "like", "to", "make", "sure", "finally", "first",
];
/// The polite words that say who does it: the user, unless "you" is among them.
const WHO: &[&str] = &[
    "can", "could", "would", "will", "i", "i'd", "want", "need", "like",
];
/// Verbs that work a control, with its name after them.
const WORKS: &[&str] = &[
    "click",
    "press",
    "hit",
    "tap",
    "push",
    "double-click",
    "select",
    "choose",
    "pick",
    "use",
    "go",
    "open",
    "turn",
];
const REFUSES: &[&str] = &["not", "never", "don't", "dont", "without"];
/// Words that go with a name or a count and change neither.
const PLAIN: &[&str] = &[
    "it",
    "this",
    "that",
    "them",
    "the",
    "my",
    "again",
    "now",
    "please",
    "more",
    "time",
    "times",
    "too",
    "also",
    "button",
    "key",
    "everything",
    "changes",
    "to",
    "a",
    "second",
    "third",
];
const PLACES: &[&str] = &["in", "on", "at", "from"];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| c.is_whitespace() || ",;".contains(c))
        .map(|word| {
            word.trim_matches(|c| ".:!?\"'`()“”‘’&…".contains(c))
                .replace('’', "'")
        })
        .filter(|word| !word.is_empty())
        .collect()
}

fn said(instruction: &str) -> Vec<Said> {
    let text = instruction.replace('\n', " ; ");
    let mut parts = vec![];
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let quote = match first {
            '“' => Some('”'),
            '‘' => Some('’'),
            '"' | '\'' | '`' => Some(first),
            _ => None,
        };
        let inside = &rest[first.len_utf8()..];
        let closes = |(at, c): (usize, char)| {
            let next = inside[at + c.len_utf8()..].chars().next();
            Some(c) == quote && !next.is_some_and(char::is_alphanumeric)
        };
        let end = if let Some((at, close)) = inside.char_indices().find(|at| closes(*at)) {
            parts.push(Said::Quoted(words(&inside[..at])));
            first.len_utf8() + at + close.len_utf8()
        } else if ",;—–".contains(first) {
            parts.push(match first {
                ';' => Said::End { asks: false },
                _ => Said::Pause,
            });
            first.len_utf8()
        } else {
            let end = rest.find(|c: char| c.is_whitespace() || ",;—–".contains(c));
            let end = end.unwrap_or(rest.len());
            let word = rest[..end].trim_end_matches(|c: char| ".!?…:)\"'”’".contains(c));
            parts.extend(words(word).into_iter().map(Said::Word));
            let after = &rest[word.len()..end];
            if after.contains(['.', '!', '?', '…']) {
                let asks = after.contains('?');
                parts.push(Said::End { asks });
            } else if after.contains(':') {
                parts.push(Said::Pause);
            }
            end
        };
        rest = rest[end..].trim_start();
    }
    parts
}

/// The clauses of `instruction` that may each be an order.
fn orders(instruction: &str) -> Vec<Vec<Said>> {
    clauses(instruction)
        .into_iter()
        .filter(|clause| !clause.asks && !clause.governed)
        .map(|clause| clause.said)
        .collect()
}

/// A clause of an instruction.
pub(super) struct Clause {
    pub(super) said: Vec<Said>,
    /// It is of a question other than "can you save it?".
    pub(super) asks: bool,
    /// A refusal, an "if" or what the user is going to do governs it.
    pub(super) governed: bool,
    /// It comes after an "or".
    pub(super) or: bool,
}

pub(super) fn clauses(instruction: &str) -> Vec<Clause> {
    let said = said(instruction);
    let mut clauses = vec![];
    for sentence in said.split_inclusive(|part| matches!(part, Said::End { .. })) {
        let requests = sentence[0].is(&["can", "could", "would", "will"]);
        let asks = sentence.last() == Some(&Said::End { asks: true }) && !requests;
        let mut governed = false;
        let mut or = false;
        let mut clause = vec![];
        for (at, part) in sentence.iter().enumerate() {
            let joins = part.is(&["and", "or", "then", "but", "so"]);
            // A clause that says when is no order, and keeps the word that shows it.
            let dates = part.is(&["before", "after", "until", "while", "when"]);
            // "Save it, twice" is one clause.
            let goes_on = *part == Said::Pause && only_counts(&sentence[at + 1..]);
            if goes_on {
                continue;
            }
            if !(joins || dates || matches!(part, Said::Pause | Said::End { .. })) {
                clause.push(part.clone());
                continue;
            }
            let refuses = clause.iter().any(|part: &Said| part.is(REFUSES));
            let bare = clause
                .iter()
                .all(|part| part.is(REFUSES) || part.is(&["do"]));
            governed |= refuses && (bare || part.is(&["and", "or"]));
            governed |= clause
                .first()
                .is_some_and(|part| part.is(&["if", "unless"]));
            governed |= user_will(&clause);
            governed &= !part.is(&["but"]);
            let ended = std::mem::take(&mut clause);
            if dates {
                clause.push(part.clone());
            }
            clauses.push(Clause {
                said: ended,
                asks,
                governed,
                or,
            });
            or = part.is(&["or"]);
        }
        clauses.push(Clause {
            said: clause,
            asks,
            governed,
            or,
        });
    }
    clauses
}

/// Whether `clause` says what the user is going to do, as in "I'll check it", rather than
/// what Howl should, as in "I'd like you to check it".
fn user_will(clause: &[Said]) -> bool {
    let says = |list: &[&str]| clause.iter().any(|part| part.is(list));
    let of_user = says(&["i'll", "i'd", "we'll"])
        || says(&["i", "i'm", "we", "we're", "me"])
            && says(&["will", "can", "could", "going", "let", "to"]);
    let of_howl = clause
        .windows(2)
        .any(|two| two[0].is(&["you"]) && two[1].is(&["to"]));
    of_user && !of_howl
}

fn only_counts(rest: &[Said]) -> bool {
    let end = rest
        .iter()
        .position(|part| !matches!(part, Said::Word(_)) || part.is(&["and", "or", "then"]));
    let clause = &rest[..end.unwrap_or(rest.len())];
    (0..clause.len()).any(|at| count(&clause[at..]).is_some())
        && (0..clause.len()).all(|at| count(&clause[at..]).is_some() || clause[at].is(PLAIN))
}

/// The count `rest` starts with, such as "twice", "3 times" or "one more".
fn count(rest: &[Said]) -> Option<usize> {
    let Said::Word(word) = rest.first()? else {
        return None;
    };
    match word.as_str() {
        "once" => Some(1),
        "twice" => Some(2),
        "thrice" => Some(3),
        word => number(word).filter(|_| {
            let next = rest.get(1);
            next.is_some_and(|next| next.is(&["time", "times", "more"]))
        }),
    }
}

/// How often `clause` orders the control or keys called `name`, when it does and holds
/// nothing else. `elsewhere` are the words that would name another control instead.
fn times_ordered(clause: &[Said], name: &[String], elsewhere: &[String]) -> Option<usize> {
    let start = clause
        .iter()
        .position(|part| !part.is(POLITE) || part.names(name))?;
    let (polite, order) = clause.split_at(start);
    let says = |list: &[&str]| polite.iter().any(|part| part.is(list));
    if says(WHO) && !says(&["you"]) {
        return None;
    }
    let named = order.iter().position(|part| part.names(name))?;
    if named > 0 && !order[0].is(WORKS) {
        return None;
    }
    // The words after "the" or a place name something: "save the file", "at 5".
    let mut names_next = false;
    for at in usize::from(named > 0)..order.len() {
        let part = &order[at];
        if part.is(PLACES) {
            names_next = at > named;
        } else if part.is(PLAIN) || count(&order[at..]).is_some() {
            let the = part.is(&["the", "my", "this", "that"]);
            names_next = the && (names_next || at > named && name.len() == 1);
        } else {
            let known = match part {
                Said::Word(word) => name.contains(word) || names_next && !elsewhere.contains(word),
                _ => at >= named,
            };
            if !known {
                return None;
            }
            names_next = false;
        }
    }
    let said_once = order.iter().any(|part| part.is(&["once"]));
    let more = order.iter().any(|part| part.is(&["more", "again"]));
    if said_once && !more && says(&["just"]) {
        return None;
    }
    let times = (0..order.len()).find_map(|at| count(&order[at..]));
    Some(times.unwrap_or(1))
}

fn number(word: &str) -> Option<usize> {
    const NAMES: [&str; 11] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    let word = word.trim();
    NAMES
        .iter()
        .position(|name| *name == word)
        .or_else(|| word.parse().ok())
}

fn place(now: &Snapshot) -> Place {
    match now.window_id {
        Some(id) => (Some(id), String::new()),
        None => (None, now.window.clone()),
    }
}

fn screen(now: &Snapshot) -> u64 {
    hash(&(&now.window, &now.controls))
}

fn hash(value: &(impl Hash + ?Sized)) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::boundary::Control;

    fn screen_of(rows: &[(ControlId, &str, &str)]) -> Snapshot {
        Snapshot {
            version: 1,
            window: "Shifts".into(),
            window_id: Some(7),
            controls: rows
                .iter()
                .map(|(id, role, name)| Control {
                    id: *id,
                    role: (*role).into(),
                    name: (*name).into(),
                    value: String::new(),
                    enabled: true,
                })
                .collect(),
            focus: None,
        }
    }

    fn act(op: Op) -> Action {
        Action {
            id: 1,
            step: 1,
            op,
            confirm: None,
            name: None,
        }
    }

    fn click(control: ControlId) -> Action {
        act(Op::Click { control })
    }

    /// Whether `second` on the screen `then` repeats `first`, sent on the screen `before`.
    fn repeats(first: &Action, before: &Snapshot, second: &Action, then: &Snapshot) -> bool {
        let mut deliveries = Deliveries::default();
        deliveries.sent(first, before, 1);
        deliveries
            .repeats(second, then, &["tidy up".into()])
            .is_some()
    }

    #[test]
    fn a_control_made_anew_under_its_name_is_the_same_and_a_second_one_is_not() {
        let before = screen_of(&[(1, "button", "Save")]);
        for (rows, same) in [
            (vec![(2, "button", "Save")], true),
            (vec![(1, "button", "Save"), (2, "button", "Save")], false),
            (vec![(2, "button", "Save as")], false),
        ] {
            let then = screen_of(&rows);
            assert_eq!(repeats(&click(1), &before, &click(2), &then), same);
        }
        let mut elsewhere = before.clone();
        elsewhere.window_id = Some(8);
        assert!(!repeats(&click(1), &before, &click(1), &elsewhere));
    }

    #[test]
    fn content_saved_before_is_the_same_save_and_other_content_is_not() {
        let screen = screen_of(&[(1, "button", "Save"), (2, "edit", "Note")]);
        let note = |text: &str| {
            act(Op::Type {
                control: 2,
                text: text.into(),
            })
        };
        let asked = ["save each note".to_owned()];
        let mut deliveries = Deliveries::default();
        for (text, repeats) in [("Early", false), ("Late", false), ("Early", true)] {
            deliveries.changed(&note(text), "read back", &screen);
            let repeated = deliveries.repeats(&click(1), &screen, &asked).is_some();
            assert_eq!(repeated, repeats, "{text}");
            deliveries.sent(&click(1), &screen, 1);
        }
    }

    #[test]
    fn an_edit_in_a_dialog_is_content_of_the_window_that_opened_it() {
        let shifts = screen_of(&[(1, "button", "Save"), (2, "button", "Edit")]);
        let mut dialog = screen_of(&[(3, "edit", "Note")]);
        dialog.window_id = Some(8);
        let note = act(Op::Type {
            control: 3,
            text: "Late".into(),
        });
        for (opened, repeats) in [(true, false), (false, true)] {
            let mut deliveries = Deliveries::default();
            deliveries.sent(&click(1), &shifts, 1);
            if opened {
                deliveries.opened(&shifts);
            }
            deliveries.saw(&dialog);
            deliveries.changed(&note, "read back", &dialog);
            deliveries.saw(&shifts);
            let repeated = deliveries.repeats(&click(1), &shifts, &["save it".into()]);
            assert_eq!(repeated.is_some(), repeats, "opened: {opened}");
        }
    }

    #[test]
    fn a_step_further_needs_the_screen_to_show_the_last_one() {
        let one = screen_of(&[(1, "button", "Next"), (2, "other", "Page 1")]);
        let two = screen_of(&[(1, "button", "Next"), (2, "other", "Page 2")]);
        assert!(repeats(&click(1), &one, &click(1), &one));
        assert!(!repeats(&click(1), &one, &click(1), &two));
    }

    #[test]
    fn a_point_is_the_same_only_close_by() {
        let screen = screen_of(&[]);
        let at = |x| {
            act(Op::Point {
                at: Point { x, y: 40 },
                pointer: Pointer::Click,
                what: "Save".into(),
            })
        };
        assert!(repeats(&at(100), &screen, &at(104), &screen));
        assert!(!repeats(&at(100), &screen, &at(140), &screen));
    }

    #[test]
    fn only_words_that_ask_for_more_ask_for_more() {
        for (instruction, times) in [
            ("save the shift", Some(1)),
            ("Save it twice.", Some(2)),
            ("click Save three times, then close it", Some(3)),
            ("note Early, save, note Late, save again", Some(1)),
            ("save once and make sure to save", Some(1)),
            ("tick Night and save at 5", Some(1)),
            ("press Add row 3 times and save", Some(1)),
            ("it is saved", None),
            ("save it as a template", None),
            ("save it twice a week", None),
            ("click “Save” twice", Some(2)),
            ("save it 2 more times", Some(2)),
            ("I'd like you to save it on Monday", Some(1)),
            ("don't, whatever I said, save it again", None),
            ("don't refresh but save it again", Some(1)),
            ("don't save it again", None),
        ] {
            assert_eq!(
                times_asked("Save shift", instruction, &[]),
                times,
                "{instruction}"
            );
        }
    }

    #[test]
    fn a_name_of_one_word_takes_the_thing_it_works_on() {
        for (instruction, times) in [
            ("save the file twice", Some(2)),
            ("save the file worked", None),
            ("save the copy twice", None),
            ("save a copy twice", None),
            ("open the menu, save", Some(1)),
        ] {
            let times_asked = times_asked("Save", instruction, &["Save", "Save copy", "Open file"]);
            assert_eq!(times_asked, times, "{instruction}");
        }
    }
}
