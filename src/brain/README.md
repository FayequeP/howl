# Optional Brain providers

## Planner models (`models`)

`models::open(settings, credentials)` returns a `PlannerModel` that
implements `planner::Model` for the saved `ModelSettings`, or `None` when
the choice is `Off` (the default). Providers: ChatGPT sign-in (Responses API
with the plan token from `siwc`), OpenCode sign-in (a Console API key checked
against OpenCode's model list, then streamed chat completions at its
inference gateway), an OpenAI-compatible service with the user's key
(streamed chat completions), Anthropic with the user's key (streamed Messages
API), and an OpenAI-compatible server on loopback.

- Settings live in `%LOCALAPPDATA%\HowlPC\models.json` (`SettingsFile`);
  `switch_on` validates, saves a key if given, and refuses to switch on
  without a key or a ChatGPT sign-in with plan usage. `switch_off` saves Off.
  None of these make a network request.
- Keys go through `save_api_key` into Credential Manager, bound to the base
  URL they were saved for. Requests send them only in the provider's header.
- Every failure is a `ModelFailure` with `message()` text. A reply ends at its
  first failure with `Err(ModelError)`; provider error events and error
  bodies are never yielded as text. `planner::ModelError` carries that text
  and, when the provider knows it, the typed `ModelFailure` kind, so the tray
  can speak a fixed sentence for it without reading the text.
  `PlannerModel::last_failure` keeps the typed reason too.
- Unit tests in `models/tests.rs` drive each provider and each failure
  against a fake loopback HTTP server; `tests/brain_models.rs` covers the
  public API.

## Single-action suggestions (`ProviderBrain`)

**Status: not wired into the product yet.** This module is kept so that
opt-in models can be added later.

- The tray app constructs no `ProviderBrain`. Its **Models** window chooses
  the model for the planner's multi-step tasks, not for these suggestions.
- The voice CLI reaches the local and BYOK providers through `--brain`, for
  one suggested action after a grammar miss. It calls `suggest`, which turns
  every provider error (timeout, refused connection, bad key, malformed
  reply) into "no suggestion".
- No binary calls the ChatGPT sign-in or selects `ProviderConfig::ChatGpt`.
  That flow has not been run end to end.
- No test contacts a real provider.

The default is `ProviderConfig::Disabled`. Nothing is downloaded, started,
or contacted by default. A host can select one provider with
`ProviderBrain::new(config, credentials)`. The adapter proposes an action;
the host still applies its safety policy and verifies execution.
`try_suggest` reports errors; `suggest` discards them.

- **Local:** start Ollama or LM Studio yourself and choose a small quantized
  CPU model. No model has been tested for fit on a 4 GB machine. Use the provider's default address or a
  different loopback address. Ollama requests CPU inference and unloads the
  model after the request. Configure LM Studio for CPU inference, and choose
  locally installed models rather than server-side cloud forwarding.
- **BYOK:** store a key with `CredentialStore::set_api_key`, then explicitly
  select OpenAI, Gemini, OpenRouter, or Anthropic and a model. Keys live in
  the current user's Windows Credential Manager; on other platforms they
  are in memory only. Configuring a key alone does not enable a provider.
  The default and local options incur no API fees. Remote BYOK requests
  **can incur charges** under the selected provider's terms: for a no-bill
  setup, use local mode or choose a verified free-tier model and account with
  billing disabled. The adapters do not switch providers or models on error.
- **ChatGPT plan:** after an explicit sign-in request, call
  `ChatGptSignIn::sign_in` with a callback that opens the URL in the system
  browser. If `plan_usage_enabled` is false, offer `enable_plan_usage`
  only when the user explicitly asks to grant that permission. Otherwise,
  list the account's models with `list_models` and select an account and
  model in `ProviderConfig::ChatGpt`. This uses OpenAI's
  [public-client flow for open-source/local apps](https://developers.openai.com/siwc/token-sharing-open-source),
  not a Codex client ID or API key, and requires an eligible ChatGPT plan
  with plan-usage permission. Quota and access are controlled in
  [ChatGPT usage settings](https://chatgpt.com/settings/usage). On sign-out,
  an unconfirmed revocation means the user should disconnect the app in
  ChatGPT settings.

Show a privacy warning before enabling either remote mode. Send only a
redacted command and minimized, redacted elements: the remote provider can
see these inputs. The adapter caps input sizes and sends names and roles, not
screenshots or accessibility reference IDs.

Do not enable HTTP wire-level tracing for these requests; it can expose
credentials and prompt content.
