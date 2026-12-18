//! The hands-free microphone: the tray setting that offers it, whether it is open,
//! what it heard and has not run yet, and what the tray shows for it.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// How long after a spoken reply ends the microphone still ignores speech: the
/// reply's own tail is in the room.
pub const REPLY_TAIL: Duration = Duration::from_millis(300);

/// How often the voice is asked while a reply or its tail may still play. A short
/// reply must un-mute as soon as it ends, not when the 8 s watch window fires.
pub const MUTE_POLL: Duration = Duration::from_millis(50);

/// How long a reply that was asked to speak may take to start. SAPI reports no
/// running state until the audio starts, so the mute cannot end before this.
const START_WAIT: Duration = Duration::from_secs(2);

/// How long an ended reply is remembered: an utterance heard during it can be
/// delivered seconds later, still stamped with when it began.
const KEEP_ENDED: Duration = Duration::from_secs(10);

/// One spoken reply and the window its echo is dropped in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reply {
    started: Instant,
    /// The voice was seen speaking. Only a reply that played can be over.
    played: bool,
    /// When the mute ends: the reply's audio end plus the tail, or the start
    /// deadline when the voice never started.
    ended: Option<Instant>,
}

impl Reply {
    fn hears(&self, at: Instant) -> bool {
        at >= self.started && self.ended.is_none_or(|ended| at < ended)
    }

    fn active(&self, now: Instant) -> bool {
        self.ended.is_none_or(|ended| now < ended)
    }
}

/// The mute that keeps the open microphone from hearing Howl's own spoken reply. It
/// follows the voice's real end, not the Esc-twice watch window: a short reply mutes
/// only for as long as it plays. Every reply keeps its own window, so the echo of an
/// earlier one is still dropped while the next one plays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplyMute {
    /// Newest last. Ended replies are kept for a while, then dropped.
    replies: VecDeque<Reply>,
}

impl ReplyMute {
    /// A reply started. Earlier windows are kept: their echoes can still arrive.
    pub fn started(&mut self, now: Instant) {
        if let Some(last) = self.replies.back_mut()
            && last.ended.is_none()
        {
            // The new reply cuts the old one off: its audio ended at the latest now.
            last.played = true;
            last.ended = Some(now + REPLY_TAIL);
        }
        self.replies.push_back(Reply {
            started: now,
            played: false,
            ended: None,
        });
        self.forget_old(now);
    }

    /// The voice's state now, from the speech engine.
    pub fn poll(&mut self, now: Instant, speaking: bool) {
        let ended = self.replies.back().is_none_or(|last| last.ended.is_some());
        if ended {
            // Speaking again after the last reply ended is a new one: SAPI can start
            // a sentence the tray never asked for (a queued reply, a sound).
            if speaking {
                self.replies.push_back(Reply {
                    started: now,
                    played: true,
                    ended: None,
                });
            }
        } else {
            let last = self.replies.back_mut().expect("a reply is playing");
            if speaking {
                last.played = true;
            } else if last.played {
                last.ended = Some(now + REPLY_TAIL);
            } else if now >= last.started + START_WAIT {
                // The voice never started: end it there, tail included, so the mute
                // cannot run forever.
                last.ended = Some(last.started + START_WAIT + REPLY_TAIL);
            }
        }
        self.forget_old(now);
    }

    /// The reply was silenced: replies were turned off, or a stop key cut it.
    pub fn silenced(&mut self, now: Instant) {
        if let Some(last) = self.replies.back_mut()
            && last.ended.is_none()
        {
            last.ended = Some(now + REPLY_TAIL);
        }
        self.forget_old(now);
    }

    /// Whether speech heard at `at` is Howl's own reply coming back. Windows are
    /// kept after they pass, so speech captured during one is still known to be.
    pub fn muted_at(&self, at: Instant) -> bool {
        self.replies.iter().any(|reply| reply.hears(at))
    }

    /// Whether the voice may still speak or its tail is still running, for the timer.
    pub fn active(&self, now: Instant) -> bool {
        self.replies.iter().any(|reply| reply.active(now))
    }

    /// How long to wait before asking the voice again, or nothing when it is over and
    /// the poll timer can stop.
    pub fn poll_in(&self, now: Instant) -> Option<Duration> {
        self.active(now).then_some(MUTE_POLL)
    }

    fn forget_old(&mut self, now: Instant) {
        self.replies
            .retain(|reply| reply.ended.is_none_or(|ended| ended + KEEP_ENDED > now));
    }
}

/// Start the mute for a reply that is about to be spoken, and give the poll it needs.
/// Every reply starts here, whether it is said through `App::say` or from inside a
/// dialog like the saved-task delete prompt.
pub fn reply_started(mute: &mut ReplyMute, now: Instant) -> Option<Duration> {
    mute.started(now);
    mute.poll_in(now)
}

/// "Hands-free mic" in the tray menu, and the microphone it opens on a tap of the
/// shortcut. Off by default; the setting is saved, the open microphone is not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenMic {
    enabled: bool,
    open: bool,
    /// Which open-mic session this is: it changes each time the mic opens, so speech
    /// the listener heard before a close can be told from speech of a later session.
    session: u64,
    /// Utterances heard but not run yet, oldest first.
    waiting: VecDeque<String>,
}

impl OpenMic {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            open: false,
            session: 0,
            waiting: VecDeque::new(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The menu item: offer hands-free input or not. Turning it off closes the mic.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.stopped();
        }
    }

    /// A tap of the shortcut: open the microphone, or close it. Does nothing while the
    /// setting is off, so a tap still opens the typed box and push-to-talk is unchanged.
    pub fn toggle(&mut self) {
        if self.enabled {
            self.open = !self.open;
            if self.open {
                self.session += 1;
            }
        }
    }

    /// The open session's number, stamped on what the listener hears from now on.
    pub fn session(&self) -> u64 {
        self.session
    }

    /// Whether an utterance stamped `session` still belongs to the open microphone.
    /// Speech heard before a close is never run, even if it is read after a reopen.
    pub fn accepts(&self, session: u64) -> bool {
        self.open && session == self.session
    }

    /// Esc twice, the Stop bar or a spoken stop: the microphone closes, what it heard
    /// but had not run is forgotten, and the setting stays on.
    pub fn stopped(&mut self) {
        self.open = false;
        self.waiting.clear();
    }

    /// A complete utterance waits its turn instead of being dropped while a command runs.
    pub fn queue(&mut self, text: String) {
        self.waiting.push_back(text);
    }

    /// The next utterance to run, if nothing else runs.
    pub fn next(&mut self, command_active: bool) -> Option<String> {
        if command_active {
            return None;
        }
        self.waiting.pop_front()
    }

    /// The microphone failed on its own. With a command running the failure is that
    /// command's business; otherwise the microphone closes and this is what the tray
    /// says about it.
    pub fn failed(&mut self, command_active: bool) -> Option<&'static str> {
        if command_active || !self.open {
            return None;
        }
        self.stopped();
        Some("The microphone stopped. Hands-free is off.")
    }

    /// Whether Esc twice is watched: while a command can be stopped, or while the
    /// microphone is open on its own.
    pub fn watches_stop(&self, stop_applies: bool) -> bool {
        stop_applies || self.open
    }

    /// The tray icon's tooltip.
    pub fn tooltip(&self, hotkey: bool) -> &'static str {
        if self.open {
            "Howl is listening"
        } else if hotkey {
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk"
        } else {
            "Howl"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn hands_free_mic_is_off_on_a_fresh_install() {
        let mic = OpenMic::new(Settings::default().hands_free);
        assert!(!mic.enabled());
        assert!(!mic.is_open());
        assert_eq!(
            mic.tooltip(true),
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk"
        );
    }

    #[test]
    fn push_to_talk_is_unchanged_when_hands_free_is_off() {
        let mut mic = OpenMic::new(false);
        mic.toggle();
        assert!(!mic.is_open(), "a tap still opens the typed box instead");
        assert!(
            !mic.watches_stop(false),
            "no Esc-twice watch is added for a mic that never opened"
        );
        assert_eq!(
            mic.tooltip(true),
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk",
            "the tray tip is push-to-talk's"
        );
    }

    #[test]
    fn a_tap_opens_and_closes_the_mic_when_hands_free_is_on() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        assert!(mic.is_open());
        mic.toggle();
        assert!(!mic.is_open());
        assert!(mic.enabled(), "closing the mic keeps the setting");
    }

    #[test]
    fn the_tray_says_howl_is_listening_while_the_mic_is_open() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        assert_eq!(mic.tooltip(true), "Howl is listening");
        mic.stopped();
        assert_eq!(
            mic.tooltip(true),
            "Howl · Ctrl+Alt+Space: tap to type, hold to talk"
        );
    }

    #[test]
    fn esc_twice_closes_the_open_mic() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        assert!(
            mic.watches_stop(false),
            "Esc twice is watched with only the mic open"
        );
        mic.stopped();
        assert!(!mic.is_open(), "the stop closed the mic");
        assert!(!mic.watches_stop(false), "and the watch went with it");
        assert!(mic.enabled(), "the setting stays on");

        // While a command runs the watch is there anyway, and a stop still closes the
        // mic it was opened from.
        mic.toggle();
        assert!(mic.watches_stop(true));
        mic.stopped();
        assert!(!mic.is_open());
    }

    #[test]
    fn a_failed_microphone_closes_the_mic_and_says_so() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        assert_eq!(
            mic.failed(false),
            Some("The microphone stopped. Hands-free is off.")
        );
        assert!(!mic.is_open(), "the failed mic is closed");
        mic.toggle();
        assert_eq!(mic.failed(true), None, "a running command owns the failure");
        assert!(mic.is_open(), "and the mic stays open for it");
    }

    #[test]
    fn an_utterance_sent_before_esc_twice_never_runs() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        // The listener heard this while the mic was open, but the tray reads it only
        // after Esc twice closed the mic and a push-to-talk command started.
        let heard = mic.session();
        mic.stopped();
        assert!(!mic.accepts(heard), "a closed mic takes nothing");
        // Even a quick reopen is a new session, and the old speech is not in it.
        mic.toggle();
        assert!(!mic.accepts(heard));
        assert!(
            mic.accepts(mic.session()),
            "the new session takes its own speech"
        );
    }

    #[test]
    fn idle_then_utterance_in_one_drain_never_runs() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        let heard = mic.session();
        // Idle closes the mic; the utterance that follows in the same drain is stale.
        mic.stopped();
        assert!(!mic.accepts(heard));
    }

    #[test]
    fn open_mic_ignores_speech_while_a_reply_plays() {
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(100), true);
        assert!(mute.muted_at(start + Duration::from_millis(100)));
        assert!(mute.muted_at(start + Duration::from_secs(2)));
    }

    #[test]
    fn open_mic_takes_instructions_again_after_the_reply() {
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(100), true);
        mute.poll(start + Duration::from_millis(300), false);
        assert!(mute.muted_at(start + Duration::from_millis(500)));
        assert!(!mute.muted_at(start + Duration::from_millis(700)));
    }

    #[test]
    fn a_short_reply_mutes_only_until_it_ends() {
        // "Done." ends at 800 ms: 300 ms of tail covers the room, then a user
        // instruction at 1.3 s is heard.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(100), true);
        mute.poll(start + Duration::from_millis(800), false);
        assert!(mute.muted_at(start + Duration::from_millis(1099)));
        assert!(!mute.muted_at(start + Duration::from_millis(1300)));
    }

    #[test]
    fn a_short_reply_unmutes_soon_after_it_ends() {
        // "Done." plays from 100 ms to 800 ms. Asked every MUTE_POLL, the mute sees the
        // end at 850 ms and is over at 1.15 s; on the 8 s watch window the poll would
        // come too late and an instruction at 1.2 s would be dropped.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        assert_eq!(mute.poll_in(start), None, "nothing plays before a reply");
        mute.started(start);
        let mut now = start;
        while let Some(after) = mute.poll_in(now) {
            assert!(after <= MUTE_POLL, "a short wait, got {after:?}");
            now += after;
            assert!(
                now <= start + Duration::from_millis(1200),
                "the poll stops once the tail is over, still asking at {now:?}"
            );
            mute.poll(now, now < start + Duration::from_millis(800));
        }
        assert!(!mute.muted_at(start + Duration::from_millis(1200)));
    }

    #[test]
    fn two_replies_keep_both_mute_windows() {
        // Reply 1 plays 0-0.8 s and reply 2 starts at 1.5 s.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(100), true);
        mute.poll(start + Duration::from_millis(800), false);
        mute.started(start + Duration::from_millis(1500));
        mute.poll(start + Duration::from_millis(1600), true);
        // Reply 1's echo, delivered late, is still inside its own window.
        assert!(mute.muted_at(start + Duration::from_millis(500)));
        // A real instruction between the replies is not.
        assert!(!mute.muted_at(start + Duration::from_millis(1200)));
    }

    #[test]
    fn the_delete_prompt_mutes_the_open_mic() {
        // The delete prompt is spoken from inside its dialog, through the same
        // reply_started as any other reply: what the room hears of it is dropped even
        // after the dialog closes.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        assert!(
            reply_started(&mut mute, start).is_some(),
            "the poll is armed"
        );
        mute.poll(start + Duration::from_millis(400), true);
        let heard = start + Duration::from_millis(300);
        mute.poll(start + Duration::from_millis(900), false);
        assert!(mute.muted_at(heard));
    }

    #[test]
    fn a_reply_that_starts_late_is_still_muted() {
        // SAPI reports 0 ("waiting to speak") for 600 ms before the audio starts, and
        // the reply plays until 1.4 s.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(50), false);
        // The sound began just before the poll that first saw the voice.
        let began_before_the_poll = start + Duration::from_millis(600);
        mute.poll(start + Duration::from_millis(620), true);
        assert!(
            mute.muted_at(began_before_the_poll),
            "the early 0 state did not end the mute"
        );
        assert!(
            mute.muted_at(start + Duration::from_millis(700)),
            "began while it played"
        );
        mute.poll(start + Duration::from_millis(1400), false);
        assert!(
            !mute.muted_at(start + Duration::from_millis(1800)),
            "after its tail"
        );
    }

    #[test]
    fn a_reply_that_never_starts_unmutes_after_2s() {
        // SAPI stays at 0: the reply is taken as over at 2 s, plus its tail.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(50), false);
        mute.poll(start + Duration::from_millis(2000), false);
        assert!(
            mute.muted_at(start + Duration::from_millis(1500)),
            "still waiting for it"
        );
        assert!(
            !mute.muted_at(start + Duration::from_millis(2500)),
            "given up by then"
        );
    }

    #[test]
    fn speech_in_the_tail_after_a_reply_is_dropped() {
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(100), true);
        mute.poll(start + Duration::from_millis(800), false);
        assert!(mute.muted_at(start + Duration::from_millis(900)));
        assert!(mute.muted_at(start + Duration::from_millis(1050)));
        assert!(!mute.muted_at(start + Duration::from_millis(1150)));
    }

    #[test]
    fn speech_heard_during_a_reply_never_runs_later() {
        // Captured at 500 ms, while the reply played, and only delivered at 2 s.
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        let heard = start + Duration::from_millis(500);
        mute.poll(start + Duration::from_millis(100), true);
        mute.poll(start + Duration::from_millis(800), false);
        assert!(mute.muted_at(heard));
        assert!(!mute.muted_at(start + Duration::from_secs(2)));
    }

    #[test]
    fn turning_replies_off_mid_reply_keeps_the_tail() {
        let start = Instant::now();
        let mut mute = ReplyMute::default();
        mute.started(start);
        mute.poll(start + Duration::from_millis(400), true);
        mute.silenced(start + Duration::from_millis(500));
        assert!(mute.muted_at(start + Duration::from_millis(600)));
        assert!(!mute.muted_at(start + Duration::from_millis(900)));
    }

    #[test]
    fn speech_queued_before_the_mic_closes_never_runs() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        mic.queue("click Save".into());
        mic.stopped();
        assert_eq!(mic.next(false), None);
        assert_eq!(mic.next(false), None);
    }

    #[test]
    fn a_second_utterance_after_a_result_is_not_dropped() {
        let mut mic = OpenMic::new(true);
        mic.toggle();
        mic.queue("click Save".into());
        mic.queue("click Cancel".into());
        assert_eq!(mic.next(true), None, "a running command keeps them queued");
        assert_eq!(mic.next(false), Some("click Save".into()));
        assert_eq!(mic.next(false), Some("click Cancel".into()));
    }
}
