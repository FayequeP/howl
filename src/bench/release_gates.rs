#[allow(unsafe_code)]
mod memory;

use std::{
    env, fs,
    io::{self, Read},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    safety::FixedPolicy,
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::{EventVerifier, contract::Verification},
    voice::{
        PcmCapture, PushToTalk, SAMPLE_RATE,
        contract::{VoiceInput, VoiceUnavailable},
        windows::Vosk,
    },
};

use self::memory::{Memory, process_memory};
use super::runner::nearest_rank;

const CHUNK_SAMPLES: usize = SAMPLE_RATE as usize / 10;
const MAX_SAMPLES: usize = SAMPLE_RATE as usize * 30;
const TARGET: ElementRef = ElementRef { snapshot: 1, id: 1 };

#[derive(Serialize)]
pub struct Limits {
    pub dispatch_p95_us: u128,
    pub verified_p95_us: u128,
    pub peak_working_set_bytes: u64,
    pub peak_private_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            dispatch_p95_us: 500_000,
            verified_p95_us: 800_000,
            peak_working_set_bytes: 360 * 1024 * 1024,
            peak_private_bytes: 450 * 1024 * 1024,
        }
    }
}

pub struct Config<'a> {
    pub dll: &'a Path,
    pub model: &'a Path,
    pub pcm: &'a Path,
    pub last_spoken_sample: usize,
    pub release_sample: Option<usize>,
    pub warmup_runs: usize,
    pub runs: usize,
    pub limits: Limits,
}

#[derive(Serialize)]
pub struct Report {
    schema_version: u32,
    os: &'static str,
    arch: &'static str,
    workload: &'static str,
    sample_rate_hz: u32,
    audio_samples: usize,
    last_spoken_sample: usize,
    release_sample: usize,
    warmup_runs: usize,
    failed_warmups: usize,
    measured_runs: usize,
    dispatch: Distribution,
    verified: Distribution,
    speech_to_release: Distribution,
    release_to_dispatch: Distribution,
    release_to_verified: Distribution,
    samples: Vec<Sample>,
    memory: Memory,
    limits: Limits,
    gates: Gates,
    pub passed: bool,
}

#[derive(Serialize)]
struct Sample {
    dispatch_us: Option<u128>,
    verified_us: Option<u128>,
    speech_to_release_us: Option<u128>,
    release_to_dispatch_us: Option<u128>,
    release_to_verified_us: Option<u128>,
    failure: Option<String>,
}

#[derive(Serialize)]
struct Distribution {
    count: usize,
    min_us: Option<u128>,
    p50_us: Option<u128>,
    p95_us: Option<u128>,
    max_us: Option<u128>,
}

impl Distribution {
    fn new(values: impl Iterator<Item = u128>) -> Self {
        let mut sorted: Vec<_> = values.collect();
        sorted.sort_unstable();
        Self {
            count: sorted.len(),
            min_us: sorted.first().copied(),
            p50_us: nearest_rank(&sorted, 50),
            p95_us: nearest_rank(&sorted, 95),
            max_us: sorted.last().copied(),
        }
    }
}

#[derive(Serialize)]
struct Gates {
    all_runs_verified: bool,
    dispatch_p95: bool,
    verified_p95: bool,
    peak_working_set: bool,
    peak_private: bool,
}

impl Report {
    fn new(
        config: Config<'_>,
        audio_samples: usize,
        failed_warmups: usize,
        samples: Vec<Sample>,
        memory: Memory,
    ) -> Self {
        let dispatch = Distribution::new(samples.iter().filter_map(|s| s.dispatch_us));
        let verified = Distribution::new(samples.iter().filter_map(|s| s.verified_us));
        let speech_to_release =
            Distribution::new(samples.iter().filter_map(|s| s.speech_to_release_us));
        let release_to_dispatch =
            Distribution::new(samples.iter().filter_map(|s| s.release_to_dispatch_us));
        let release_to_verified =
            Distribution::new(samples.iter().filter_map(|s| s.release_to_verified_us));
        let limits = config.limits;
        let gates = Gates {
            all_runs_verified: failed_warmups == 0 && verified.count == config.runs,
            dispatch_p95: dispatch.p95_us.is_some_and(|p| p <= limits.dispatch_p95_us),
            verified_p95: verified.p95_us.is_some_and(|p| p <= limits.verified_p95_us),
            peak_working_set: memory.peak_working_set_bytes <= limits.peak_working_set_bytes,
            peak_private: memory.peak_private_bytes <= limits.peak_private_bytes,
        };
        let passed = gates.all_runs_verified
            && gates.dispatch_p95
            && gates.verified_p95
            && gates.peak_working_set
            && gates.peak_private;
        Self {
            schema_version: 2,
            os: env::consts::OS,
            arch: env::consts::ARCH,
            workload: "click_save_fixture",
            sample_rate_hz: SAMPLE_RATE,
            audio_samples,
            last_spoken_sample: config.last_spoken_sample,
            release_sample: config.release_sample.unwrap_or(audio_samples),
            warmup_runs: config.warmup_runs,
            failed_warmups,
            measured_runs: samples.len(),
            dispatch,
            verified,
            speech_to_release,
            release_to_dispatch,
            release_to_verified,
            samples,
            memory,
            limits,
            gates,
            passed,
        }
    }
}

pub fn run(config: Config<'_>) -> Result<Report, Box<dyn std::error::Error>> {
    if config.warmup_runs == 0 || config.runs == 0 {
        return Err("release gates require at least one warm-up and measured run".into());
    }
    let pcm = read_pcm(config.pcm)?;
    if !(1..=pcm.len()).contains(&config.last_spoken_sample) {
        return Err("last spoken sample must be a 1-based index within the PCM file".into());
    }
    let end = config.release_sample.unwrap_or(pcm.len());
    if !(config.last_spoken_sample..=pcm.len()).contains(&end) {
        return Err(
            "release sample must be between the last spoken sample and the end of the PCM file"
                .into(),
        );
    }
    let decoder = Vosk::load(config.dll, config.model)?;
    let mut voice = PushToTalk::new(Replay::new(&pcm[..end]), decoder);
    let mut measure = || sample(&mut voice, end, config.last_spoken_sample);
    let failed_warmups = std::iter::repeat_with(&mut measure)
        .take(config.warmup_runs)
        .filter(|sample| sample.failure.is_some())
        .count();
    let samples = std::iter::repeat_with(measure).take(config.runs).collect();
    Ok(Report::new(
        config,
        pcm.len(),
        failed_warmups,
        samples,
        process_memory()?,
    ))
}

fn read_pcm(path: &Path) -> io::Result<Vec<i16>> {
    let max_bytes = MAX_SAMPLES * 2;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.starts_with(b"RIFF")
        || bytes.is_empty()
        || bytes.len() > max_bytes
        || !bytes.len().is_multiple_of(2)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected up to 30 s of headerless 16 kHz mono signed 16-bit little-endian PCM",
        ));
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect())
}

fn audio_time(samples: usize) -> Duration {
    Duration::from_nanos(samples as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE))
}

fn wait_until(deadline: Instant) {
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        thread::sleep(remaining);
    }
}

struct Replay<'a> {
    pcm: &'a [i16],
    offset: usize,
}

impl<'a> Replay<'a> {
    fn new(pcm: &'a [i16]) -> Self {
        Self { pcm, offset: 0 }
    }
}

impl PcmCapture for Replay<'_> {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.offset = 0;
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        let end = (self.offset + CHUNK_SAMPLES).min(self.pcm.len());
        let chunk = &self.pcm[self.offset..end];
        self.offset = end;
        Ok((!chunk.is_empty()).then(|| chunk.to_vec()))
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        Ok(())
    }

    fn discard(&mut self) {}
}

fn sample(
    voice: &mut PushToTalk<Replay<'_>, Vosk>,
    end_sample: usize,
    last_spoken_sample: usize,
) -> Sample {
    if let Err(error) = voice.press_to_talk() {
        return no_action(error.to_string());
    }
    let start = Instant::now();
    for offset in (CHUNK_SAMPLES..end_sample).step_by(CHUNK_SAMPLES) {
        wait_until(start + audio_time(offset));
        if let Err(error) = voice.poll_partial() {
            return no_action(error.to_string());
        }
    }
    wait_until(start + audio_time(end_sample));
    let last_spoken = start + audio_time(last_spoken_sample);
    let released = Instant::now();
    let mut sample = match voice.release_and_transcribe() {
        Ok(Some(text)) => execute(&text, last_spoken, released),
        Ok(None) => no_action("no final transcript".into()),
        Err(error) => no_action(error.to_string()),
    };
    sample.speech_to_release_us = Some((released - last_spoken).as_micros());
    sample
}

fn no_action(failure: String) -> Sample {
    Sample {
        dispatch_us: None,
        verified_us: None,
        speech_to_release_us: None,
        release_to_dispatch_us: None,
        release_to_verified_us: None,
        failure: Some(failure),
    }
}

fn execute(text: &str, last_spoken: Instant, released: Instant) -> Sample {
    let snapshot = Snapshot {
        version: TARGET.snapshot,
        quality: TreeQuality::Usable,
        elements: vec![Element {
            reference: TARGET,
            role: Role::Button,
            name: "Save".into(),
        }],
    };
    let mut events = FixtureUi::default();
    let mut actions = TimedExecutor {
        fixture: FixtureExecutor::new(snapshot.clone(), events.event_sink()),
        first_dispatch: None,
        intended_action: false,
    };
    let outcome = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    }
    .run_step(text, Duration::from_millis(200));
    let finished = Instant::now();
    let verified =
        actions.intended_action && outcome == StepOutcome::Completed(Verification::Verified);
    Sample {
        dispatch_us: actions
            .first_dispatch
            .map(|at| (at - last_spoken).as_micros()),
        verified_us: verified.then(|| (finished - last_spoken).as_micros()),
        speech_to_release_us: Some((released - last_spoken).as_micros()),
        release_to_dispatch_us: actions.first_dispatch.map(|at| (at - released).as_micros()),
        release_to_verified_us: verified.then(|| (finished - released).as_micros()),
        failure: (!verified).then(|| {
            if !actions.intended_action && actions.first_dispatch.is_some() {
                "dispatched an action other than Invoke Save".into()
            } else {
                format!("{outcome:?}")
            }
        }),
    }
}

struct TimedExecutor {
    fixture: FixtureExecutor,
    first_dispatch: Option<Instant>,
    intended_action: bool,
}

impl ActionExecutor for TimedExecutor {
    fn is_simulated(&self) -> bool {
        self.fixture.is_simulated()
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.first_dispatch.get_or_insert_with(Instant::now);
        self.intended_action = action.target == TARGET && action.operation == Operation::Invoke;
        self.fixture.execute(action, route)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_only_sorted_measured_samples_with_nearest_rank_percentiles() {
        let stats = Distribution::new((1..=21).rev());
        assert_eq!(stats.count, 21);
        assert_eq!(stats.min_us, Some(1));
        assert_eq!(stats.p50_us, Some(11));
        assert_eq!(stats.p95_us, Some(20));
        assert_eq!(stats.max_us, Some(21));
        assert_eq!(Distribution::new(std::iter::empty()).p95_us, None);
    }

    fn report(limits: Limits, sample: Sample, failed_warmups: usize) -> Report {
        Report::new(
            Config {
                dll: Path::new(""),
                model: Path::new(""),
                pcm: Path::new(""),
                last_spoken_sample: 8_000,
                release_sample: Some(8_800),
                warmup_runs: 5,
                runs: 1,
                limits,
            },
            9_600,
            failed_warmups,
            vec![sample],
            Memory {
                working_set_bytes: 1,
                peak_working_set_bytes: 2,
                private_bytes: 3,
                peak_private_bytes: 4,
            },
        )
    }

    fn verified_sample() -> Sample {
        Sample {
            dispatch_us: Some(10),
            verified_us: Some(20),
            speech_to_release_us: Some(8),
            release_to_dispatch_us: Some(2),
            release_to_verified_us: Some(12),
            failure: None,
        }
    }

    #[test]
    fn default_report_limits_match_the_release_budgets() {
        let report = report(Limits::default(), verified_sample(), 0);
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(
            json["limits"],
            serde_json::json!({
                "dispatch_p95_us": 500_000,
                "verified_p95_us": 800_000,
                "peak_working_set_bytes": 377_487_360,
                "peak_private_bytes": 471_859_200,
            })
        );
    }

    #[test]
    fn json_contains_explicit_units_schema_and_gate_decisions() {
        let report = report(
            Limits {
                dispatch_p95_us: 10,
                verified_p95_us: 20,
                peak_working_set_bytes: 2,
                peak_private_bytes: 4,
            },
            verified_sample(),
            0,
        );
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["schema_version"], 2);
        assert_eq!(json["warmup_runs"], 5);
        assert_eq!(json["measured_runs"], 1);
        assert_eq!(json["last_spoken_sample"], 8_000);
        assert_eq!(json["release_sample"], 8_800);
        assert_eq!(json["dispatch"]["p95_us"], 10);
        assert_eq!(json["verified"]["p95_us"], 20);
        assert_eq!(json["speech_to_release"]["p95_us"], 8);
        assert_eq!(json["release_to_dispatch"]["p95_us"], 2);
        assert_eq!(json["release_to_verified"]["p95_us"], 12);
        assert_eq!(json["memory"]["peak_working_set_bytes"], 2);
        assert_eq!(json["memory"]["peak_private_bytes"], 4);
        assert_eq!(json["samples"][0]["dispatch_us"], 10);
        assert_eq!(json["gates"]["all_runs_verified"], true);
        assert_eq!(json["passed"], true);
    }

    #[test]
    fn fails_limits_and_never_passes_by_dropping_unverified_runs() {
        let exceeded = report(
            Limits {
                dispatch_p95_us: 9,
                verified_p95_us: 19,
                peak_working_set_bytes: 1,
                peak_private_bytes: 3,
            },
            verified_sample(),
            0,
        );
        assert!(!exceeded.passed);
        assert!(!exceeded.gates.dispatch_p95);
        assert!(!exceeded.gates.verified_p95);
        assert!(!exceeded.gates.peak_working_set);
        assert!(!exceeded.gates.peak_private);
        assert!(!report(Limits::default(), verified_sample(), 1).passed);
        let missing = report(Limits::default(), no_action("no transcript".into()), 0);
        assert!(!missing.passed);
        let json = serde_json::to_value(&missing).unwrap();
        assert_eq!(json["verified"]["count"], 0);
        assert!(json["verified"]["p95_us"].is_null());
        assert_eq!(json["samples"][0]["failure"], "no transcript");
    }

    #[test]
    fn finished_fixture_action_is_verified_and_unmatched_input_never_dispatches() {
        let released = Instant::now();
        let last_spoken = released - Duration::from_millis(150);
        let saved = execute("click save", last_spoken, released);
        assert!(saved.failure.is_none());
        assert!(saved.verified_us.unwrap() >= saved.dispatch_us.unwrap());
        assert_eq!(saved.speech_to_release_us, Some(150_000));
        assert_eq!(
            saved.dispatch_us.unwrap() - saved.release_to_dispatch_us.unwrap(),
            150_000
        );
        assert_eq!(
            saved.verified_us.unwrap() - saved.release_to_verified_us.unwrap(),
            150_000
        );
        let unmatched = execute("click missing", last_spoken, released);
        assert_eq!(unmatched.dispatch_us, None);
        assert_eq!(unmatched.verified_us, None);
        assert_eq!(unmatched.release_to_dispatch_us, None);
        assert_eq!(unmatched.release_to_verified_us, None);
        assert_eq!(unmatched.failure.as_deref(), Some("Unmatched"));
    }

    #[test]
    fn audio_endpoint_is_on_the_sample_clock_not_a_chunk_boundary() {
        assert_eq!(audio_time(CHUNK_SAMPLES), Duration::from_millis(100));
        assert_eq!(
            audio_time(CHUNK_SAMPLES + 1),
            Duration::from_nanos(100_062_500)
        );
    }
}
