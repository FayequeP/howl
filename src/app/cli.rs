use crate::brain::{ByokProvider, LocalProvider, ProviderConfig};
use std::{net::SocketAddr, path::PathBuf, time::Duration};

pub const DEFAULT_AUDIT_LOG: &str = "zipline-audit.log";
pub const DEFAULT_SKILLS_FILE: &str = "zipline-skills.txt";
pub const DEFAULT_TIMEOUT_MS: u64 = 2_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetSpec {
    Fixture,
    Chrome {
        url: Option<String>,
        headless: bool,
        profile_dir: Option<PathBuf>,
    },
    Edge {
        url: Option<String>,
        headless: bool,
        profile_dir: Option<PathBuf>,
    },
    Cdp {
        endpoint: String,
        url: Option<String>,
    },
    Desktop {
        pid: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunMode {
    Help,
    Interactive,
    Command(String),
    Ocr {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    Voice {
        backend: VoiceBackend,
        dll: PathBuf,
        model: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceBackend {
    Vosk,
    Zipformer,
}

impl VoiceBackend {
    pub(super) fn flag(self) -> &'static str {
        match self {
            Self::Vosk => "--voice",
            Self::Zipformer => "--voice-sherpa",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CliConfig {
    pub target: TargetSpec,
    pub explicit_target: bool,
    pub mode: RunMode,
    pub audit_log: PathBuf,
    pub skills_file: PathBuf,
    pub timeout: Duration,
    pub overlay: bool,
    pub allow_foreground: bool,
    pub expected_window_title: Option<String>,
    pub brain: ProviderConfig,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            target: TargetSpec::Fixture,
            explicit_target: false,
            mode: RunMode::Interactive,
            audit_log: PathBuf::from(DEFAULT_AUDIT_LOG),
            skills_file: PathBuf::from(DEFAULT_SKILLS_FILE),
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            overlay: true,
            allow_foreground: false,
            expected_window_title: None,
            brain: ProviderConfig::Disabled,
        }
    }
}

pub fn help_text() -> &'static str {
    "\
Zipline — local-first Windows desktop & browser assistant ($0 baseline, no GPU)

Usage:
  zipline [OPTIONS]                     Start interactive command prompt
  zipline [OPTIONS] <command...>        Run one command and exit
  zipline [OPTIONS] --voice <dll> <dir> Listen once with offline Vosk voice input (Windows)
  zipline [OPTIONS] --voice-sherpa <dll> <dir> Listen once with offline sherpa-onnx (Windows)
  zipline ocr <x> <y> <w> <h>           Read desktop text in a physical-pixel rectangle

Target options:
  --target <fixture|chrome|edge|desktop>  Target backend (default: fixture)
  --cdp <http://127.0.0.1:PORT>           Attach to an existing CDP browser endpoint
  --url <URL>                             Navigate browser target to URL on startup
  --headless                              Launch browser target in headless mode
  --profile-dir <DIR>                     Browser automation profile directory
  --pid <PID>                             Bind desktop UIA target to a process ID
  --expect-window-title <TITLE>           Alternative evidence for a one-shot desktop click (requires --pid)

Runtime options:
  --audit-log <PATH>                      Safety audit log path (default: zipline-audit.log)
  --skills <PATH>                         Skills store file path (default: zipline-skills.txt)
  --timeout-ms <MS>                       Verification timeout in ms (default: 2000)
  --no-overlay                            Disable the Windows click-through overlay
  --allow-foreground                      Allow bounded foreground fallback if needed
  --brain <SPEC>                          Optional model fallback (default: disabled)
                                            local:ollama:<model>
                                            local:lmstudio:<model>
                                            byok:<openai|gemini|openrouter|anthropic>:<model>
  --brain-addr <HOST:PORT>                Loopback address for local brain provider
  -h, --help                              Show this help message

Interactive commands (in zipline> prompt):
  <natural command>                       e.g. click Save, type Hello into Name, toggle Agree
  :inspect                                List accessible elements in the current target
  :target <fixture|chrome|edge|desktop|cdp> [arg]
  :url <URL>                              Navigate the active browser target
  :screenshot <PATH>                      Save a PNG screenshot from the active browser target
  :ocr <x> <y> <w> <h>                    Run Windows OCR on a physical-pixel region
  :record start <name> [k=v ...]          Start recording verified steps into a skill
  :record finish                          Save the recorded skill to disk
  :skills                                 List saved skills
  :skill run <name> [k=v ...]             Replay a saved skill
  :brain status|off|local|byok|key        Inspect or configure optional Brain providers
  :help                                   Show interactive help
  :quit                                   Exit Zipline"
}

pub fn parse_args<I, S>(args: I) -> Result<CliConfig, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let mut target_kind: Option<String> = None;
    let mut cdp_endpoint: Option<String> = None;
    let mut url: Option<String> = None;
    let mut headless = false;
    let mut profile_dir: Option<PathBuf> = None;
    let mut pid: Option<u32> = None;
    let mut audit_log = PathBuf::from(DEFAULT_AUDIT_LOG);
    let mut skills_file = PathBuf::from(DEFAULT_SKILLS_FILE);
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut overlay = true;
    let mut allow_foreground = false;
    let mut expected_window_title = None;
    let mut brain_spec: Option<String> = None;
    let mut brain_addr: Option<SocketAddr> = None;
    let mut voice = None;
    let mut positional: Vec<String> = Vec::new();
    let mut after_double_dash = false;

    let mut i = 0;
    while i < items.len() {
        let arg = &items[i];
        if after_double_dash {
            positional.push(arg.clone());
            i += 1;
            continue;
        }
        match arg.as_str() {
            "--" => {
                after_double_dash = true;
                i += 1;
            }
            "-h" | "--help" => {
                return Ok(CliConfig {
                    mode: RunMode::Help,
                    ..CliConfig::default()
                });
            }
            "--target" => {
                let value = next_value(&items, &mut i, "--target")?;
                target_kind = Some(value.to_ascii_lowercase());
            }
            "--cdp" => {
                let value = next_value(&items, &mut i, "--cdp")?;
                cdp_endpoint = Some(value);
            }
            "--url" => {
                let value = next_value(&items, &mut i, "--url")?;
                url = Some(value);
            }
            "--headless" => {
                headless = true;
                i += 1;
            }
            "--profile-dir" => {
                let value = next_value(&items, &mut i, "--profile-dir")?;
                profile_dir = Some(PathBuf::from(value));
            }
            "--pid" => {
                let value = next_value(&items, &mut i, "--pid")?;
                pid = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("invalid --pid value: {value}"))?,
                );
            }
            "--expect-window-title" => {
                let value = next_value(&items, &mut i, "--expect-window-title")?;
                if value.is_empty() || value.contains('\0') || value.encode_utf16().count() > 4096 {
                    return Err("--expect-window-title requires a nonempty title of at most 4096 UTF-16 code units".into());
                }
                expected_window_title = Some(value);
            }
            "--audit-log" => {
                let value = next_value(&items, &mut i, "--audit-log")?;
                audit_log = PathBuf::from(value);
            }
            "--skills" => {
                let value = next_value(&items, &mut i, "--skills")?;
                skills_file = PathBuf::from(value);
            }
            "--timeout-ms" => {
                let value = next_value(&items, &mut i, "--timeout-ms")?;
                timeout_ms = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --timeout-ms value: {value}"))?;
                if timeout_ms == 0 {
                    return Err("--timeout-ms must be greater than zero".into());
                }
            }
            "--no-overlay" => {
                overlay = false;
                i += 1;
            }
            "--allow-foreground" => {
                allow_foreground = true;
                i += 1;
            }
            "--brain" => {
                let value = next_value(&items, &mut i, "--brain")?;
                brain_spec = Some(value);
            }
            "--brain-addr" => {
                let value = next_value(&items, &mut i, "--brain-addr")?;
                let addr: SocketAddr = value
                    .parse()
                    .map_err(|_| format!("invalid --brain-addr (expected HOST:PORT): {value}"))?;
                brain_addr = Some(addr);
            }
            "--voice" | "--voice-sherpa" => {
                let backend = if arg == "--voice" {
                    VoiceBackend::Vosk
                } else {
                    VoiceBackend::Zipformer
                };
                if i + 2 >= items.len() {
                    return Err(match backend {
                        VoiceBackend::Vosk => {
                            "usage: zipline --voice <libvosk.dll> <model-directory>"
                        }
                        VoiceBackend::Zipformer => {
                            "expected a runtime DLL and a model directory for --voice-sherpa (see --help); use the typed command bar or run `zipline click save` without voice"
                        }
                    }
                    .into());
                }
                let dll = PathBuf::from(&items[i + 1]);
                let model = PathBuf::from(&items[i + 2]);
                i += 3;
                voice = Some((backend, dll, model));
            }
            other if other.starts_with('-') && !is_negative_integer(other) => {
                return Err(format!("unknown flag: {other} (use --help for usage)"));
            }
            _ => {
                positional.push(arg.clone());
                i += 1;
            }
        }
    }

    let explicit_target = target_kind.is_some() || cdp_endpoint.is_some() || pid.is_some();
    let target = if let Some(endpoint) = cdp_endpoint {
        if target_kind.is_some() {
            return Err("specify either --target or --cdp, not both".into());
        }
        TargetSpec::Cdp { endpoint, url }
    } else if let Some(kind) = target_kind {
        match kind.as_str() {
            "fixture" => TargetSpec::Fixture,
            "chrome" => TargetSpec::Chrome {
                url,
                headless,
                profile_dir,
            },
            "edge" => TargetSpec::Edge {
                url,
                headless,
                profile_dir,
            },
            "desktop" => TargetSpec::Desktop { pid },
            other => {
                return Err(format!(
                    "unknown --target '{other}' (expected fixture, chrome, edge, or desktop)"
                ));
            }
        }
    } else if pid.is_some() {
        TargetSpec::Desktop { pid }
    } else {
        TargetSpec::Fixture
    };

    let brain = match brain_spec {
        Some(spec) => parse_brain_spec(&spec, brain_addr)?,
        None => {
            if brain_addr.is_some() {
                return Err("--brain-addr requires --brain".into());
            }
            ProviderConfig::Disabled
        }
    };

    let mode = if let Some((backend, dll, model)) = voice {
        if !positional.is_empty() {
            return Err(format!(
                "cannot combine {} with a text command",
                backend.flag()
            ));
        }
        RunMode::Voice {
            backend,
            dll,
            model,
        }
    } else if positional.is_empty() {
        RunMode::Interactive
    } else if positional[0].eq_ignore_ascii_case("ocr") && positional.len() == 5 {
        let x = positional[1]
            .parse::<i32>()
            .map_err(|_| format!("invalid ocr x: {}", positional[1]))?;
        let y = positional[2]
            .parse::<i32>()
            .map_err(|_| format!("invalid ocr y: {}", positional[2]))?;
        let width = positional[3]
            .parse::<u32>()
            .map_err(|_| format!("invalid ocr width: {}", positional[3]))?;
        let height = positional[4]
            .parse::<u32>()
            .map_err(|_| format!("invalid ocr height: {}", positional[4]))?;
        RunMode::Ocr {
            x,
            y,
            width,
            height,
        }
    } else {
        RunMode::Command(positional.join(" "))
    };

    if expected_window_title.is_some()
        && !(matches!(target, TargetSpec::Desktop { pid: Some(_) })
            && matches!(mode, RunMode::Command(_)))
    {
        return Err(
            "--expect-window-title requires a one-shot --target desktop command with --pid".into(),
        );
    }

    // Keep fixture and headless runs non-intrusive by default unless explicitly requested.
    let overlay = if matches!(target, TargetSpec::Fixture) || headless {
        false
    } else {
        overlay
    };

    Ok(CliConfig {
        target,
        explicit_target,
        mode,
        audit_log,
        skills_file,
        timeout: Duration::from_millis(timeout_ms),
        overlay,
        allow_foreground,
        expected_window_title,
        brain,
    })
}

pub fn parse_brain_spec(
    spec: &str,
    addr_override: Option<SocketAddr>,
) -> Result<ProviderConfig, String> {
    let trimmed = spec.trim();
    if trimmed.eq_ignore_ascii_case("off") || trimmed.eq_ignore_ascii_case("disabled") {
        return Ok(ProviderConfig::Disabled);
    }
    let parts: Vec<&str> = trimmed.splitn(3, ':').collect();
    match parts.as_slice() {
        ["local", provider_name, model] => {
            let provider = match provider_name.to_ascii_lowercase().as_str() {
                "ollama" => LocalProvider::Ollama,
                "lmstudio" => LocalProvider::LmStudio,
                _ => {
                    return Err(format!(
                        "unknown local brain provider '{provider_name}' (expected ollama or lmstudio)"
                    ));
                }
            };
            let address = addr_override.unwrap_or_else(|| provider.default_address());
            if !address.ip().is_loopback() || address.port() == 0 {
                return Err(format!(
                    "local brain address must be loopback with a non-zero port: {address}"
                ));
            }
            if model.trim().is_empty() {
                return Err("local brain model must not be empty".into());
            }
            Ok(ProviderConfig::Local {
                provider,
                address,
                model: model.trim().to_string(),
            })
        }
        ["byok", provider_name, model] => {
            if addr_override.is_some() {
                return Err("--brain-addr is only valid for local brain providers".into());
            }
            let provider = parse_byok_provider(provider_name)?;
            if model.trim().is_empty() {
                return Err("byok brain model must not be empty".into());
            }
            Ok(ProviderConfig::Byok {
                provider,
                model: model.trim().to_string(),
            })
        }
        _ => Err(format!(
            "invalid --brain spec '{spec}' (expected off, local:<ollama|lmstudio>:<model>, or byok:<provider>:<model>)"
        )),
    }
}

pub fn parse_byok_provider(name: &str) -> Result<ByokProvider, String> {
    match name.trim().to_ascii_lowercase().as_str() {
        "openai" => Ok(ByokProvider::OpenAi),
        "gemini" => Ok(ByokProvider::Gemini),
        "openrouter" => Ok(ByokProvider::OpenRouter),
        "anthropic" => Ok(ByokProvider::Anthropic),
        _ => Err(format!(
            "unknown BYOK provider '{name}' (expected openai, gemini, openrouter, or anthropic)"
        )),
    }
}

fn next_value(items: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    let Some(value) = items.get(*index + 1) else {
        return Err(format!("{flag} requires a value"));
    };
    *index += 2;
    Ok(value.clone())
}

fn is_negative_integer(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}
