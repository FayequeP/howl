//! Synthesized mouse and keyboard input that never leaves a key or button held.

use std::{
    cell::RefCell,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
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
    /// Turn the mouse wheel where the pointer is by this many lines; negative scrolls up.
    Wheel(i32),
    /// Type one character as a Unicode key press and release in one call, so nothing
    /// stays held and a surrogate pair is never split.
    Type(char),
}

pub trait InputSink {
    /// Send one step. False when the system did not accept it.
    fn send(&mut self, step: InputStep) -> bool;

    /// Send a step that cancels or releases held input after the steps ended early.
    /// Unlike `send`, a release or a pointer move must not depend on the target still
    /// being in front.
    fn send_cleanup(&mut self, step: InputStep) -> bool {
        self.send(step)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayError {
    /// The user asked Howl to stop. Held input was cancelled and released.
    Stopped,
    /// The steps did not finish before the deadline. Held input was cancelled and
    /// released.
    TimedOut,
    /// The system did not accept a step. Held input was cancelled and released.
    Rejected,
    /// A key or button could not be released. It is kept and released before any later
    /// input is sent; until then no input is sent.
    StillHeld,
}

/// How played input ended early, and whether any of it went out first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unplayed {
    pub error: PlayError,
    /// The system took at least one step, so the input may have acted.
    pub sent: bool,
}

const PAUSE_SLICE: Duration = Duration::from_millis(10);
const RELEASE_ATTEMPTS: usize = 5;
const RELEASE_RETRY: Duration = Duration::from_millis(10);

/// How many input sequences are being played right now, on any thread.
static PLAYING: AtomicUsize = AtomicUsize::new(0);

/// What typing in front asks the app that runs the command, and tells it.
pub trait DriveControl: Send + Sync {
    /// The user stopped or paused the command, so no further key may go out.
    fn halted(&self) -> bool;
    /// Howl started (`true`) or ended (`false`) typing in front.
    fn driving(&self, on: bool);
    /// The typing ended before its last key though the user neither stopped nor paused
    /// it, such as when its window left the front. The command pauses.
    fn interrupted(&self);
}

static DRIVE_CONTROL: Mutex<Option<Arc<dyn DriveControl>>> = Mutex::new(None);

/// Set what [`drive`] checks between keys; `None` when no app watches the command.
pub fn set_drive_control(control: Option<Arc<dyn DriveControl>>) {
    *DRIVE_CONTROL.lock().unwrap_or_else(PoisonError::into_inner) = control;
}

/// Play `steps` that type in front, with [`play_cancellable`]'s guarantees. Before every
/// step, the first included, the command must not be stopped or paused and `in_front`
/// must hold. An early end the user did not ask for pauses the command.
pub fn drive(
    sink: &mut dyn InputSink,
    steps: &[InputStep],
    in_front: &dyn Fn() -> bool,
    ready: &dyn Fn() -> bool,
    deadline: Instant,
) -> Result<(), Unplayed> {
    let control = DRIVE_CONTROL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    drive_with(control.as_deref(), sink, steps, in_front, ready, deadline)
}

fn drive_with(
    control: Option<&dyn DriveControl>,
    sink: &mut dyn InputSink,
    steps: &[InputStep],
    in_front: &dyn Fn() -> bool,
    ready: &dyn Fn() -> bool,
    deadline: Instant,
) -> Result<(), Unplayed> {
    let halted = || control.is_some_and(|control| control.halted());
    if let Some(control) = control {
        control.driving(true);
    }
    let played = play_cancellable(
        sink,
        steps,
        &[],
        &|| !halted() && in_front() && ready(),
        &|| halted() || !in_front(),
        deadline,
    );
    if let Some(control) = control {
        control.driving(false);
        if played.is_err() && !control.halted() {
            control.interrupted();
        }
    }
    played
}

/// Whether input steps are being played. While they are, the player owns every key and
/// button it pressed and releases them itself, cancelling first when it ends early (a
/// drag sends Escape and returns to its start). Other code that releases held input on
/// a stop or pause must leave them alone, or the button comes up wherever the pointer
/// is and drops there.
pub fn playing() -> bool {
    PLAYING.load(Ordering::SeqCst) > 0
}

struct Playing;

impl Playing {
    fn start() -> Self {
        PLAYING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        PLAYING.fetch_sub(1, Ordering::SeqCst);
    }
}

thread_local! {
    /// Set while `stop` is asked whether Howl may let go of a mouse button.
    static RELEASING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the steps on this thread are about to let go of a mouse button, while they
/// ask whether to stop: where the pointer is now is where a drag drops.
pub fn releasing() -> bool {
    RELEASING.with(std::cell::Cell::get)
}

thread_local! {
    /// Releases the system refused, retried before the next input on this thread. An
    /// executor sends all its input from the one thread its UI Automation objects live on.
    static UNRELEASED: RefCell<Vec<Held>> = const { RefCell::new(Vec::new()) };
}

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
    play_cancellable(sink, steps, &[], &|| true, stop, deadline).map_err(|unplayed| unplayed.error)
}

/// [`play`], with `cancel` sent before the releases when the steps end early while
/// something is held, such as Escape and a move back to where a drag started, so an
/// unfinished drag drops nowhere new.
///
/// Releases kept from earlier input go first. Only once they went through is `ready`
/// asked whether the steps may start (no key or button held by the user, the window
/// still in front): a button Howl itself left down reads as held too, so asking
/// first would leave it down for good. `ready` saying no refuses the steps as
/// [`PlayError::Rejected`] with nothing sent.
pub fn play_cancellable(
    sink: &mut dyn InputSink,
    steps: &[InputStep],
    cancel: &[InputStep],
    ready: &dyn Fn() -> bool,
    stop: &dyn Fn() -> bool,
    deadline: Instant,
) -> Result<(), Unplayed> {
    let _playing = Playing::start();
    let unsent = |error| Unplayed { error, sent: false };
    if !release_unreleased(sink) {
        return Err(unsent(PlayError::StillHeld));
    }
    if !ready() {
        return Err(unsent(PlayError::Rejected));
    }
    let mut holding = Holding {
        sink,
        held: Vec::new(),
        cancel,
        finished: false,
        sent: false,
    };
    let result = holding.run(steps, stop, deadline);
    let result = match holding.finish(result.is_err()) {
        true => result,
        false => Err(PlayError::StillHeld),
    };
    result.map_err(|error| Unplayed {
        error,
        sent: holding.sent,
    })
}

/// Retry releases refused earlier. True when nothing is left held.
fn release_unreleased(sink: &mut dyn InputSink) -> bool {
    UNRELEASED.with(|unreleased| {
        let mut unreleased = unreleased.borrow_mut();
        unreleased.retain(|&input| !sink.send_cleanup(InputStep::Release(input)));
        unreleased.is_empty()
    })
}

/// Tracks what is held. A press counts as held from just before it is sent, so a press
/// the system took in part is released too. Dropping it unfinished (a panic) cancels
/// and releases as an early end does.
struct Holding<'a> {
    sink: &'a mut dyn InputSink,
    held: Vec<Held>,
    cancel: &'a [InputStep],
    finished: bool,
    /// The system took at least one of the steps.
    sent: bool,
}

impl Holding<'_> {
    fn run(
        &mut self,
        steps: &[InputStep],
        stop: &dyn Fn() -> bool,
        deadline: Instant,
    ) -> Result<(), PlayError> {
        for &step in steps {
            let releasing = matches!(step, InputStep::Release(Held::Mouse(_)));
            RELEASING.with(|flag| flag.set(releasing));
            let stopped = stop();
            RELEASING.with(|flag| flag.set(false));
            if stopped {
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
                    if !self.held.contains(&input) {
                        self.held.push(input);
                    }
                    self.send(step)?;
                }
                InputStep::Release(input) => {
                    self.send(step)?;
                    self.held.retain(|&other| other != input);
                }
                InputStep::MoveTo { .. } | InputStep::Wheel(_) | InputStep::Type(_) => {
                    self.send(step)?
                }
            }
        }
        Ok(())
    }

    fn send(&mut self, step: InputStep) -> Result<(), PlayError> {
        if !self.sink.send(step) {
            return Err(PlayError::Rejected);
        }
        self.sent = true;
        Ok(())
    }

    /// After an early end with something held, send the cancel steps; then release
    /// everything still held, last pressed first, retrying refused releases. A release
    /// that never went through is kept for the next input. True when nothing is held.
    fn finish(&mut self, early: bool) -> bool {
        self.finished = true;
        if early && !self.held.is_empty() {
            for &step in self.cancel {
                match step {
                    InputStep::Pause(duration) => thread::sleep(duration),
                    InputStep::Press(input) => {
                        if self.sink.send_cleanup(step) && !self.held.contains(&input) {
                            self.held.push(input);
                        }
                    }
                    InputStep::Release(input) => {
                        if self.held.contains(&input) && self.sink.send_cleanup(step) {
                            self.held.retain(|&other| other != input);
                        }
                    }
                    InputStep::MoveTo { .. } => {
                        self.sink.send_cleanup(step);
                    }
                    InputStep::Wheel(_) | InputStep::Type(_) => {}
                }
            }
        }
        let mut refused = Vec::new();
        while let Some(input) = self.held.pop() {
            let released = (0..RELEASE_ATTEMPTS).any(|attempt| {
                if attempt > 0 {
                    thread::sleep(RELEASE_RETRY);
                }
                self.sink.send_cleanup(InputStep::Release(input))
            });
            if !released {
                refused.push(input);
            }
        }
        if refused.is_empty() {
            return true;
        }
        UNRELEASED.with(|unreleased| unreleased.borrow_mut().extend(refused));
        false
    }
}

impl Drop for Holding<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(true);
        }
    }
}

/// Undoes an unfinished drag: Escape cancels the drag-and-drop while the button is still
/// down, and the pointer goes back to where it started before the button is released,
/// so a drop that was not cancelled lands on the control the drag started from. A sink
/// may refuse the Escape (when the window is no longer in front); the pointer still goes
/// back.
pub fn drag_cancel(from: (i32, i32)) -> Vec<InputStep> {
    const ESCAPE: u16 = 0x1B;
    vec![
        InputStep::Press(Held::Key(ESCAPE)),
        InputStep::Release(Held::Key(ESCAPE)),
        InputStep::Pause(Duration::from_millis(30)),
        InputStep::MoveTo {
            x: from.0,
            y: from.1,
        },
    ]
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

/// The pause between typed characters. Text sent as one burst of Unicode key events
/// lost and repeated characters in Windows 11 Notepad, while one character per call
/// this far apart arrived exactly (freefall issue 939).
pub const TYPE_GAP: Duration = Duration::from_millis(15);

/// The most characters one action types in front: about 15 s at one per [`TYPE_GAP`].
pub const MAX_TYPED_CHARS: usize = 1_000;

/// Type `text` one character at a time, [`TYPE_GAP`] apart; `None` when that is more than
/// [`MAX_TYPED_CHARS`] characters.
pub fn typing_steps(text: &str) -> Option<Vec<InputStep>> {
    if text.chars().count() > MAX_TYPED_CHARS {
        return None;
    }
    let mut steps = Vec::new();
    for character in text.chars() {
        if !steps.is_empty() {
            steps.push(InputStep::Pause(TYPE_GAP));
        }
        steps.push(InputStep::Type(character));
    }
    Some(steps)
}

/// Move to a point and turn the wheel there.
pub fn scroll_steps(at: (i32, i32), lines: i32) -> Vec<InputStep> {
    vec![
        InputStep::MoveTo { x: at.0, y: at.1 },
        InputStep::Pause(Duration::from_millis(30)),
        InputStep::Wheel(lines),
    ]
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
    fn typed_text_goes_out_one_character_at_a_time_at_least_a_gap_apart() {
        struct Timed(Vec<(InputStep, Instant)>);
        impl InputSink for Timed {
            fn send(&mut self, step: InputStep) -> bool {
                self.0.push((step, Instant::now()));
                true
            }
        }
        let mut sink = Timed(Vec::new());
        let text = "Hi \u{1F43A}!";
        assert_eq!(
            play(&mut sink, &typing_steps(text).unwrap(), &|| false, later()),
            Ok(())
        );
        let typed: Vec<_> = sink.0.iter().map(|(step, _)| *step).collect();
        assert_eq!(
            typed,
            text.chars().map(InputStep::Type).collect::<Vec<_>>(),
            "one step per character, a surrogate pair included"
        );
        for pair in sink.0.windows(2) {
            assert!(pair[1].1 - pair[0].1 >= TYPE_GAP);
        }
    }

    #[test]
    fn at_most_the_cap_is_typed_counting_every_character_that_goes_out() {
        let most = "b".repeat(MAX_TYPED_CHARS);
        assert_eq!(
            typing_steps(&most).map(|steps| typed(&steps).len()),
            Some(MAX_TYPED_CHARS)
        );
        assert_eq!(
            typing_steps(&format!(" {most}")),
            None,
            "a separator counts too"
        );
    }

    #[test]
    fn a_stop_while_typing_leaves_the_rest_untyped() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let stop = || sent.borrow().len() == 2;
        assert_eq!(
            play(&mut sink, &typing_steps("hello").unwrap(), &stop, later()),
            Err(PlayError::Stopped)
        );
        assert_eq!(
            sent.borrow().as_slice(),
            [InputStep::Type('h'), InputStep::Type('e')]
        );
    }

    #[derive(Default)]
    struct Command {
        halted: std::sync::atomic::AtomicBool,
        events: Mutex<Vec<&'static str>>,
    }

    impl Command {
        fn halt(&self) {
            self.halted.store(true, Ordering::SeqCst);
        }

        fn events(&self) -> Vec<&'static str> {
            self.events.lock().unwrap().clone()
        }
    }

    impl DriveControl for Command {
        fn halted(&self) -> bool {
            self.halted.load(Ordering::SeqCst)
        }
        fn driving(&self, on: bool) {
            self.events
                .lock()
                .unwrap()
                .push(if on { "driving" } else { "done" });
        }
        fn interrupted(&self) {
            self.events.lock().unwrap().push("paused");
        }
    }

    fn drive_text(command: &Command, sink: &mut Recorder, in_front: &dyn Fn() -> bool) -> bool {
        let mut steps = vec![
            InputStep::Press(Held::Key(0x11)),
            InputStep::Press(Held::Key(0x41)),
            InputStep::Release(Held::Key(0x41)),
            InputStep::Release(Held::Key(0x11)),
        ];
        steps.extend(typing_steps("abc").unwrap());
        drive_with(Some(command), sink, &steps, in_front, &|| true, later()).is_ok()
    }

    fn typed(sent: &[InputStep]) -> String {
        sent.iter()
            .filter_map(|step| match step {
                InputStep::Type(character) => Some(*character),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_stop_or_pause_before_the_first_key_sends_nothing() {
        let command = Command::default();
        command.halt();
        let mut sink = Recorder::default();
        assert!(!drive_text(&command, &mut sink, &|| true));
        assert!(sink.sent.borrow().is_empty());
        assert_eq!(command.events(), ["driving", "done"]);
    }

    #[test]
    fn a_stop_or_pause_mid_line_types_nothing_further_and_lets_go_of_keys() {
        let command = Command::default();
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let mut steps = typing_steps("abc").unwrap();
        steps.insert(0, InputStep::Press(Held::Key(0x10)));
        steps.push(InputStep::Release(Held::Key(0x10)));
        let stop_after_a = || {
            if typed(&sent.borrow()) == "a" {
                command.halt();
            }
            true
        };
        assert!(
            drive_with(
                Some(&command),
                &mut sink,
                &steps,
                &stop_after_a,
                &|| true,
                later()
            )
            .is_err()
        );
        assert_eq!(typed(&sent.borrow()), "a");
        assert!(still_held(&sent.borrow()).is_empty());
        assert_eq!(
            command.events(),
            ["driving", "done"],
            "the user's own stop or pause needs no second pause"
        );
    }

    #[test]
    fn the_window_leaving_the_front_ends_the_typing_and_pauses_the_command() {
        let command = Command::default();
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let in_front = || typed(&sent.borrow()).len() < 2;
        assert!(!drive_text(&command, &mut sink, &in_front));
        assert_eq!(typed(&sent.borrow()), "ab");
        assert!(still_held(&sent.borrow()).is_empty());
        assert_eq!(command.events(), ["driving", "done", "paused"]);
    }

    #[test]
    fn finished_typing_says_so_and_pauses_nothing() {
        let command = Command::default();
        let mut sink = Recorder::default();
        assert!(drive_text(&command, &mut sink, &|| true));
        assert_eq!(typed(&sink.sent.borrow()), "abc");
        assert_eq!(command.events(), ["driving", "done"]);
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

    /// Input that ended early says whether the system took any of it first.
    #[test]
    fn input_that_ended_early_says_whether_any_of_it_went_out() {
        let steps = drag_steps((0, 0), (40, 40));
        let played = |sink: &mut Recorder, deadline| {
            play_cancellable(sink, &steps, &[], &|| true, &|| false, deadline)
        };
        let refused = |refuse_at| Recorder {
            refuse_at: Some(refuse_at),
            ..Recorder::default()
        };
        assert_eq!(
            played(&mut refused(0), later()),
            Err(Unplayed {
                error: PlayError::Rejected,
                sent: false
            })
        );
        assert_eq!(
            played(&mut refused(2), later()),
            Err(Unplayed {
                error: PlayError::Rejected,
                sent: true
            })
        );
        assert_eq!(
            played(&mut Recorder::default(), Instant::now()),
            Err(Unplayed {
                error: PlayError::TimedOut,
                sent: false
            })
        );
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
    fn a_drag_stopped_midway_cancels_and_releases_where_it_started() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let from = (10, 20);
        let to = (300, 20);
        let stop = || {
            sent.borrow()
                .iter()
                .filter(|step| matches!(step, InputStep::MoveTo { .. }))
                .count()
                >= 4
        };
        let result = play_cancellable(
            &mut sink,
            &drag_steps(from, to),
            &drag_cancel(from),
            &|| true,
            &stop,
            later(),
        );
        assert_eq!(
            result,
            Err(Unplayed {
                error: PlayError::Stopped,
                sent: true
            })
        );
        let sent = sent.borrow();
        let escape = Held::Key(0x1B);
        assert_eq!(
            sent[sent.len() - 4..],
            [
                InputStep::Press(escape),
                InputStep::Release(escape),
                InputStep::MoveTo { x: 10, y: 20 },
                InputStep::Release(Held::Mouse(Button::Left)),
            ]
        );
        assert!(!sent.contains(&InputStep::MoveTo { x: 300, y: 20 }));
        assert!(still_held(&sent).is_empty());
    }

    #[test]
    fn a_finished_drag_drops_at_the_target_without_cancelling() {
        let mut sink = Recorder::default();
        let sent = sink.sent.clone();
        let result = play_cancellable(
            &mut sink,
            &drag_steps((0, 0), (90, 0)),
            &drag_cancel((0, 0)),
            &|| true,
            &|| false,
            later(),
        );
        assert_eq!(result, Ok(()));
        let sent = sent.borrow();
        assert!(!sent.contains(&InputStep::Press(Held::Key(0x1B))));
        assert_eq!(
            sent[sent.len() - 2..],
            [
                InputStep::MoveTo { x: 90, y: 0 },
                InputStep::Release(Held::Mouse(Button::Left))
            ]
        );
    }

    /// Refuses every release of the left button while `stuck` is set.
    struct Stuck {
        sent: Vec<InputStep>,
        stuck: bool,
    }

    impl InputSink for Stuck {
        fn send(&mut self, step: InputStep) -> bool {
            if self.stuck && step == InputStep::Release(Held::Mouse(Button::Left)) {
                return false;
            }
            self.sent.push(step);
            true
        }
    }

    #[test]
    fn a_release_that_never_went_through_is_reported_and_retried_before_more_input() {
        let mut sink = Stuck {
            sent: Vec::new(),
            stuck: true,
        };
        let click = click_steps((1, 1), Button::Left, 1);
        assert_eq!(
            play(&mut sink, &click, &|| false, later()),
            Err(PlayError::StillHeld)
        );
        sink.sent.clear();
        assert_eq!(
            play(&mut sink, &click, &|| false, later()),
            Err(PlayError::StillHeld)
        );
        assert!(sink.sent.is_empty(), "no input while a button is stuck");

        sink.stuck = false;
        assert_eq!(play(&mut sink, &click, &|| false, later()), Ok(()));
        assert_eq!(
            sink.sent.first(),
            Some(&InputStep::Release(Held::Mouse(Button::Left)))
        );
        assert!(still_held(&sink.sent).is_empty());
    }

    #[test]
    fn a_kept_release_is_retried_before_asking_whether_input_may_start() {
        let mut sink = Stuck {
            sent: Vec::new(),
            stuck: true,
        };
        let click = click_steps((1, 1), Button::Left, 1);
        assert_eq!(
            play(&mut sink, &click, &|| false, later()),
            Err(PlayError::StillHeld)
        );

        let asked = Cell::new(false);
        let held_by_user = || {
            asked.set(true);
            false
        };
        assert_eq!(
            play_cancellable(&mut sink, &click, &[], &held_by_user, &|| false, later()),
            Err(Unplayed {
                error: PlayError::StillHeld,
                sent: false
            }),
            "the button Howl left down is reported, not taken for the user's"
        );
        assert!(
            !asked.get(),
            "nothing is asked while the release is still refused"
        );

        sink.stuck = false;
        sink.sent.clear();
        assert_eq!(
            play_cancellable(&mut sink, &click, &[], &held_by_user, &|| false, later()),
            Err(Unplayed {
                error: PlayError::Rejected,
                sent: false
            })
        );
        assert!(asked.get());
        assert_eq!(
            sink.sent,
            [InputStep::Release(Held::Mouse(Button::Left))],
            "the kept release went out and nothing else"
        );
    }

    /// Records whether input was marked as being played when each step went out.
    struct Owned(Vec<bool>);

    impl InputSink for Owned {
        fn send(&mut self, _step: InputStep) -> bool {
            self.0.push(playing());
            true
        }
    }

    #[test]
    fn input_is_marked_as_owned_while_it_is_played_and_released() {
        let mut sink = Owned(Vec::new());
        let stop = Cell::new(false);
        let result = play_cancellable(
            &mut sink,
            &drag_steps((0, 0), (90, 0)),
            &drag_cancel((0, 0)),
            &|| true,
            &|| {
                let stopping = stop.get();
                stop.set(true);
                stopping
            },
            later(),
        );
        assert_eq!(
            result,
            Err(Unplayed {
                error: PlayError::Stopped,
                sent: true
            })
        );
        assert!(!sink.0.is_empty());
        assert!(
            sink.0.iter().all(|&owned| owned),
            "the cancel and the release went out while the player still owned them"
        );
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
