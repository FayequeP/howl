use crate::{
    core::contract::StepOutcome,
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    verification::contract::Verification,
};

use super::contract::{BenchStep, BenchTask};

type Stage = (&'static str, &'static [(Role, &'static str)]);

fn task(
    id: &'static str,
    name: &'static str,
    app: &'static str,
    description: &'static str,
    stages: &[Stage],
) -> BenchTask {
    BenchTask {
        id,
        name,
        app,
        description,
        steps: stages
            .iter()
            .enumerate()
            .map(|(index, (command, controls))| {
                let version = index as u64 + 1;
                BenchStep {
                    command,
                    expected: StepOutcome::Completed(Verification::Verified),
                    snapshot: Snapshot {
                        version,
                        quality: TreeQuality::Usable,
                        elements: controls
                            .iter()
                            .enumerate()
                            .map(|(id, (role, name))| Element {
                                reference: ElementRef {
                                    snapshot: version,
                                    id: id as u64 + 1,
                                },
                                role: *role,
                                name: (*name).into(),
                            })
                            .collect(),
                    },
                }
            })
            .collect(),
    }
}

pub fn windows_tasks() -> Vec<BenchTask> {
    use Role::{Button, Checkbox, Edit, Other};

    let editor = &[
        (Edit, "Document editor"),
        (Button, "Save"),
        (Button, "Open"),
    ];
    let save_dialog = &[(Edit, "File name"), (Button, "Save"), (Button, "Cancel")];
    let calculator = &[
        (Button, "7"),
        (Button, "8"),
        (Button, "9"),
        (Button, "Multiply"),
        (Button, "4"),
        (Button, "5"),
        (Button, "6"),
        (Button, "Subtract"),
        (Button, "1"),
        (Button, "2"),
        (Button, "3"),
        (Button, "Equals"),
    ];
    let explorer = &[(Edit, "Address bar"), (Button, "Search"), (Other, "Home")];
    let system = &[(Checkbox, "Dark mode"), (Button, "Apply"), (Button, "Back")];
    let form = &[
        (Edit, "Full name"),
        (Edit, "Email"),
        (Checkbox, "Newsletter updates"),
        (Button, "Finish"),
    ];

    vec![
        task(
            "notepad",
            "Save a note",
            "Notepad",
            "Type Zipline benchmark into a new document; save it as zipline-benchmark.txt in a scratch directory and verify the file contents.",
            &[
                ("type Zipline benchmark into Document editor", editor),
                ("click Save", editor),
                ("type zipline-benchmark.txt into File name", save_dialog),
                ("click Save", save_dialog),
            ],
        ),
        task(
            "calculator",
            "Multiply 7 by 6",
            "Calculator",
            "In a cleared calculator, click 7, Multiply, 6 and Equals; verify the display shows 42.",
            &[
                ("click 7", calculator),
                ("click Multiply", calculator),
                ("click 6", calculator),
                ("click Equals", calculator),
            ],
        ),
        task(
            "explorer",
            "Find and open Documents",
            "Explorer",
            r"Enter C:\Users\Public in the address bar, find the Documents folder, open it and verify the active location.",
            &[
                (r"type C:\Users\Public into Address bar", explorer),
                ("click Search", explorer),
                (
                    "select Documents",
                    &[(Other, "Documents"), (Other, "Downloads")],
                ),
                ("click Open", &[(Other, "Documents"), (Button, "Open")]),
            ],
        ),
        task(
            "settings",
            "Turn on dark mode",
            "Settings",
            "In a disposable profile starting in light mode, find Appearance, open System, turn on Dark mode and apply it; verify the theme changed.",
            &[
                (
                    "type Appearance into Find a setting",
                    &[(Edit, "Find a setting"), (Other, "Home")],
                ),
                (
                    "click System",
                    &[
                        (Edit, "Find a setting"),
                        (Button, "System"),
                        (Button, "Personalization"),
                    ],
                ),
                ("toggle Dark mode", system),
                ("click Apply", system),
            ],
        ),
        task(
            "browser-form",
            "Complete a local form",
            "Browser",
            "In a local-only test form, fill Taylor Example and taylor@example.invalid, check Newsletter updates and finish; verify the local result without sending any data.",
            &[
                ("type Taylor Example into Full name", form),
                ("type taylor@example.invalid into Email", form),
                ("toggle Newsletter updates", form),
                ("click Finish", form),
            ],
        ),
    ]
}
