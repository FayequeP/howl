//! Synthesized mouse and keyboard input that never leaves a key or button held.

use std::{
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
}

/// A key or mouse button an input step can hold down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Held {
    Mouse(Button),
    /// A Windows virtual-key code.
    Key(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputStep {
    /// Move the pointer to a physical virtual-desktop pixel.
    MoveTo {
        x: i32,
        y: i32,
    },
    Press(Held),
    Release(Held),
    Pause(Duration),
}

pub trait InputSink {
    /// Send one step. False when the system did not accept it.
    fn send(&mut self, step: InputStep) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayError {
    /// The user asked Zipline to stop.
    Stopped,
    /// The steps did not finish before the deadline.
    TimedOut,
    /// The system did not accept a step.
    Rejected,
}

const PAUSE_SLICE: Duration = Duration::from_millis(10);
const RELEASE_ATTEMPTS: usize = 3;

/// Send `steps` in order, checking `stop` and `deadline` before each step and during
/// every pause. Whatever ends the sequence (the last step, a stop, the deadline, a step
/// the system refused, or a panic), every key and button still held is released, last
/// pressed first.
pub fn play(
    sink: &mut dyn InputSink,
    steps: &[InputStep],
    stop: &dyn Fn() -> bool,
    deadline: Instant,
) -> Result<(), PlayError> {
    let mut held = Holding {
        sink,
        held: Vec::new(),
    };
    for &step in steps {
        if stop() {
            return Err(PlayError::Stopped);
        }
        if Instant::now() >= deadline {
            return Err(PlayError::TimedOut);
        }
        match step {
            InputStep::Pause(duration) => {
                let until = Instant::now() + duration;
                loop {
                    let now = Instant::now();
                    if now >= until {
                        break;
                    }
                    if stop() {
                        return Err(PlayError::Stopped);
                    }
                    if now >= deadline {
                        return Err(PlayError::TimedOut);
                    }
                    thread::sleep(PAUSE_SLICE.min(until - now).min(deadline - now));
                }
            }
            InputStep::Press(input) => {
                if !held.held.contains(&input) {
                    held.held.push(input);
                }
                if !held.sink.send(step) {
                    return Err(PlayError::Rejected);
                }
            }
            InputStep::Release(input) => {
                if !held.sink.send(step) {
                    return Err(PlayError::Rejected);
                }
                held.held.retain(|&other| other != input);
            }
            InputStep::MoveTo { .. } => {
                if !held.sink.send(step) {
                    return Err(PlayError::Rejected);
                }
            }
        }
    }
    Ok(())
}

/// Releases on drop. A press counts as held from just before it is sent, so a press the
/// system took in part is released too.
struct Holding<'a> {
    sink: &'a mut dyn InputSink,
    held: Vec<Held>,
}

impl Drop for Holding<'_> {
    fn drop(&mut self) {
        while let Some(input) = self.held.pop() {
            for _ in 0..RELEASE_ATTEMPTS {
                if self.sink.send(InputStep::Release(input)) {
                    break;
                }
            }
        }
    }
}

/// A left drag from one point to another: press, cross the drag threshold, glide, settle,
/// release.
pub fn drag_steps(from: (i32, i32), to: (i32, i32)) -> Vec<InputStep> {
    const GLIDE: i32 = 8;
    let step = Duration::from_millis(15);
    let mut steps = vec![
        InputStep::MoveTo {
            x: from.0,
            y: from.1,
        },
        InputStep::Pause(Duration::from_millis(30)),
        InputStep::Press(Held::Mouse(Button::Left)),
        InputStep::Pause(Duration::from_millis(60)),
    ];
    let nudge = if to.0 >= from.0 { 6 } else { -6 };
    steps.extend([
        InputStep::MoveTo {
            x: from.0 + nudge,
            y: from.1,
        },
        InputStep::Pause(step),
    ]);
    for i in 1..=GLIDE {
        steps.extend([
            InputStep::MoveTo {
                x: from.0 + nudge + (to.0 - from.0 - nudge) * i / GLIDE,
                y: from.1 + (to.1 - from.1) * i / GLIDE,
            },
            InputStep::Pause(step),
        ]);
    }
    steps.extend([
        InputStep::Pause(Duration::from_millis(100)),
        InputStep::Release(Held::Mouse(Button::Left)),
    ]);
    steps
}

/// Move to a point and click once or twice with one button.
pub fn click_steps(at: (i32, i32), button: Button, clicks: usize) -> Vec<InputStep> {
    let mut steps = vec![InputStep::MoveTo { x: at.0, y: at.1 }];
    for _ in 0..clicks {
        steps.extend([
            InputStep::Press(Held::Mouse(button)),
            InputStep::Release(Held::Mouse(button)),
        ]);
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        panic::{AssertUnwindSafe, catch_unwind},
        rc::Rc,
    };

    #[derive(Default)]
    struct Recorder {
        sent: Rc<RefCell<Vec<InputStep>>>,
        refuse_at: Option<usize>,
        panic_at: Option<usize>,
        attempts: usize,
    }

    impl InputSink for Recorder {
        fn send(&mut self, step: InputStep) -> bool {
            let attempt = self.attempts;
            self.attempts += 1;
            if self.panic_at == Some(attempt) {
                panic!("input sink failed");
            }
            if self.refuse_at == Some(attempt) {
                return false;
            }
            self.sent.borrow_mut().push(step);
            true
        }
    }

    /// What is still down after replaying what the system accepted.
    fn still_held(sent: &[InputStep]) -> Vec<Held> {
        let mut held = Vec::new();
        for step in sent {
            match *step {
                InputStep::Press(input) => held.push(input),
                InputStep::Release(input) => held.retain(|&other| other != input),
                _ => {}
            }
        }
        held
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn a_finished_drag_presses_and_releases_the_left_button_once() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let steps = drag_steps((10, 10), (200, 120));
        assert_eq!(play(&mut sink, &steps, &|| false, later()), Ok(()));
        let sent = sent.borrow();
        assert!(still_held(&sent).is_empty());
        let presses = sent
            .iter()
            .filter(|step| matches!(step, InputStep::Press(_)))
            .count();
        assert_eq!(presses, 1);
        assert_eq!(
            sent.iter()
                .rev()
                .find(|step| matches!(step, InputStep::MoveTo { .. })),
            Some(&InputStep::MoveTo { x: 200, y: 120 })
        );
    }

    #[test]
    fn a_stop_during_a_drag_releases_the_button() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let checks = Cell::new(0);
        let stop = || {
            checks.set(checks.get() + 1);
            sent.borrow()
                .iter()
                .any(|step| matches!(step, InputStep::Press(_)))
                && checks.get() > 8
        };
        let result = play(&mut sink, &drag_steps((0, 0), (300, 0)), &stop, later());
        assert_eq!(result, Err(PlayError::Stopped));
        let sent = sent.borrow();
        assert!(sent.contains(&InputStep::Press(Held::Mouse(Button::Left))));
        assert_eq!(
            sent.last(),
            Some(&InputStep::Release(Held::Mouse(Button::Left)))
        );
        assert!(still_held(&sent).is_empty());
    }

    #[test]
    fn a_deadline_during_a_drag_releases_the_button() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let deadline = Instant::now() + Duration::from_millis(70);
        let result = play(
            &mut sink,
            &drag_steps((0, 0), (300, 0)),
            &|| false,
            deadline,
        );
        assert_eq!(result, Err(PlayError::TimedOut));
        let sent = sent.borrow();
        assert!(sent.contains(&InputStep::Press(Held::Mouse(Button::Left))));
        assert!(still_held(&sent).is_empty());
    }

    #[test]
    fn a_refused_step_releases_what_is_held() {
        let steps = drag_steps((0, 0), (40, 40));
        for refuse_at in 0..steps.len() {
            let mut sink = Recorder {
                refuse_at: Some(refuse_at),
                ..Recorder::default()
            };
            let sent = sink.sent.clone();
            let result = play(&mut sink, &steps, &|| false, later());
            let sent = sent.borrow();
            assert!(still_held(&sent).is_empty(), "refused at {refuse_at}");
            if result.is_ok() {
                continue;
            }
            assert_eq!(result, Err(PlayError::Rejected));
        }
    }

    #[test]
    fn a_refused_release_is_retried() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let steps = [
            InputStep::Press(Held::Key(0x10)),
            InputStep::Press(Held::Mouse(Button::Right)),
            InputStep::Release(Held::Mouse(Button::Right)),
        ];
        sink.refuse_at = Some(2);
        assert_eq!(
            play(&mut sink, &steps, &|| false, later()),
            Err(PlayError::Rejected)
        );
        assert_eq!(
            sent.borrow().as_slice(),
            [
                InputStep::Press(Held::Key(0x10)),
                InputStep::Press(Held::Mouse(Button::Right)),
                InputStep::Release(Held::Mouse(Button::Right)),
                InputStep::Release(Held::Key(0x10)),
            ]
        );
    }

    #[test]
    fn a_panic_while_holding_still_releases() {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let mut sink = Recorder {
            sent: sent.clone(),
            panic_at: Some(4),
            ..Recorder::default()
        };
        let steps = drag_steps((0, 0), (90, 0));
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            play(&mut sink, &steps, &|| false, later())
        }));
        assert!(unwound.is_err());
        let sent = sent.borrow();
        assert!(sent.contains(&InputStep::Press(Held::Mouse(Button::Left))));
        assert!(still_held(&sent).is_empty());
    }

    #[test]
    fn a_double_click_sends_two_full_clicks_and_holds_nothing() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let steps = click_steps((5, 6), Button::Left, 2);
        assert_eq!(play(&mut sink, &steps, &|| false, later()), Ok(()));
        let left = Held::Mouse(Button::Left);
        assert_eq!(
            sent.borrow().as_slice(),
            [
                InputStep::MoveTo { x: 5, y: 6 },
                InputStep::Press(left),
                InputStep::Release(left),
                InputStep::Press(left),
                InputStep::Release(left),
            ]
        );
    }

    #[test]
    fn nothing_is_sent_once_stop_was_requested() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let steps = click_steps((1, 1), Button::Right, 1);
        assert_eq!(
            play(&mut sink, &steps, &|| true, later()),
            Err(PlayError::Stopped)
        );
        assert!(sent.borrow().is_empty());
    }
}
