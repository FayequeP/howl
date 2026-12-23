use crate::{uia::contract::Toggled, vision::Area};

/// Step and action ids are small whole numbers the model writes; control ids come
/// from the controls table the observer produced for the current turn.
pub type StepId = u32;
pub type ActId = u32;
pub type ControlId = u32;

/// A pixel of the screenshot the model was shown this turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: u32,
    pub y: u32,
}

/// What the pointer does at a point of the screenshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Click,
    Double,
    Hover,
    /// Scroll by this many lines; negative scrolls up.
    Scroll(i32),
    /// Press at the point, move to this one and release.
    Drag(Point),
}

/// The planner's own action vocabulary. It maps onto the executor's operations
/// at the boundary, so the planner does not depend on any one executor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Click {
        control: ControlId,
    },
    /// Double-click `control`, to open the item or file it stands for.
    Double {
        control: ControlId,
    },
    /// Put the keyboard focus on `control`, such as a field before pressing keys.
    Focus {
        control: ControlId,
    },
    /// Do nothing for `ms` milliseconds, then look at the screen again.
    Wait {
        ms: u32,
    },
    Type {
        control: ControlId,
        text: String,
    },
    /// Flip a switch, or with `to`, take a checkbox to that state: nothing is sent when
    /// it already reads so.
    Toggle {
        control: ControlId,
        to: Option<Toggled>,
    },
    Select {
        control: ControlId,
        option: String,
    },
    Press {
        control: Option<ControlId>,
        keys: String,
    },
    Scroll {
        control: ControlId,
        lines: i32,
    },
    Open {
        app: String,
    },
    /// Bring an open window to the front by its title or app name, launching nothing.
    Switch {
        window: String,
    },
    /// Drag `control` and drop it onto `onto`.
    Drag {
        control: ControlId,
        onto: ControlId,
    },
    /// Use the pointer at a point of the screenshot. `what` is the model's name for
    /// what is there; it can make Howl ask, never keep it from asking.
    Point {
        at: Point,
        pointer: Pointer,
        what: String,
    },
    /// Show the model a fresh screenshot next turn: the whole window, or that part of
    /// this turn's screenshot enlarged.
    Inspect {
        area: Option<Area>,
    },
    /// Put a picture of `area` of the screenshot on the clipboard, for the user to
    /// paste, only when the user asked to copy.
    Copy {
        area: Area,
    },
}

impl Op {
    pub fn verb(&self) -> &'static str {
        match self {
            Op::Click { .. } => "click",
            Op::Double { .. } => "double",
            Op::Focus { .. } => "focus",
            Op::Wait { .. } => "wait",
            Op::Type { .. } => "type",
            Op::Toggle { .. } => "toggle",
            Op::Select { .. } => "select",
            Op::Press { .. } => "press",
            Op::Scroll { .. } => "scroll",
            Op::Open { .. } => "open",
            Op::Switch { .. } => "switch",
            Op::Drag { .. } => "drag",
            Op::Point { pointer, .. } => match pointer {
                Pointer::Click => "click",
                Pointer::Double => "double",
                Pointer::Hover => "hover",
                Pointer::Scroll(_) => "scroll",
                Pointer::Drag(_) => "drag",
            },
            Op::Inspect { .. } => "inspect",
            Op::Copy { .. } => "copy",
        }
    }

    /// Whether the action needs a model that sees the screenshot.
    pub fn sees(&self) -> bool {
        matches!(
            self,
            Op::Point { .. } | Op::Inspect { .. } | Op::Copy { .. }
        )
    }

    /// Whether seeing this action work shows only that the app reacted to it, never what
    /// came of it: a button that starts a copy responds before the copy lands. Any other
    /// action is seen by its own result, such as a field that holds the typed text.
    pub fn only_seen_to_respond(&self) -> bool {
        matches!(
            self,
            Op::Click { .. }
                | Op::Double { .. }
                | Op::Press { .. }
                | Op::Point {
                    pointer: Pointer::Click | Pointer::Double | Pointer::Drag(_),
                    ..
                }
        )
    }

    /// Whether this is a key press that only moves the focus or the selection.
    pub fn only_navigates(&self) -> bool {
        matches!(self, Op::Press { keys, .. }
            if matches!(keys.to_ascii_lowercase().as_str(), "tab" | "shift+tab" | "ctrl+a"))
    }

    /// Whether this is a key press that moves one step, such as down a list: pressed
    /// again it moves one further, rather than doing the same thing twice.
    pub fn steps(&self) -> bool {
        let Op::Press { keys, .. } = self else {
            return false;
        };
        let keys = keys.to_ascii_lowercase();
        matches!(
            keys.strip_prefix("shift+").unwrap_or(&keys),
            "tab" | "up" | "down" | "left" | "right" | "pageup" | "pagedown"
        )
    }

    pub fn control(&self) -> Option<ControlId> {
        match self {
            Op::Click { control }
            | Op::Double { control }
            | Op::Focus { control }
            | Op::Type { control, .. }
            | Op::Toggle { control, .. }
            | Op::Select { control, .. }
            | Op::Scroll { control, .. }
            | Op::Drag { control, .. } => Some(*control),
            Op::Press { control, .. } => *control,
            Op::Open { .. }
            | Op::Switch { .. }
            | Op::Wait { .. }
            | Op::Point { .. }
            | Op::Inspect { .. }
            | Op::Copy { .. } => None,
        }
    }

    /// Every control the action acts on: its control, and for a drag where it drops.
    pub fn controls(&self) -> Vec<ControlId> {
        match self {
            Op::Drag { control, onto } => vec![*control, *onto],
            _ => self.control().into_iter().collect(),
        }
    }

    /// Aim a click, double-click, focus, typing or toggle at `id`, once its named
    /// control is found.
    pub fn aim(&mut self, id: ControlId) {
        if let Op::Click { control }
        | Op::Double { control }
        | Op::Focus { control }
        | Op::Type { control, .. }
        | Op::Toggle { control, .. } = self
        {
            *control = id;
        }
    }

    /// What the action does, independent of its id and step, for the repeat guard.
    pub fn signature(&self) -> String {
        match self {
            Op::Click { control } | Op::Toggle { control, to: None } => {
                format!("{} {control}", self.verb())
            }
            Op::Toggle {
                control,
                to: Some(to),
            } => format!("toggle {control} to {}", to.name()),
            Op::Double { control } => format!("double {control}"),
            Op::Focus { control } => format!("focus {control}"),
            Op::Wait { ms } => format!("wait {ms}"),
            Op::Type { control, text } => format!("type {control} {text:?}"),
            Op::Select { control, option } => format!("select {control} {option:?}"),
            Op::Press { control, keys } => format!("press {control:?} {keys}"),
            Op::Scroll { control, lines } => format!("scroll {control} {lines}"),
            Op::Open { app } => format!("open {app:?}"),
            Op::Switch { window } => format!("switch {window:?}"),
            Op::Drag { control, onto } => format!("drag {control} {onto}"),
            Op::Point { at, pointer, .. } => {
                format!("{} at {},{} {pointer:?}", self.verb(), at.x, at.y)
            }
            Op::Inspect { area } => format!("inspect {area:?}"),
            Op::Copy { area } => format!("copy {area:?}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub id: ActId,
    pub step: StepId,
    pub op: Op,
    /// A question the model wants asked first. It can add an approval prompt,
    /// never remove one.
    pub confirm: Option<String>,
    /// The visible name of the control, for a control on a screen an earlier action
    /// will open. Until the action plays and the name is found on screen, `op` is
    /// aimed at [`UNAIMED`].
    pub name: Option<String>,
}

/// The control of an action that names its control and has not been aimed yet. No
/// control has this id.
pub const UNAIMED: ControlId = 0;

pub(crate) const MODIFIERS: [&str; 4] = ["ctrl", "alt", "shift", "win"];

pub(crate) const NAMED_KEYS: [&str; 15] = [
    "enter",
    "tab",
    "esc",
    "space",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
];

fn is_key(name: &str) -> bool {
    let mut chars = name.chars();
    let single = matches!((chars.next(), chars.next()), (Some(c), None) if c.is_ascii_lowercase() || c.is_ascii_digit());
    let function = name
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n) && !name.starts_with("f0"));
    single || function || NAMED_KEYS.contains(&name)
}

/// A key or chord such as `enter` or `ctrl+shift+s`: lower-case names joined by
/// `+`, modifiers first, at most one other key and it comes last.
pub fn valid_keys(keys: &str) -> bool {
    let parts: Vec<&str> = keys.split('+').collect();
    let mut seen: Vec<&str> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        let ok = if MODIFIERS.contains(part) {
            !seen.contains(part)
        } else {
            last && is_key(part)
        };
        if !ok {
            return false;
        }
        seen.push(part);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::valid_keys;

    #[test]
    fn keys_accept_chords_and_refuse_everything_else() {
        for good in [
            "enter",
            "ctrl+s",
            "ctrl+shift+n",
            "alt+f4",
            "f12",
            "win",
            "shift+tab",
            "a",
            "9",
        ] {
            assert!(valid_keys(good), "{good}");
        }
        for bad in [
            "",
            "Ctrl+S",
            "s+ctrl",
            "ctrl+ctrl+s",
            "ctrl+a+b",
            "f25",
            "f0",
            "f01",
            "return",
            "ctrl+",
            "+s",
        ] {
            assert!(!valid_keys(bad), "{bad}");
        }
    }
}
