# Offline UIA candidate ranker

`commands::ranker::LayaResolver` is an opt-in `CommandResolver` for hosts that
want to try [Laya](https://ollama.com/library/laya) on a grammar miss. Construct
it with a trusted loopback Ollama address and a request deadline, then pass
`commands: &resolver` to the existing `Engine`. The resolver is not enabled
in the CLI or tray; the benchmark exercises it without dispatching any action.

The exact grammar has priority, including existing ambiguous outcomes. The
ranker only handles explicit invoke, toggle, and select verbs on usable
snapshots. It scores up to eight named, role-compatible elements from the
current snapshot plus an explicit “none” option. It abstains on oversized or
unavailable inputs, transport or response errors, or a “none” result. A
candidate must receive at least 0.75 probability and lead every other option
by at least 0.55. It must also independently match at least two-thirds of the
distinct requested target words, either exactly or as a prefix of at least
four characters in either direction. These are conservative operating
thresholds, not calibrated UIA error probabilities. A duplicate selected
label is still ambiguous.
Laya cannot supply an action, element reference, or impact level: the parsed
verb and chosen snapshot element supply those. The fixed policy still blocks
or confirms known sensitive actions, and also requires confirmation for an
otherwise routine fuzzy pick. The Engine verifies any dispatched action.

## Reproduce on Windows

Install free [Ollama](https://ollama.com/download/windows) 0.40.0 or later.
In PowerShell, start a separate local server with GPU discovery disabled:

```powershell
$env:OLLAMA_HOST = '127.0.0.1:11439'
$env:CUDA_VISIBLE_DEVICES = '-1'
$env:HIP_VISIBLE_DEVICES = '-1'
$env:ROCR_VISIBLE_DEVICES = '-1'
$env:OLLAMA_VULKAN = '0'
ollama serve
```

In a second PowerShell, set the same address and download the Apache-2.0
English checkpoint once (~844 MB); subsequent inference needs no internet,
GPU, API key or paid service. Use a trusted Ollama server; request data
contains the requested target text and candidate names and roles.

```powershell
$env:OLLAMA_HOST = '127.0.0.1:11439'
ollama pull laya:421m-english-bf16
cargo run --release --locked --bin zipline-rank-bench -- 127.0.0.1:11439 5
ollama ps
```

The benchmark compares exact grammar and grammar plus Laya on the same 24
labeled synthetic cases, including clear targets, paraphrases, missing
targets, incompatible roles, and ambiguities. Accuracy counts both the
correct target and correct abstention; selective accuracy only considers
picks; coverage is the fraction picked; false accepts are picks where the
label calls for abstention. Warm p50/p95 use nearest rank, both for all
resolver calls and for grammar misses only. The separately timed first
Laya-path call measures cold loading if the checkpoint was not loaded. These
are resolver timings, including local HTTP but not native UIA capture, action
dispatch, or verification. Repeated iterations measure latency spread; they
do not add independent accuracy examples. If any model request fails or
returns an invalid response, the benchmark exits nonzero without reporting
Laya accuracy or latency percentiles.

## Measured result

Windows Server 2022 x64 VM, Intel Xeon Platinum 8559C, 8 logical CPUs and
32 GiB RAM; Ollama 0.40.22, model ID `1f196b378202`. Ollama reported
`100% CPU` and an 873 MB loaded model. The first resolver call after
unloading the model took 743 ms. These timings are indicative, not
minimum-spec validation.

| Resolver | Accuracy | Selective accuracy | Coverage | False accepts | All p50 / p95 | Grammar-miss p50 / p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Grammar | 80/120 | 35/35 | 35/120 | 0/45 | 0.002 / 0.010 ms | 0.001 / 0.010 ms |
| Grammar + Laya | 85/120 | 40/40 | 40/120 | 0/45 | 222 / 289 ms | 242 / 295 ms |

Before lexical corroboration, Laya ranked Save above Save As for “save a
copy” (0.912 probability) and chose Cancel for “cancel printing” (0.964).
Both scores and margins exceeded those of the correct fuzzy pick (0.862
probability), so raising the model thresholds alone would also have removed
that pick. The corroboration check rejects both errors and still resolves
“show filename suffixes” to Show file extensions. It reduced coverage from
50/120 to 40/120 while retaining all 40 correct picks. This same synthetic
set informed tuning; zero false accepts here does not establish safety on an
independent corpus or performance on real UIA trees or 4 GB PCs.
