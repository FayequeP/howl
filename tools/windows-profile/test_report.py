"""Portable checks for joining sampled sessions to independently graded trials."""
import unittest

from report import InputError, percentile, render, summarize

MIB = 1024 ** 2
START = 1_000_000


def role(working_set, cpu_ms, processes=1):
    return {
        "processes": processes, "cpu_ms": cpu_ms, "working_set": working_set * MIB,
        "private_working_set": working_set * MIB // 2, "commit": working_set * MIB // 4,
    }


def session(label="base", started=START, model_from=0, model_mib=1000, seconds=10, **changes):
    """Ten samples a second. Howl uses 10% of one core, the model a whole core."""
    samples = []
    for at in range(0, seconds * 1000 + 1, 100):
        roles = {"howl": role(50, at / 10)}
        if at >= model_from:
            roles["model"] = role(model_mib, at - model_from)
        samples.append({"at_ms": at, "job_cpu_ms": at / 10 + max(0, at - model_from), "roles": roles})
    return {
        "format": 1, "label": label, "session": f"{label}-{started}", "started_unix_ms": started,
        "interval_ms": 100, "machine": {"os_build": "10.0.26100", "logical_cpus": 8, "memory_mib": 16384},
        "ended": "exit", "exit_code": 0, "samples": samples, "profiler_cpu_ms": 200, "unreadable_processes": 0,
        "job": {"cpu_ms": 11_500, "peak_commit": 2000 * MIB, "processes": 3, "unattributed_cpu_ms": 500},
    } | changes


def trial(start, end, verified=True, case="T01", state="warm", label="base", **changes):
    row = {
        "label": label, "case": case, "state": state, "verified": verified,
        "started_unix_ms": START + start, "ended_unix_ms": START + end,
    }
    return row | changes


def group(summary, label="base", state="warm"):
    return summary["groups"][label, state]


class Trials(unittest.TestCase):
    def test_a_trial_gets_the_time_cpu_and_peak_memory_of_its_own_window(self):
        got = group(summarize([session(model_mib=1000)], [trial(2000, 4000)]))
        self.assertEqual(got["elapsed_ms"], {"p50": 2000, "p95": 2000, "max": 2000})
        self.assertAlmostEqual(got["cpu_ms_per_verified"], 2200)
        self.assertEqual(got["peak_working_set"], 1050 * MIB)

    def test_window_edges_between_samples_are_interpolated(self):
        got = group(summarize([session()], [trial(2050, 2150)]))
        self.assertAlmostEqual(got["cpu_ms_per_verified"], 110)

    def test_memory_and_cpu_of_apps_howl_opened_are_not_charged_to_howl(self):
        measured = session()
        for sample in measured["samples"]:
            sample["roles"]["other"] = role(4000, sample["at_ms"] * 5)
        got = group(summarize([measured], [trial(2000, 4000)]))
        self.assertEqual(got["peak_working_set"], 1050 * MIB)
        self.assertAlmostEqual(got["cpu_ms_per_verified"], 2200)

    def test_a_fast_failure_stays_in_the_denominator_and_out_of_the_latency(self):
        got = group(summarize([session()], [trial(1000, 3000), trial(4000, 4100, verified=False)]))
        self.assertEqual((got["verified"], got["attempts"]), (1, 2))
        self.assertEqual(got["elapsed_ms"]["p50"], 2000)
        self.assertAlmostEqual(got["cpu_ms_per_verified"], 2310)

    def test_a_missing_grade_is_not_a_pass(self):
        got = group(summarize([session()], [trial(1000, 3000, verified=None)]))
        self.assertEqual((got["verified"], got["ungraded"], got["attempts"]), (0, 1, 1))
        self.assertIsNone(got["elapsed_ms"])
        self.assertIsNone(got["cpu_ms_per_verified"])

    def test_a_trial_outside_every_session_is_kept_and_reported_as_unmeasured(self):
        summary = summarize([session()], [trial(1000, 3000), trial(9000, 12000)])
        got = group(summary)
        self.assertEqual((got["attempts"], got["unmeasured"]), (2, 1))
        self.assertIsNone(got["cpu_ms_per_verified"])
        self.assertEqual(len(summary["problems"]), 1)

    def test_a_trial_never_borrows_the_session_of_another_label(self):
        summary = summarize([session(label="base")], [trial(1000, 3000, label="new")])
        self.assertEqual(group(summary, label="new")["unmeasured"], 1)

    def test_a_late_first_sample_costs_only_the_trial_that_needed_it(self):
        late = session()
        late["samples"][0]["at_ms"] = 1
        from_launch = trial(0, 3000)
        del from_launch["started_unix_ms"]
        summary = summarize(
            [late, session(label="new", started=START + 20_000)],
            [from_launch, trial(1000, 3000), trial(21_000, 23_000, label="new")],
        )
        self.assertEqual((group(summary)["verified"], group(summary)["unmeasured"]), (2, 1))
        self.assertEqual(group(summary, label="new")["elapsed_ms"]["p50"], 2000)
        self.assertEqual(len(summary["problems"]), 1)
        self.assertIn("trial 1:", summary["problems"][0])

    def test_a_trial_that_fits_two_sessions_is_refused_in_either_order(self):
        sessions = [session(), session(started=START + 200, model_mib=4000)]
        for order in (sessions, sessions[::-1]):
            summary = summarize(order, [trial(1000, 3000)])
            self.assertEqual((group(summary)["verified"], group(summary)["unmeasured"]), (1, 1))
            self.assertIsNone(group(summary)["peak_working_set"])
            self.assertIn("trial 1: more than one session", summary["problems"][0])

    def test_a_late_first_sample_does_not_hand_the_trial_to_an_overlapping_session(self):
        late = session()
        late["samples"][0]["at_ms"] = 1
        row = trial(0, 3000)
        del row["started_unix_ms"]
        summary = summarize([late, session(started=START + 200, model_mib=4000)], [row])
        self.assertEqual(group(summary)["unmeasured"], 1)
        self.assertIsNone(group(summary)["peak_working_set"])

    def test_a_trial_that_fits_one_of_two_overlapping_sessions_is_measured(self):
        sessions = [session(), session(started=START + 5000, model_mib=4000)]
        for order in (sessions, sessions[::-1]):
            summary = summarize(order, [trial(1000, 3000)])
            self.assertEqual(group(summary)["peak_working_set"], 1050 * MIB)
            self.assertEqual(summary["problems"], [])

    def test_leaving_out_the_start_measures_from_the_launch(self):
        row = trial(0, 3000, state="cold")
        del row["started_unix_ms"]
        got = group(summarize([session(model_from=500)], [row]), state="cold")
        self.assertEqual(got["elapsed_ms"]["p50"], 3000)

    def test_cold_with_the_model_already_running_is_a_problem(self):
        summary = summarize([session()], [trial(2000, 4000, state="cold")])
        self.assertIn("model was already running", summary["problems"][0])

    def test_warm_before_the_model_started_is_a_problem(self):
        summary = summarize([session(model_from=3000)], [trial(2000, 4000, state="warm")])
        self.assertIn("model was not running", summary["problems"][0])

    def test_warm_without_any_model_in_the_session_is_fine(self):
        summary = summarize([session(model_from=99_999)], [trial(2000, 4000)])
        self.assertEqual(summary["problems"], [])

    def test_idle_windows_report_memory_and_are_not_attempts(self):
        idle = trial(5000, 9000, state="idle", case="after-task")
        del idle["verified"]
        summary = summarize([session()], [trial(1000, 3000), idle])
        self.assertEqual(group(summary)["attempts"], 1)
        got = summary["idle"]["base", "after-task"]
        self.assertEqual(got["working_set"], 1050 * MIB)
        self.assertAlmostEqual(got["cpu_percent_of_one_core"], 110)


def released_and_restarted():
    """The model runs from 0.5 to 4 s, its process is gone until 6.5 s, and a new one takes over."""
    measured = session()
    for sample in measured["samples"]:
        at = sample["at_ms"]
        running = 500 <= at < 4000 or at >= 6500
        used = min(max(0, at - 500), 3500) + max(0, at - 6500)
        sample["roles"]["model"] = role(1000 * running, used, processes=int(running))
    return measured


class Restarts(unittest.TestCase):
    """An idle model server is stopped and later replaced by a new process."""

    def problems(self, *rows, measured=None):
        return summarize([measured or released_and_restarted()], list(rows))["problems"]

    def test_first_warm_and_after_idle_runs_are_each_measured_as_labelled(self):
        summary = summarize([released_and_restarted()], [
            trial(0, 2000, state="cold"), trial(2000, 3000), trial(4500, 5500, state="idle", case="released"),
            trial(6000, 8000, state="after_idle"), trial(8000, 9000),
        ])
        self.assertEqual(summary["problems"], [])
        self.assertEqual(
            {state: (g["attempts"], g["elapsed_ms"]["p50"]) for (_, state), g in summary["groups"].items()},
            {"cold": (1, 2000), "warm": (2, 1000), "after_idle": (1, 2000)},
        )
        self.assertAlmostEqual(group(summary, state="cold")["cpu_ms_per_verified"], 1700)
        self.assertAlmostEqual(group(summary, state="after_idle")["cpu_ms_per_verified"], 1700)
        self.assertEqual(group(summary, state="after_idle")["peak_working_set"], 1050 * MIB)
        self.assertEqual(summary["idle"]["base", "released"]["working_set"], 50 * MIB)

    def test_cold_after_the_model_already_ran_and_stopped_is_a_problem(self):
        problems = self.problems(trial(0, 2000, state="cold"), trial(6000, 8000, state="cold"))
        self.assertEqual(problems, ["trial 2: marked cold, but the model already ran earlier in the session"])

    def test_after_idle_before_the_model_ever_ran_is_a_problem(self):
        problems = self.problems(trial(0, 2000, state="after_idle"), trial(6000, 8000, state="after_idle"))
        self.assertEqual(problems, ["trial 1: marked after_idle, but the model had not run yet"])

    def test_warm_while_the_model_is_stopped_is_a_problem(self):
        problems = self.problems(trial(6000, 8000))
        self.assertEqual(problems, ["trial 1: marked warm, but the model was not running"])

    def test_after_idle_with_the_process_still_there_is_not_contradicted(self):
        self.assertEqual(self.problems(trial(6000, 8000, state="after_idle"), measured=session()), [])

    def test_after_idle_without_any_model_in_the_session_is_fine(self):
        measured = session(model_from=99_999)
        self.assertEqual(self.problems(trial(6000, 8000, state="after_idle"), measured=measured), [])


class IdleRelease(unittest.TestCase):
    """A restart after a long pause is after_idle only if the old process stayed until idle released it."""

    def stopped(self, stop_after_use, hole=None):
        stop = 3000 + stop_after_use
        measured = session(seconds=340, model_from=500)
        for sample in measured["samples"]:
            at = sample["at_ms"]
            if stop <= at < 330_500:
                sample["roles"]["model"] = role(0, at, processes=0)
        if hole:
            measured["samples"] = [s for s in measured["samples"] if not hole[0] <= s["at_ms"] < hole[1]]
        return measured

    def problems(self, stop_after_use, **changes):
        rows = [trial(0, 3000, state="cold"), trial(330_000, 332_000, state="after_idle", model_expected=True)]
        return summarize([self.stopped(stop_after_use, **changes)], rows)["problems"]

    def test_a_process_that_ended_soon_after_its_last_use_contradicts_after_idle(self):
        self.assertEqual(
            self.problems(30_000),
            ["trial 2: marked after_idle, but the model stopped less than four minutes after its last use"],
        )
        self.assertEqual(self.problems(239_900), self.problems(30_000))

    def test_a_process_that_ended_after_the_idle_floor_is_fine(self):
        self.assertEqual(self.problems(240_000), [])
        self.assertEqual(self.problems(300_000), [])

    def test_a_sample_hole_through_the_release_is_not_evidence_of_an_early_exit(self):
        self.assertEqual(self.problems(300_000, hole=(4000, 310_000)), [])

    def test_after_idle_written_without_the_model_mark_is_judged_as_before(self):
        rows = [trial(0, 3000, state="cold"), trial(330_000, 332_000, state="after_idle")]
        self.assertEqual(summarize([self.stopped(30_000)], rows)["problems"], [])


class RealLoads(unittest.TestCase):
    """The samples show when a model process ran, whatever the trial says."""

    def problems(self, start, end, state, measured=None):
        return summarize([measured or released_and_restarted()], [trial(start, end, state=state)])["problems"]

    def test_a_load_that_no_model_process_backs_up_is_a_problem(self):
        self.assertEqual(
            self.problems(100, 300, "cold"), ["trial 1: marked cold, but no model ran in its window"],
        )
        self.assertEqual(
            self.problems(4500, 5500, "after_idle"), ["trial 1: marked after_idle, but no model ran in its window"],
        )

    def test_a_load_the_runner_saw_and_no_sample_did_is_unmeasured_and_a_problem(self):
        for state in ("cold", "after_idle"):
            for measured in (session(model_from=99_999), released_and_restarted()):
                with self.subTest(state=state):
                    row = trial(4500, 5500, state=state)
                    summary = summarize([measured], [row | {"model_expected": True}])
                    got = group(summary, state=state)
                    self.assertEqual((got["verified"], got["unmeasured"]), (1, 1))
                    self.assertIsNone(got["cpu_ms_per_verified"])
                    self.assertIsNone(got["peak_working_set"])
                    self.assertEqual(
                        summary["problems"],
                        [f"trial 1: marked {state}, but no model process was seen in its window"],
                    )

    def test_a_load_that_was_expected_and_seen_is_measured(self):
        summary = summarize([released_and_restarted()], [
            trial(0, 2000, state="cold", model_expected=True), trial(6000, 8000, state="after_idle", model_expected=True),
        ])
        self.assertEqual(summary["problems"], [])
        self.assertEqual(group(summary, state="cold")["peak_working_set"], 1050 * MIB)

    def test_a_trial_that_does_not_expect_a_model_needs_none_in_the_session(self):
        for state in ("cold", "warm", "after_idle", "no_model"):
            self.assertEqual(self.problems(1000, 2000, state, session(model_from=99_999)), [])

    def test_a_model_that_starts_in_an_attempt_said_to_need_none_is_a_problem(self):
        self.assertEqual(
            self.problems(100, 2000, "no_model"),
            ["trial 1: marked no_model, but the model started in its window"],
        )
        self.assertEqual(self.problems(4500, 5500, "no_model"), [])
        self.assertEqual(self.problems(1000, 2000, "no_model", session(model_from=99_999)), [])
        self.assertEqual(self.problems(1000, 2000, "no_model"), [], "it may have released the model and stayed")

    def test_an_attempt_whose_model_state_is_unknown_is_measured_and_a_problem(self):
        summary = summarize([session()], [trial(1000, 3000, state="unknown")])
        self.assertEqual(group(summary, state="unknown")["unmeasured"], 0)
        self.assertEqual(summary["problems"], ["trial 1: its model state is not known"])


class MissingEvidence(unittest.TestCase):
    untimed = {"label": "base", "case": "T02", "state": "unknown", "ended_unix_ms": None, "verified": None}

    def test_an_attempt_without_a_window_is_counted_and_named(self):
        summary = summarize([session()], [trial(1000, 3000), self.untimed])
        got = group(summary, state="unknown")
        self.assertEqual((got["attempts"], got["ungraded"], got["unmeasured"]), (1, 1, 1))
        self.assertEqual(summary["problems"], ["trial 2: it has no time window"])

    def test_an_attempt_that_does_not_mention_its_end_is_still_refused(self):
        row = {key: value for key, value in self.untimed.items() if key != "ended_unix_ms"}
        for bad in (row, self.untimed | {"started_unix_ms": START}):
            with self.assertRaises(InputError):
                summarize([session()], [bad])

    def test_no_times_are_shown_for_a_label_with_an_unmeasured_attempt(self):
        full = render(summarize([session()], [trial(1000, 3000)]))
        self.assertIn("| base | warm | 1/1 | 0 | 0 | 2,000 | 2,000 | 2,000 |", full)
        part = render(summarize([session()], [trial(1000, 3000), self.untimed]))
        self.assertIn("| base | warm | 1/1 | 0 | 0 | – | – | – |", part)
        self.assertIn("No times for base", part)

    def test_no_ratios_are_shown_while_there_are_problems(self):
        def matched(*more):
            sessions = [session(), session(label="new", started=START + 20_000)]
            rows = [trial(1000, 3000), trial(21_000, 22_000, label="new"), *more]
            return render(summarize(sessions, rows, baseline="base"))
        self.assertIn("| new | 1 | 1 | 0 | 0 | 0 | 0.50 | 0.50 | 1.00 |", matched())
        withheld = matched(self.untimed)
        self.assertIn("| new | 1 | – | – | 0 | 0 | – | – | – |", withheld)
        self.assertIn("No ratios", withheld)


class Clocks(unittest.TestCase):
    def test_a_clock_that_moved_more_than_one_sample_is_a_problem(self):
        self.assertEqual(summarize([session(clock_drift_ms=100)], [])["problems"], [])
        self.assertIn("clock moved 101 ms", summarize([session(clock_drift_ms=101)], [])["problems"][0])

    def test_an_older_session_says_nothing_about_its_clock(self):
        self.assertIn("| 0.20 | – |", render(summarize([session()], [])))

    def test_the_longest_gap_between_samples_is_that_of_the_trials_own_window(self):
        measured = session()
        measured["samples"] = [s for s in measured["samples"] if not 2000 < s["at_ms"] < 2700]
        rows = [trial(1000, 1500), trial(2100, 3000, state="no_model")]
        summary = summarize([measured], rows)
        self.assertEqual(group(summary)["longest_gap_ms"], 100)
        self.assertEqual(group(summary, state="no_model")["longest_gap_ms"], 700)


def without_howl(measured):
    for sample in measured["samples"]:
        sample["roles"] = {"other": role(400, sample["at_ms"])}
    return measured


class Unseen(unittest.TestCase):
    """No Howl process in the samples is not the same as Howl using nothing."""

    def test_cpu_and_memory_are_unknown_and_the_outcome_and_time_stay(self):
        summary = summarize([without_howl(session())], [trial(1000, 3000)])
        got = group(summary)
        self.assertEqual((got["verified"], got["unmeasured"], got["elapsed_ms"]["p50"]), (1, 1, 2000))
        for field in ("cpu_ms_per_verified", "peak_working_set", "peak_private_working_set", "peak_commit"):
            self.assertIsNone(got[field], field)
        self.assertIn("trial 1: no Howl or model process", summary["problems"][0])

    def test_howl_that_exited_before_the_window_was_not_seen_in_it(self):
        measured = session(model_from=99_999)
        for sample in measured["samples"][5:]:
            sample["roles"]["howl"] = role(0, 50, processes=0)
        summary = summarize([measured], [trial(1000, 3000)])
        self.assertIsNone(group(summary)["cpu_ms_per_verified"])
        self.assertIn("no Howl or model process", summary["problems"][0])

    def test_an_idle_window_makes_no_claim(self):
        summary = summarize([without_howl(session())], [trial(1000, 3000, state="idle")])
        self.assertEqual(summary["idle"], {})
        self.assertIn("no Howl or model process", summary["problems"][0])

    def test_howl_that_was_seen_and_used_no_cpu_is_a_real_zero(self):
        measured = session(model_from=99_999)
        for sample in measured["samples"]:
            sample["roles"]["howl"]["cpu_ms"] = 70
        summary = summarize([measured], [trial(1000, 3000)])
        self.assertEqual(group(summary)["cpu_ms_per_verified"], 0)
        self.assertEqual(group(summary)["peak_working_set"], 50 * MIB)
        self.assertEqual(summary["problems"], [])


class Sessions(unittest.TestCase):
    def test_a_session_is_reported_without_any_trials(self):
        text = render(summarize([session()], []))
        self.assertIn("| base | exit | 0 | 10.0 | 3 | 11.50 | 0.00 | 0.50 | 2,000 | 0.20 |", text)

    def test_a_process_that_could_not_be_read_is_a_problem(self):
        summary = summarize([session(unreadable_processes=2)], [])
        self.assertIn("session 1: 2 processes", summary["problems"][0])

    def test_a_session_that_timed_out_is_a_problem(self):
        summary = summarize([session(ended="timeout", exit_code=None)], [])
        self.assertIn("session 1: ended by timeout", summary["problems"][0])


class Percentiles(unittest.TestCase):
    def test_nearest_rank(self):
        self.assertEqual(percentile(range(1, 101), 95), 95)
        self.assertEqual(percentile(range(1, 21), 95), 19)
        self.assertEqual(percentile([7, 1, 3], 50), 3)

    def test_the_report_says_when_p95_is_only_the_slowest_run(self):
        rows = [trial(1000 + i * 100, 1050 + i * 100) for i in range(19)]
        self.assertIn("p95 is the slowest run", render(summarize([session()], rows)))
        rows.append(trial(5000, 5050))
        self.assertNotIn("p95 is the slowest run", render(summarize([session()], rows)))


class Matched(unittest.TestCase):
    later = 20_000

    def pair(self, base_rows, new_rows, new=None, **changes):
        new = new or session(label="new", started=START + self.later, **changes)
        shifted = [
            row | {"label": "new", "started_unix_ms": row["started_unix_ms"] + self.later,
                   "ended_unix_ms": row["ended_unix_ms"] + self.later}
            for row in new_rows
        ]
        return summarize([session(), new], base_rows + shifted, baseline="base")

    def test_ratios_compare_the_same_case_and_state(self):
        summary = self.pair(
            [trial(1000, 3000), trial(4000, 5000, case="T02")],
            [trial(1000, 2000), trial(4000, 6000, case="T02")], model_mib=500,
        )
        got = summary["matched"]["new"]
        self.assertEqual((got["pairs"], got["faster"], got["slower"]), (2, 1, 1))
        self.assertAlmostEqual(got["elapsed_ratio"], 1.25)
        self.assertAlmostEqual(got["peak_working_set_ratio"], 550 / 1050)

    def test_a_case_only_the_baseline_completed_is_lost_not_dropped(self):
        summary = self.pair(
            [trial(1000, 3000), trial(4000, 5000, case="T02")],
            [trial(1000, 2000), trial(4000, 4010, case="T02", verified=False)],
        )
        got = summary["matched"]["new"]
        self.assertEqual((got["pairs"], got["lost"], got["gained"]), (1, ["T02 warm"], []))

    def test_a_case_both_sides_completed_is_neither_lost_nor_gained_when_unmeasured(self):
        seen, unsampled = trial(1000, 3000), trial(1010, 1080)
        for base_row, new_row in ((seen, unsampled), (unsampled, seen)):
            summary = self.pair([base_row], [new_row])
            got = summary["matched"]["new"]
            self.assertEqual((got["pairs"], got["lost"], got["gained"]), (0, [], []))
            self.assertEqual(len(summary["problems"]), 1)

    def test_an_ungraded_case_is_named_as_unknown_and_never_as_lost_or_gained(self):
        def rows(*grades):
            return [
                trial(1000 + i * 3000, 3000 + i * 3000, verified=grade, case=f"T0{i + 1}")
                for i, grade in enumerate(grades)
            ]
        for grades, failed, ungraded in (
            ((None, False), ["T02 warm"], ["T01 warm"]),
            ((False, None), ["T01 warm"], ["T02 warm"]),
            ((None, None), [], ["T01 warm", "T02 warm"]),
            ((False, False), ["T01 warm", "T02 warm"], []),
            ((True, False), ["T02 warm"], []),
            ((True, True), [], []),
        ):
            for direction, sides in (
                ("lost", (rows(True, True), rows(*grades))), ("gained", (rows(*grades), rows(True, True))),
            ):
                with self.subTest(grades=grades, direction=direction):
                    summary = self.pair(*sides)
                    other = {"lost": "gained", "gained": "lost"}[direction]
                    self.assertEqual(summary["matched"]["new"][direction], failed)
                    self.assertEqual(summary["matched"]["new"][other], [])
                    self.assertEqual(
                        summary["problems"],
                        [f"new: {name} passed on one side and was not graded on the other" for name in ungraded],
                    )

    def test_repeats_of_a_case_are_judged_together(self):
        passed = [trial(1000, 3000)]
        for grades, lost, problems in (
            ((False, None), [], 1), ((False, False), ["T01 warm"], 0), ((None, True), [], 0),
        ):
            with self.subTest(grades=grades):
                repeats = [trial(1000 + i * 3000, 3000 + i * 3000, verified=v) for i, v in enumerate(grades)]
                summary = self.pair(passed, repeats)
                self.assertEqual(summary["matched"]["new"]["lost"], lost)
                self.assertEqual(len(summary["problems"]), problems)

    def test_an_unmeasured_success_is_still_gained_over_a_failure(self):
        got = self.pair([trial(1000, 3000, verified=False)], [trial(1010, 1080)])["matched"]["new"]
        self.assertEqual((got["lost"], got["gained"]), ([], ["T01 warm"]))

    def test_no_howl_process_on_one_side_gives_no_cpu_or_memory_ratio(self):
        unseen = without_howl(session(label="new", started=START + self.later))
        got = self.pair([trial(1000, 3000)], [trial(1000, 3000)], new=unseen)["matched"]["new"]
        self.assertEqual((got["pairs"], got["elapsed_ratio"]), (1, 1))
        self.assertIsNone(got["cpu_ratio"])
        self.assertIsNone(got["peak_working_set_ratio"])

    def test_a_case_that_one_side_never_ran_is_a_problem(self):
        summary = self.pair([trial(1000, 3000), trial(4000, 5000, case="T02")], [trial(1000, 2000)])
        self.assertIn("T02 warm", summary["problems"][0])

    def test_different_machines_are_refused(self):
        with self.assertRaisesRegex(InputError, "same machine"):
            self.pair([trial(1000, 3000)], [trial(1000, 3000)],
                      machine={"os_build": "10.0.26100", "logical_cpus": 4, "memory_mib": 8192})


class Inputs(unittest.TestCase):
    def test_free_text_is_refused_without_being_repeated(self):
        for field in ("label", "case", "state"):
            with self.subTest(field), self.assertRaises(InputError) as caught:
                summarize([session()], [trial(1000, 2000) | {field: "email Priya the salary sheet"}])
            self.assertNotIn("Priya", str(caught.exception))
            self.assertIn(field, str(caught.exception))

    def test_text_in_other_fields_never_reaches_the_report(self):
        text = render(summarize([session()], [trial(1000, 2000, command="email Priya")]))
        self.assertNotIn("Priya", text)

    def test_a_window_that_ends_before_it_starts_is_refused(self):
        with self.assertRaises(InputError):
            summarize([session()], [trial(3000, 1000)])

    def test_a_grade_that_is_not_true_false_or_null_is_refused(self):
        with self.assertRaises(InputError):
            summarize([session()], [trial(1000, 2000, verified="done")])


if __name__ == "__main__":
    unittest.main()
