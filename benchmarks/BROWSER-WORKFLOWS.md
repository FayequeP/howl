# Chrome and Edge browser workflows

Read this first:

- This records one run, made when the test was added (`e1c9f6a`). The test is
  `#[ignore]`, runs in no CI job and has not been re-run since.
- It is not expected to pass on current `main`. Every action on a live browser
  now asks for confirmation, and the test's scripted user approves only the
  form submission and the cart removal, so the other steps would stop at the
  prompt. This follows from reading the code; the test was not run to confirm
  it.
- The pages are local fixtures driven through the voice CLI's session with
  typed text. The tray has no browser path.

In that run Zipline completed 20/20 tasks in Chrome and 20/20 in Edge. These were real
headless browser sessions on local fixture sites for search, registration,
webmail and shopping; no external accounts, emails, payments, model downloads
or paid services were used. The input was typed voice-style text (one or more
spoken-form commands per task), not microphone audio or unconstrained planning.

## Measured results

Windows Server 2022 (build 20348), Chrome 156.0.8078.47, Edge 159.0.4402.55.
Each browser launched with a fresh isolated profile, headless, and with
`--disable-gpu`; they ran one at a time. This was one measured run, not a
latency distribution. Time is wall-clock from task navigation through the
last exact outcome receipt; profile launch, initial readiness and cleanup are
excluded from per-task times. `AppSession` used the production grammar,
audited safety gate, CDP dispatch and event verifier, with its Brain disabled.
A matching loopback HTTP receipt from the fixture page was additionally
required, so a dispatch receipt alone could not earn a pass. Only specific
confirmation prompts for the local form submission and cart removal were approved.

| ID | Task | Chrome (ms) | Edge (ms) |
| --- | --- | ---: | ---: |
| search/bicycle | Find bicycle repair | Pass, 176 | Pass, 169 |
| search/weather | Find a weather forecast | Pass, 184 | Pass, 168 |
| search/missing | Search for an absent term | Pass, 170 | Pass, 148 |
| search/wildflowers | Open the wildflower guide result | Pass, 185 | Pass, 192 |
| search/timetable | Open the train timetable result | Pass, 192 | Pass, 170 |
| forms/basic | Submit a basic registration | Pass, 187 | Pass, 224 |
| forms/workshop | Choose the pottery workshop and register | Pass, 167 | Pass, 188 |
| forms/notes | Register with an accessibility note | Pass, 170 | Pass, 201 |
| forms/newsletter | Opt in to the demo newsletter and register | Pass, 193 | Pass, 181 |
| forms/correct | Correct an email address and register | Pass, 261 | Pass, 227 |
| mail/read | Read a sample message | Pass, 212 | Pass, 161 |
| mail/unread | Mark a message unread | Pass, 244 | Pass, 179 |
| mail/star | Star a message | Pass, 357 | Pass, 162 |
| mail/archive | Archive a message | Pass, 241 | Pass, 167 |
| mail/draft | Save an unsent draft | Pass, 354 | Pass, 193 |
| shop/mug | Add a mug | Pass, 181 | Pass, 182 |
| shop/tea | Add tea | Pass, 173 | Pass, 154 |
| shop/two | View a cart with two products | Pass, 234 | Pass, 180 |
| shop/quantity | Check the quantity of two mugs | Pass, 162 | Pass, 185 |
| shop/remove | Remove a mug and leave tea | Pass, 183 | Pass, 185 |

| Runtime memory | Bytes | MiB |
| --- | ---: | ---: |
| Chrome + Zipline, sampled combined working set peak | 582,750,208 | 555.8 |
| Edge + Zipline, sampled combined working set peak | 684,544,000 | 652.8 |
| Zipline test process alone, OS-reported lifetime working set peak | 5,677,056 | 5.4 |

The sampler took 89 process snapshots over the entire 12.54 s suite. It sums
the test process and its Chromium descendant working sets per sample, which
can double-count shared pages and miss spikes between samples. The run used a
32 GiB host, not a 4 GB physical machine or VM: the measured workload stayed
below 0.7 GiB of sampled resident memory, but this is not a hard-cap or
whole-system validation. It does not include builds or OS memory.

## Reproduce

Install Chrome and Edge and make the executables discoverable by Zipline
(usual installation directories or PATH). From the repository root:

```powershell
cargo test --locked --test browser_workflows -- --ignored --nocapture
# Or capture timing plus Windows process-tree memory:
powershell.exe -NoProfile -File benchmarks/browser-memory.ps1
```

The case definitions, exact utterances and expected outcomes are in
[`tests/browser_workflows.rs`](../tests/browser_workflows.rs); the HTML
fixture is [alongside it](../tests/browser_workflows.html). The browser run
requires both installed browsers, so it is opt-in. The workspace suite runs
the matrix check and CDP/grammar regressions without a browser or internet.

## Verification and five-step research

1. **Search.** Compared Chromium's built-in CDP, Edge's matching API, and
   Playwright's Chromium adapter. Zipline already had a native CDP adapter;
   no new automation runtime was needed.
2. **Consult Context7.** Checked [CDP Accessibility, DOM, Input and Page
   reference](https://context7.com/chromedevtools/devtools-protocol/llms.txt?topic=Accessibility%20DOM%20Input%20Page),
   including AX results and DOM backend IDs.
3. **Synthesize six perspectives.** Browser compatibility favored a shared
   CDP path; security favored isolated profiles and audited local approvals;
   accessibility favored names and actionable nodes; QA favored independently
   observed page outcomes; performance favored one browser at a time and
   measured process-tree memory; operations favored a reproducible command
   without external services or new dependencies.
4. **Validate on the web.** Cross-checked the [Chrome profile requirement](
   https://developer.chrome.com/blog/remote-debugging-port), [headless mode](
   https://developer.chrome.com/docs/chromium/headless), [Edge compatibility](
   https://learn.microsoft.com/en-us/microsoft-edge/devtools/protocol/), and
   [CDP AX](https://chromedevtools.github.io/devtools-protocol/tot/Accessibility/#method-getFullAXTree)
   and [frame navigation](https://chromedevtools.github.io/devtools-protocol/tot/Page/#event-frameNavigated).
5. **Test and revise.** Using [Chain-of-Verification](https://aclanthology.org/2024.findings-acl.212/),
   treated “the existing adapter can run these tasks” as a draft claim. Asked
   separately whether both browsers launched, whether each utterance resolved,
   whether the page actually changed, and what memory the whole runtime used.
   Checked those with isolated launches, Zipline reports, independent loopback
   receipts and OS process samples, then revised the claim against the results.

The baseline was 17/20 in each browser. `Zipline, type …` did not resolve, and
two search result links were ambiguous because Chromium exposed a same-named
`StaticText` descendant as well as the link. The command grammar now accepts
commas after its existing spoken prefixes, and the CDP action snapshot excludes
non-actionable static/inline text nodes. A Chrome trace also showed an old
document's request left in flight after navigation while the new document's
requests finished, driving a 10-second quiet-wait timeout. Zipline now retires
pending requests for the replaced main-document loader, while still waiting
for the active loader's requests. The live harness also does an untimed
loopback readiness check after launch; an early run saw a transient initial
navigation failure before any user command ran.
