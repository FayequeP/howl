# Optional Brain providers

The default is `ProviderConfig::Disabled`. Nothing is downloaded, started,
or contacted by default, and the Zipline demo stays deterministic. A host can
select one provider with `ProviderBrain::new(config, credentials)`. The
adapter proposes an action; the host still applies its safety policy and
verifies execution. `try_suggest` reports errors instead of silently returning
no suggestion.

- **Local:** start Ollama or LM Studio yourself and choose a small quantized
  CPU model for a 4 GB machine. Use the provider's default address or a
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
