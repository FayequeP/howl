# Working on Howl

## Build and verify

- Define what a user should observe before making a change. Work in small,
  independently checkable steps; add regression tests for observable behavior
  rather than private call order.
- Start with the narrowest relevant test: `cargo test --locked overlay::layout`
  for overlay geometry, for example. Finish with the formatting, Clippy and
  workspace test commands in [Run and check](README.md#run-and-check). The
  Windows CI job checks native code that a Linux build skips.
- For a build-speed claim, compare successful runs of the same commands on the
  same runner image and Rust version. Record whether caches were cold or warm,
  compare end-to-end job time (including cache restore and save), and report
  the run count and spread rather than inferring a speedup from a cache hit.

## Review the Windows overlay

For visual or interaction changes, run the [overlay example](README.md#module-ownership)
on Windows over a harmless control. The example steps the wolf and its label
through every state, or holds one state when given its name; it uses fixed
sample text, so use the changed caller or a test harness for custom text.
Check the rendered result, not just the build:

- Keep the status text short, readable against its background, and meaningful
  without the accent color. Check that a long hint never spills out of the label.
- Check a target near a screen edge and a tall target. Keep the label in the work
  area and off the target when space allows.
- Click through the outline and label to the underlying control and confirm the
  overlay did not take focus. Check that a confirmation hint is only a hint,
  not an approval control.
- Capture the changed state for review. If Windows is unavailable, report the
  native interaction and visual checks as unverified.

This guidance draws on [pstack](https://github.com/cursor/plugins/tree/main/pstack)
for behavior-first verification and benchmarking, and
[taste-skill](https://github.com/leonxlnx/taste-skill) for reviewing real rendered
UI and keeping its visual system consistent. Howl does not require either
plugin, a browser design toolchain, or website assets.

Quality skills live in .claude/skills (see its README).
