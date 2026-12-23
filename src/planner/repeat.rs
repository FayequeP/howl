//! What Howl already sent to the app for the user, so that one request for a click or key
//! press is not carried out twice while nothing shows what the first one led to.

use super::{
    action::{ActId, Action, ControlId, Op, Point, Pointer},
    boundary::Snapshot,
};
use crate::commands;
use std::{
    collections::{HashMap, HashSet},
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
    /// The changes Howl had confirmed by then, as in [`Deliveries::content`].
    content: HashMap<String, u64>,
    /// How many instructions the user had given.
    instructions: usize,
    screen: u64,
    controls: HashSet<ControlId>,
    /// The controls that came with the first screen read after it.
    revealed: Option<HashSet<ControlId>>,
}

/// The clicks and key presses sent for a task.
#[derive(Default)]
pub struct Deliveries {
    sent: Vec<Sent>,
    /// The latest change Howl confirmed to each field, checkbox and choice, by the
    /// control's name, as a hash. The same action on other content is another action.
    content: HashMap<String, u64>,
}

impl Deliveries {
    /// The screen was read.
    pub fn saw(&mut self, now: &Snapshot) {
        for sent in self.sent.iter_mut().filter(|sent| sent.revealed.is_none()) {
            sent.revealed = Some(ids(now).difference(&sent.controls).copied().collect());
        }
    }

    /// `action` was handed to the executor on the screen `before` shows, after the user
    /// had given this many `instructions`.
    pub fn sent(&mut self, action: &Action, before: &Snapshot, instructions: usize) {
        if let Some(target) = target(&action.op, before) {
            self.sent.push(Sent {
                act: action.id,
                target,
                window: before.window_id,
                content: self.content.clone(),
                instructions,
                screen: screen(before),
                controls: ids(before),
                revealed: None,
            });
        }
    }

    /// `action` was confirmed by its own result, `seen`.
    pub fn changed(&mut self, action: &Action, seen: &str, before: &Snapshot) {
        let to = match &action.op {
            Op::Type { text, .. } => text,
            Op::Select { option, .. } => option,
            Op::Toggle { .. } => seen,
            Op::Drag { .. } => {
                self.content.insert(action.op.signature(), 0);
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
        self.content.insert(field, hash(to));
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
        let last = earlier.iter().rfind(|sent| sent.content == self.content)?;
        if target.goes_further() && last.screen != screen(now) || last.menu_closed(now) {
            return None;
        }
        // The latest instruction that names it is the request this action is for.
        let (given, wanted) = (1..=instructions.len())
            .rev()
            .find_map(|given| {
                Some((
                    given,
                    times_asked(target.words()?, &instructions[given - 1])?,
                ))
            })
            .unwrap_or((0, 1));
        let since = earlier.iter().filter(|sent| sent.instructions >= given);
        (since.count() >= wanted).then_some(last.act)
    }
}

impl Sent {
    /// Whether it opened something other than a button does, such as a menu, that is no
    /// longer there: opening it again does nothing twice.
    fn menu_closed(&self, now: &Snapshot) -> bool {
        matches!(&self.target, Target::Control { role, .. } if role != "button")
            && self
                .revealed
                .as_ref()
                .is_some_and(|revealed| !revealed.is_empty() && revealed.is_disjoint(&ids(now)))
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

/// How often `instruction` asks for the control or keys called `name`: none when it does
/// not name them. A button is named by its first word, as in "save it" for Save event.
fn times_asked(name: &str, instruction: &str) -> Option<usize> {
    let words = |text: &str| -> Vec<String> {
        text.to_lowercase()
            .split(|c: char| c.is_whitespace() || ",;".contains(c))
            .map(|word| {
                word.trim_matches(|c| ".:!?\"'`()“”‘’&".contains(c))
                    .replace('’', "'")
            })
            .filter(|word| !word.is_empty())
            .collect()
    };
    let name = words(name).into_iter().next()?;
    let words = words(instruction);
    let clauses = words.split(|word| matches!(word.as_str(), "and" | "then"));
    clauses
        .filter(|clause| clause.contains(&name))
        .filter(|clause| {
            let refuses = ["not", "never", "don't", "dont", "without"];
            !clause.iter().any(|word| refuses.contains(&word.as_str()))
        })
        .map(|clause| {
            let times = clause
                .iter()
                .enumerate()
                .find_map(|(at, word)| match word.as_str() {
                    "twice" => Some(2),
                    "thrice" => Some(3),
                    "times" => number(clause.get(at.checked_sub(1)?)?),
                    _ => None,
                });
            times.unwrap_or(1)
        })
        .max()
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

fn ids(screen: &Snapshot) -> HashSet<ControlId> {
    screen.controls.iter().map(|control| control.id).collect()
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
    fn a_menu_that_closed_may_be_opened_again_but_its_save_not_chosen_again() {
        let bar = screen_of(&[(1, "other", "File")]);
        let menu = screen_of(&[(1, "other", "File"), (2, "other", "Save")]);
        let mut deliveries = Deliveries::default();
        deliveries.sent(&click(1), &bar, 1);
        deliveries.saw(&menu);
        deliveries.sent(&click(2), &menu, 1);
        deliveries.saw(&bar);
        let asked = ["save it".to_owned()];
        assert_eq!(deliveries.repeats(&click(1), &bar, &asked), None);
        assert_eq!(deliveries.repeats(&click(2), &menu, &asked), Some(1));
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
            ("don't save it again", None),
        ] {
            assert_eq!(
                times_asked("Save shift", instruction),
                times,
                "{instruction}"
            );
        }
    }
}
