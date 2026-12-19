# Quality skills

The quality skills the Zipline crew uses, vendored so Duet and any Claude Code
session in this repository pick them up automatically. Each `SKILL.md` (and the
supporting files some skills link) is copied unchanged from its upstream at the
commit pinned below. Do not edit them here: improve the skill upstream and
re-vendor it, so the crew's copies and this one stay the same.

| Skill | Source | Commit | License |
| --- | --- | --- | --- |
| code-review | https://github.com/mattpocock/skills/tree/main/skills/engineering/code-review | 61703f8f71d668e40369940cc95e0d758d02e67b | MIT, Copyright (c) 2026 Matt Pocock |
| diagnosing-bugs | https://github.com/mattpocock/skills/tree/main/skills/engineering/diagnosing-bugs | 61703f8f71d668e40369940cc95e0d758d02e67b | MIT, Copyright (c) 2026 Matt Pocock |
| implement | https://github.com/mattpocock/skills/tree/main/skills/engineering/implement | 61703f8f71d668e40369940cc95e0d758d02e67b | MIT, Copyright (c) 2026 Matt Pocock |
| tdd | https://github.com/mattpocock/skills/tree/main/skills/engineering/tdd | 61703f8f71d668e40369940cc95e0d758d02e67b | MIT, Copyright (c) 2026 Matt Pocock |
| benchmark-checklist | https://github.com/cursor/plugins/tree/main/pstack/skills/benchmark-checklist | 21fd23b108e61ccfbc99f48a07a3168dbec8e052 | MIT, Copyright (c) 2026 Lauren Tan |
| blast-radius | https://github.com/cursor/plugins/tree/main/pstack/skills/blast-radius | 21fd23b108e61ccfbc99f48a07a3168dbec8e052 | MIT, Copyright (c) 2026 Lauren Tan |
| principle-fix-root-causes | https://github.com/cursor/plugins/tree/main/pstack/skills/principle-fix-root-causes | 21fd23b108e61ccfbc99f48a07a3168dbec8e052 | MIT, Copyright (c) 2026 Lauren Tan |
| principle-prove-it-works | https://github.com/cursor/plugins/tree/main/pstack/skills/principle-prove-it-works | 21fd23b108e61ccfbc99f48a07a3168dbec8e052 | MIT, Copyright (c) 2026 Lauren Tan |
| principle-subtract-before-you-add | https://github.com/cursor/plugins/tree/main/pstack/skills/principle-subtract-before-you-add | 21fd23b108e61ccfbc99f48a07a3168dbec8e052 | MIT, Copyright (c) 2026 Lauren Tan |
| principle-test-behavior-not-implementation | https://github.com/cursor/plugins/tree/main/pstack/skills/principle-test-behavior-not-implementation | 21fd23b108e61ccfbc99f48a07a3168dbec8e052 | MIT, Copyright (c) 2026 Lauren Tan |

Supporting files, also unchanged: `tdd/tests.md` and `tdd/mocking.md` (linked
from `tdd/SKILL.md`), and `diagnosing-bugs/scripts/hitl-loop.template.sh`
(referenced from `diagnosing-bugs/SKILL.md`).

`LICENSE-mattpocock-skills` and `LICENSE-pstack` are the upstream license texts.

`tests/claude_skills.rs` checks that every skill here has `name` and
`description` front matter.
