use super::*;

fn chord(text: &str) -> Chord {
    text.parse()
        .unwrap_or_else(|error| panic!("{text}: {error}"))
}

fn window(handle: usize, process_id: u32, title: &str, process: &str) -> WindowInfo {
    WindowInfo {
        window: WindowRef {
            handle,
            process_id,
            thread_id: process_id + 1,
        },
        title: title.into(),
        class: "Window".into(),
        process: process.into(),
        owner: None,
    }
}

fn owned(mut info: WindowInfo, owner: &WindowInfo) -> WindowInfo {
    info.owner = Some(owner.window.handle);
    info
}

#[test]
fn chords_parse_case_and_space_insensitively_and_print_canonically() {
    for (text, canonical) in [
        ("Enter", "Enter"),
        ("return", "Enter"),
        ("esc", "Esc"),
        ("ctrl+s", "Ctrl+S"),
        ("Ctrl + Shift + n", "Ctrl+Shift+N"),
        ("shift+ctrl+N", "Ctrl+Shift+N"),
        ("Alt+F4", "Alt+F4"),
        ("f12", "F12"),
        ("Delete", "Delete"),
        ("Control+End", "Ctrl+End"),
        ("Ctrl++", "Ctrl+Plus"),
        ("Ctrl+-", "Ctrl+Minus"),
        ("ctrl+1", "Ctrl+1"),
        ("Shift+Tab", "Shift+Tab"),
        ("PgDn", "PageDown"),
    ] {
        assert_eq!(chord(text).to_string(), canonical, "{text}");
        assert_eq!(chord(canonical), chord(text), "{canonical} round-trips");
    }
}

#[test]
fn chords_refuse_ambiguous_unknown_and_desktop_wide_shortcuts() {
    for (text, error) in [
        ("", ChordError::Empty),
        ("Ctrl", ChordError::MissingKey),
        ("Ctrl+Shift", ChordError::MissingKey),
        ("Ctrl+S+A", ChordError::MultipleKeys),
        ("Ctrl+Ctrl+S", ChordError::DuplicateModifier),
        ("Win+R", ChordError::WindowsKey),
        ("Ctrl+Hyper", ChordError::UnknownKey("Hyper".into())),
        ("F25", ChordError::UnknownKey("F25".into())),
        ("Ctrl+", ChordError::UnknownKey(String::new())),
        ("Alt+Tab", ChordError::SystemWide),
        ("Alt+Shift+Tab", ChordError::SystemWide),
        ("Alt+Esc", ChordError::SystemWide),
        ("Ctrl+Esc", ChordError::SystemWide),
        ("Ctrl+Shift+Esc", ChordError::SystemWide),
        ("Ctrl+Alt+Delete", ChordError::SystemWide),
    ] {
        assert_eq!(text.parse::<Chord>(), Err(error), "{text:?}");
    }
    assert_eq!(
        Chord::key(Key::Letter('a')).check(),
        Err(ChordError::InvalidKey)
    );
    assert_eq!(
        Chord::key(Key::Function(0)).strokes(),
        Err(ChordError::InvalidKey)
    );
    assert_eq!(
        Chord::key(Key::Digit(10)).check(),
        Err(ChordError::InvalidKey)
    );
}

#[test]
fn chord_strokes_release_every_modifier_in_reverse_order() {
    let stroke = |virtual_key, up, extended| KeyStroke {
        virtual_key,
        up,
        extended,
    };
    assert_eq!(
        chord("Ctrl+Shift+N").strokes().unwrap(),
        [
            stroke(0x11, false, false),
            stroke(0x10, false, false),
            stroke(u16::from(b'N'), false, false),
            stroke(u16::from(b'N'), true, false),
            stroke(0x10, true, false),
            stroke(0x11, true, false),
        ]
    );
    assert_eq!(
        chord("Alt+F4").strokes().unwrap(),
        [
            stroke(0x12, false, false),
            stroke(0x73, false, false),
            stroke(0x73, true, false),
            stroke(0x12, true, false),
        ]
    );
    assert_eq!(
        chord("Delete").strokes().unwrap(),
        [stroke(0x2E, false, true), stroke(0x2E, true, true)]
    );
    assert_eq!(
        Chord::key(Key::Letter('S')).ctrl(),
        chord("Ctrl+S"),
        "builder and parser agree"
    );
    for text in ["Enter", "Ctrl+Shift+Alt+F24", "Ctrl+Plus", "Up"] {
        let strokes = chord(text).strokes().unwrap();
        let downs = strokes.iter().filter(|stroke| !stroke.up).count();
        assert_eq!(
            downs * 2,
            strokes.len(),
            "{text}: every key down has a key up"
        );
        assert!(strokes.last().unwrap().up, "{text}");
    }
}

#[test]
fn queries_match_titles_and_process_names_without_case_and_refuse_empty_queries() {
    let notepad = window(1, 10, "notes.txt - Notepad", "Notepad.exe");
    assert!(WindowQuery::process("notepad").matches(&notepad));
    assert!(WindowQuery::process("NOTEPAD.EXE").matches(&notepad));
    assert!(WindowQuery::process(r"C:\Windows\System32\notepad.exe").matches(&notepad));
    assert!(!WindowQuery::process("note").matches(&notepad));
    assert!(WindowQuery::title("NOTES.TXT - notepad").matches(&notepad));
    assert!(!WindowQuery::title("notes.txt").matches(&notepad));
    assert!(WindowQuery::title_contains("notes").matches(&notepad));
    let both = WindowQuery {
        title: Some(TitleMatch::Contains("notes".into())),
        process: Some("mspaint".into()),
    };
    assert!(!both.matches(&notepad), "every criterion must hold");
    for empty in [
        WindowQuery::default(),
        WindowQuery::title("  "),
        WindowQuery::process(".exe"),
    ] {
        assert_eq!(empty.check(), Err(DesktopError::EmptyQuery));
        assert!(!empty.matches(&notepad), "{empty:?} matches nothing");
    }
}

#[test]
fn selectors_name_exactly_one_live_window() {
    let first = window(1, 10, "a.txt - Notepad", "notepad.exe");
    let second = window(2, 11, "b.txt - Notepad", "notepad.exe");
    let paint = window(3, 12, "Untitled - Paint", "mspaint.exe");
    let windows = [first.clone(), second.clone(), paint.clone()];
    assert_eq!(
        select_window(
            &windows,
            &WindowSelector::Query(WindowQuery::process("mspaint"))
        ),
        Ok(paint)
    );
    assert_eq!(
        select_window(
            &windows,
            &WindowSelector::Query(WindowQuery::process("notepad"))
        ),
        Err(DesktopError::Ambiguous(vec![first.clone(), second.clone()]))
    );
    assert_eq!(
        select_window(
            &windows,
            &WindowSelector::Query(WindowQuery::process("calc"))
        ),
        Err(DesktopError::NoMatch)
    );
    assert_eq!(
        select_window(&windows, &WindowSelector::Window(second.window)),
        Ok(second.clone())
    );
    let reused = WindowRef {
        process_id: 99,
        ..second.window
    };
    assert_eq!(
        select_window(&windows, &WindowSelector::Window(reused)),
        Err(DesktopError::StaleWindow),
        "a handle now owned by another process is stale"
    );
}

#[test]
fn app_window_filter_skips_cloaked_tool_untitled_and_shell_windows() {
    assert!(is_app_window("Notepad", "Untitled - Notepad", 0x100, false));
    assert!(is_app_window("#32770", "Save As", 0, false));
    assert!(!is_app_window("Notepad", "Untitled - Notepad", 0, true));
    assert!(!is_app_window("Notepad", "   ", 0, false));
    assert!(!is_app_window("Floating", "Palette", 0x80, false));
    assert!(!is_app_window("Hint", "Hint", 0x0800_0000, false));
    assert!(!is_app_window("Shell_TrayWnd", "Taskbar", 0, false));
    assert!(!is_app_window("howlpcactionhint", "Howl", 0, false));
}

#[test]
fn app_names_cannot_smuggle_paths_urls_or_command_lines() {
    assert_eq!(
        AppSpec::executable_name("Notepad"),
        Ok("Notepad.exe".into())
    );
    assert_eq!(
        AppSpec::executable_name(" mspaint.EXE "),
        Ok("mspaint.EXE".into())
    );
    assert_eq!(
        AppSpec::executable_name("my-app_2"),
        Ok("my-app_2.exe".into())
    );
    for bad in [
        "",
        "..\\evil",
        "C:\\Windows\\notepad.exe",
        "https://example.test",
        "notepad & calc",
        "cmd /c del",
        ".hidden",
        "a\"b",
        &"x".repeat(65),
    ] {
        assert_eq!(
            AppSpec::executable_name(bad),
            Err(DesktopError::InvalidApp),
            "{bad:?}"
        );
    }
}

fn root() -> PathBuf {
    PathBuf::from(if cfg!(windows) { r"C:\apps" } else { "/apps" })
}

#[test]
fn app_resolution_prefers_registration_then_absolute_directories_only() {
    let system = root().join("system");
    let tools = root().join("tools");
    let registered = root().join("vendor").join("editor.exe");
    let files = [
        system.join("notepad.exe"),
        tools.join("notepad.exe"),
        tools.join("paint.exe"),
        registered.clone(),
        PathBuf::from("relative").join("rogue.exe"),
    ];
    let is_file = |path: &Path| files.iter().any(|file| file == path);
    let directories = [PathBuf::from("relative"), system.clone(), tools.clone()];
    let none = |_: &str| None;
    let resolve = |spec: AppSpec, registry: &dyn Fn(&str) -> Option<PathBuf>| {
        spec.resolve(registry, &directories, is_file)
    };
    assert_eq!(
        resolve(AppSpec::Name("notepad".into()), &none),
        Ok(system.join("notepad.exe")),
        "earlier directories win"
    );
    assert_eq!(
        resolve(AppSpec::Name("paint".into()), &none),
        Ok(tools.join("paint.exe"))
    );
    let registry = |file: &str| (file == "editor.exe").then(|| registered.clone());
    assert_eq!(
        resolve(AppSpec::Name("editor".into()), &registry),
        Ok(registered.clone())
    );
    assert_eq!(
        resolve(AppSpec::Name("rogue".into()), &none),
        Err(DesktopError::AppNotFound),
        "relative PATH entries, like the current directory, are never searched"
    );
    let bogus = |_: &str| Some(PathBuf::from("relative").join("rogue.exe"));
    assert_eq!(
        resolve(AppSpec::Name("rogue".into()), &bogus),
        Err(DesktopError::AppNotFound),
        "a relative registration is ignored"
    );
    assert_eq!(
        resolve(AppSpec::Path(tools.join("paint.exe")), &none),
        Ok(tools.join("paint.exe"))
    );
    assert_eq!(
        resolve(AppSpec::Path(tools.join("missing.exe")), &none),
        Err(DesktopError::AppNotFound)
    );
    assert_eq!(
        resolve(AppSpec::Path(PathBuf::from("paint.exe")), &none),
        Err(DesktopError::InvalidApp)
    );
    assert_eq!(
        resolve(AppSpec::Path(tools.join("paint.bat")), &none),
        Err(DesktopError::AppNotFound),
        "only executables launch"
    );
}

#[test]
fn a_whole_file_name_in_a_title_beats_a_stem_or_a_name_cut_at_a_dash() {
    let no_ids = |_: &WindowInfo| None;
    let east = window(1, 10, "Budget - East.txt - Notepad", "notepad.exe");
    let stem = window(2, 20, "Budget - Notepad", "notepad.exe");
    let wanted = window(3, 30, "Budget.xlsx - Excel", "excel.exe");
    let budget = ShellWindow::Named("Budget.xlsx".into());
    assert_eq!(
        attribute_opened(
            &[],
            &[east.clone(), stem.clone(), wanted.clone()],
            0,
            &budget,
            &no_ids
        ),
        Some((wanted, Attribution::Title))
    );
    assert_eq!(
        attribute_opened(&[], std::slice::from_ref(&east), 0, &budget, &no_ids),
        None,
        "a title cut at its first dash is not the file"
    );
    let dashed = ShellWindow::Named("Budget - East.txt".into());
    assert_eq!(
        attribute_opened(&[], &[stem, east.clone()], 0, &dashed, &no_ids),
        Some((east, Attribution::Title)),
        "a name with a dash in it is matched whole"
    );
}

#[test]
fn a_document_opened_through_the_shell_is_found_by_its_whole_file_name() {
    let no_ids = |_: &WindowInfo| None;
    let other = window(1, 10, "Budget.txt - Notepad", "notepad.exe");
    let wanted = window(2, 20, "Budget.xlsx - Excel", "excel.exe");
    let budget = ShellWindow::Named("Budget.xlsx".into());
    assert_eq!(
        attribute_opened(&[], &[other.clone(), wanted.clone()], 0, &budget, &no_ids),
        Some((wanted, Attribution::Title))
    );
    assert_eq!(
        attribute_opened(&[], &[other], 0, &budget, &no_ids),
        None,
        "another file with the same stem is not it"
    );
    let hidden_extension = window(3, 30, "Budget - Excel", "excel.exe");
    assert_eq!(
        attribute_opened(
            &[],
            std::slice::from_ref(&hidden_extension),
            0,
            &budget,
            &no_ids
        ),
        Some((hidden_extension, Attribution::Title)),
        "a title that leaves the extension out still names it"
    );
}

#[test]
fn a_shell_open_is_attributed_by_its_process_then_the_identity_of_a_new_window() {
    let existing = window(1, 10, "Downloads", "explorer.exe");
    let before = [existing.clone()];
    let no_ids = |_: &WindowInfo| None;
    let frame = window(8, 80, "Calculator", "ApplicationFrameHost.exe");
    let calculator = |found: &WindowInfo| {
        (found.window == frame.window).then(|| "Microsoft.WindowsCalculator!App".to_owned())
    };
    assert_eq!(
        attribute_opened(
            &before,
            &[frame.clone(), existing.clone()],
            0,
            &ShellWindow::App("Microsoft.WindowsCalculator!App".into()),
            &calculator
        ),
        Some((frame.clone(), Attribution::Title)),
        "a Store app's frame by its app user model id"
    );
    let counter = window(7, 70, "Word count - Notepad", "notepad.exe");
    let password = window(6, 60, "Enter password", "KeePass.exe");
    let word = window(9, 90, "Document1 - Word", "WINWORD.EXE");
    assert_eq!(
        attribute_opened(
            &before,
            &[counter.clone(), password.clone(), word.clone()],
            0,
            &ShellWindow::Program("winword".into()),
            &no_ids
        ),
        Some((word.clone(), Attribution::ProcessName)),
        "a title that mentions the app is not the app"
    );
    assert_eq!(
        attribute_opened(
            &before,
            &[counter.clone(), password],
            0,
            &ShellWindow::Program("winword".into()),
            &no_ids
        ),
        None
    );
    let document = window(9, 90, "report.docx - Word", "WINWORD.EXE");
    let mention = window(
        11,
        91,
        "Notes on report.docx and more - Notepad",
        "notepad.exe",
    );
    assert_eq!(
        attribute_opened(
            &before,
            &[mention, document.clone(), existing.clone()],
            0,
            &ShellWindow::Named("report.docx".into()),
            &no_ids
        ),
        Some((document, Attribution::Title)),
        "a document by the title it starts with"
    );
    let launched = window(10, 50, "Song - Artist", "Spotify.exe");
    assert_eq!(
        attribute_opened(
            &before,
            std::slice::from_ref(&launched),
            50,
            &ShellWindow::Unknown,
            &no_ids
        ),
        Some((launched, Attribution::LaunchedProcess))
    );
    assert_eq!(
        attribute_opened(
            &before,
            &before,
            0,
            &ShellWindow::Named("Downloads".into()),
            &no_ids
        ),
        None,
        "a window that was already open is not the one this opened"
    );
    assert_eq!(
        attribute_opened(
            &before,
            &[frame, existing],
            0,
            &ShellWindow::Unknown,
            &no_ids
        ),
        None,
        "with nothing to tell it apart, a new window is no evidence"
    );
}

#[test]
fn launches_are_attributed_by_process_then_name_then_foreground() {
    let existing = window(1, 10, "notes - Notepad", "notepad.exe");
    let before = [existing.clone()];
    let splash = owned(window(5, 50, "Loading", "app.exe"), &existing);
    let main = window(6, 50, "App", "app.exe");
    assert_eq!(
        attribute_launch(
            &before,
            &[splash.clone(), main.clone(), existing.clone()],
            50,
            "app.exe",
            None,
            false
        ),
        Some((main.clone(), Attribution::LaunchedProcess)),
        "the launched process's unowned window wins over its splash"
    );
    let handed_off = window(7, 70, "Untitled - Notepad", "Notepad.exe");
    assert_eq!(
        attribute_launch(
            &before,
            &[handed_off.clone(), existing.clone()],
            50,
            "notepad.exe",
            None,
            false
        ),
        Some((handed_off.clone(), Attribution::ProcessName))
    );
    let frame = window(8, 80, "Calculator", "ApplicationFrameHost.exe");
    assert_eq!(
        attribute_launch(
            &before,
            &[frame.clone(), existing.clone()],
            50,
            "calc.exe",
            Some(frame.window),
            false
        ),
        None,
        "a new window in front is not the launch without a process or name match"
    );
    let outlook = window(88, 88, "Inbox - Outlook", "outlook.exe");
    for allow_reuse in [false, true] {
        assert_eq!(
            attribute_launch(
                &[],
                std::slice::from_ref(&outlook),
                42,
                "notepad.exe",
                Some(outlook.window),
                allow_reuse,
            ),
            None,
            "another app opening while Notepad starts is never returned as Notepad"
        );
    }
    assert_eq!(
        attribute_launch(
            &before,
            &[frame.clone(), existing.clone()],
            50,
            "calc.exe",
            None,
            false
        ),
        None,
        "an unrelated new window in the background is not claimed"
    );
    let other = window(9, 90, "Other", "other.exe");
    assert_eq!(
        attribute_launch(
            &before,
            &[frame.clone(), other, existing.clone()],
            50,
            "calc.exe",
            Some(frame.window),
            false
        ),
        None,
        "two new windows of unknown origin are not guessed between"
    );
    assert_eq!(
        attribute_launch(
            &before,
            &before,
            50,
            "notepad.exe",
            Some(existing.window),
            false
        ),
        None,
        "reuse is only accepted once the caller allows it"
    );
    assert_eq!(
        attribute_launch(
            &before,
            &before,
            50,
            "notepad.exe",
            Some(existing.window),
            true
        ),
        Some((existing.clone(), Attribution::Reused))
    );
    assert_eq!(
        attribute_launch(
            &before,
            &before,
            50,
            "mspaint.exe",
            Some(existing.window),
            true
        ),
        None,
        "another program's window in front is not a reuse"
    );
}

#[test]
fn key_press_changes_report_closure_titles_dialogs_and_foreground_moves() {
    let target = window(1, 10, "Untitled - Notepad", "notepad.exe");
    let elsewhere = window(2, 20, "Other", "other.exe");
    let before = [target.clone(), elsewhere.clone()];
    assert_eq!(
        window_changes(
            &target,
            &before,
            &before,
            Some("Untitled - Notepad"),
            Some(&target)
        ),
        []
    );
    let dialog = owned(window(3, 10, "Save As", "notepad.exe"), &target);
    assert_eq!(
        window_changes(
            &target,
            &before,
            &[dialog.clone(), target.clone(), elsewhere.clone()],
            Some("Untitled - Notepad"),
            Some(&dialog),
        ),
        [WindowChange::Opened(dialog.clone())],
        "a dialog in front is reported once, as opened"
    );
    assert_eq!(
        window_changes(
            &target,
            &before,
            std::slice::from_ref(&elsewhere),
            None,
            Some(&elsewhere)
        ),
        [
            WindowChange::Closed,
            WindowChange::Foreground(elsewhere.clone())
        ]
    );
    assert_eq!(
        window_changes(
            &target,
            &before,
            &before,
            Some("notes.txt - Notepad"),
            Some(&target)
        ),
        [WindowChange::TitleChanged {
            from: "Untitled - Notepad".into(),
            to: "notes.txt - Notepad".into()
        }]
    );
    assert_eq!(
        window_changes(
            &target,
            &before,
            &before,
            Some("Untitled - Notepad"),
            Some(&dialog),
        ),
        [WindowChange::Opened(dialog.clone())],
        "a new dialog of the target in front counts as opened before it is listed"
    );
    let unrelated = window(4, 40, "Toast", "other.exe");
    assert_eq!(
        window_changes(
            &target,
            &before,
            &[unrelated, target.clone(), elsewhere.clone()],
            Some("Untitled - Notepad"),
            Some(&target),
        ),
        [],
        "another process's new background window is not attributed to the key"
    );
}

#[test]
fn reports_verify_only_positive_evidence() {
    let target = window(1, 10, "Untitled - Notepad", "notepad.exe");
    let dialog = owned(window(2, 10, "Save As", "notepad.exe"), &target);
    let pressed = |changes| {
        DesktopReport::Pressed(PressReport {
            target: target.clone(),
            chord: chord("Ctrl+S"),
            changes,
            foreground: Some(target.clone()),
        })
    };
    assert_eq!(pressed(Vec::new()).verification(), Verification::Unknown);
    assert_eq!(
        pressed(vec![WindowChange::Closed]).verification(),
        Verification::Verified
    );
    let switched = |foreground: Option<WindowInfo>| SwitchReport {
        window: target.clone(),
        restored: false,
        foreground,
    };
    assert!(switched(Some(target.clone())).activated());
    assert!(
        switched(Some(dialog.clone())).activated(),
        "its own dialog in front counts"
    );
    assert!(!switched(Some(window(3, 30, "Other", "other.exe"))).activated());
    assert!(!switched(None).activated());
    assert_eq!(
        DesktopReport::Switched(switched(None)).verification(),
        Verification::Unknown
    );
    let waited = |met| {
        DesktopReport::Waited(WaitReport {
            condition: WaitCondition::Appears(WindowQuery::title("Save As")),
            met,
            window: None,
            already: false,
            elapsed: Duration::from_millis(500),
        })
    };
    assert_eq!(waited(true).verification(), Verification::Verified);
    assert_eq!(waited(false).verification(), Verification::Unknown);
    let opened = |window| {
        DesktopReport::Opened(OpenReport {
            program: PathBuf::from("notepad.exe"),
            process_id: 10,
            window,
            unattributed: Vec::new(),
            exit_code: None,
        })
    };
    assert_eq!(opened(None).verification(), Verification::Unknown);
    assert_eq!(
        opened(Some((target.clone(), Attribution::LaunchedProcess))).verification(),
        Verification::Verified
    );
}

#[test]
fn fixture_desktop_opens_switches_presses_and_waits_without_sleeping() {
    let mut desktop = FixtureDesktop::new([("notepad.exe".into(), "Untitled - Notepad".into())]);
    assert!(desktop.is_simulated());
    let DesktopReport::Opened(opened) = desktop
        .execute(&DesktopAction::Open {
            app: AppSpec::Name("Notepad".into()),
            timeout: Duration::from_secs(5),
        })
        .unwrap()
    else {
        panic!("open reports an opened window")
    };
    let (notepad, _) = opened.window.unwrap();
    assert_eq!(
        desktop.execute(&DesktopAction::Open {
            app: AppSpec::Name("calc".into()),
            timeout: Duration::from_secs(5),
        }),
        Err(DesktopError::AppNotFound)
    );
    let press = DesktopAction::Press {
        target: WindowSelector::Query(WindowQuery::process("notepad")),
        chord: chord("Ctrl+S"),
    };
    assert_eq!(
        desktop.execute(&press).unwrap().verification(),
        Verification::Unknown,
        "a recorded key press has no evidence of an effect"
    );
    assert_eq!(desktop.pressed, [(notepad.window, chord("Ctrl+S"))]);
    let report = desktop
        .execute(&DesktopAction::SwitchTo(WindowSelector::Window(
            notepad.window,
        )))
        .unwrap();
    assert_eq!(report.verification(), Verification::Verified);
    let timeout = Duration::from_secs(3);
    let DesktopReport::Waited(missing) = desktop
        .execute(&DesktopAction::Wait {
            condition: WaitCondition::Appears(WindowQuery::title("Save As")),
            timeout,
        })
        .unwrap()
    else {
        panic!("wait reports")
    };
    assert!(!missing.met);
    assert_eq!(missing.elapsed, timeout);
    assert_eq!(
        desktop.execute(&DesktopAction::Wait {
            condition: WaitCondition::Appears(WindowQuery::default()),
            timeout,
        }),
        Err(DesktopError::EmptyQuery)
    );
    assert_eq!(
        desktop.execute(&DesktopAction::Wait {
            condition: WaitCondition::ClosesWindow(notepad.window),
            timeout: MAX_WAIT + Duration::from_millis(1),
        }),
        Err(DesktopError::TimeoutTooLong)
    );
    desktop.windows.clear();
    assert_eq!(
        desktop.execute(&press),
        Err(DesktopError::NoMatch),
        "keys are never sent to whatever else is open"
    );
    assert_eq!(
        desktop.execute(&DesktopAction::Press {
            target: WindowSelector::Window(notepad.window),
            chord: chord("Enter"),
        }),
        Err(DesktopError::StaleWindow)
    );
}

#[test]
fn targets_exclude_shell_cloaked_and_howl_windows_by_reference_or_query() {
    let own = 4242;
    let notepad = window(1, 10, "Untitled - Notepad", "notepad.exe");
    let mut desktop = window(2, 20, "Program Manager", "explorer.exe");
    desktop.class = "Progman".into();
    let mut taskbar = window(3, 20, "Taskbar", "explorer.exe");
    taskbar.class = "Shell_TrayWnd".into();
    let mut confirm = window(4, own, "Howl \u{b7} Confirm action", "howl-tray.exe");
    confirm.class = "#32770".into();
    assert!(is_target_window(&notepad, 0, false, own));
    assert!(!is_target_window(&desktop, 0, false, own));
    assert!(!is_target_window(&taskbar, 0, false, own));
    assert!(!is_target_window(&notepad, 0, true, own), "cloaked");
    assert!(!is_target_window(&notepad, 0x80, false, own), "tool window");
    assert!(
        !is_target_window(&confirm, 0, false, own),
        "Howl's own confirmation dialog is never a target"
    );
    assert!(
        is_target_window(&confirm, 0, false, 1),
        "another process's dialog is"
    );

    let windows = [desktop.clone(), taskbar.clone(), notepad.clone()];
    for shell in [&desktop, &taskbar] {
        assert_eq!(
            select_window(&windows, &WindowSelector::Window(shell.window)),
            Err(DesktopError::NotAppWindow),
            "{}",
            shell.class
        );
    }
    assert_eq!(
        select_window(
            &windows,
            &WindowSelector::Query(WindowQuery::process("explorer"))
        ),
        Err(DesktopError::NoMatch),
        "a query never selects shell windows either"
    );
    let mut fixture = FixtureDesktop::new([]);
    fixture.windows = windows.to_vec();
    assert_eq!(
        fixture.execute(&DesktopAction::Press {
            target: WindowSelector::Window(desktop.window),
            chord: chord("Alt+F4"),
        }),
        Err(DesktopError::NotAppWindow),
        "Alt+F4 never reaches the desktop, where it would open Shut Down Windows"
    );
    assert_eq!(
        fixture.execute(&DesktopAction::SwitchTo(WindowSelector::Window(
            taskbar.window
        ))),
        Err(DesktopError::NotAppWindow)
    );
    assert!(fixture.pressed.is_empty());
}

#[test]
fn a_failed_scan_is_no_evidence_of_a_window_appearing_or_closing() {
    let notepad = window(1, 10, "Untitled - Notepad", "notepad.exe");
    let query = WindowQuery::process("notepad");
    let live = |_| true;
    assert_eq!(
        check_wait(&WaitCondition::Closes(query.clone()), None, live),
        (false, None),
        "an interrupted scan does not mean the window closed"
    );
    assert_eq!(
        check_wait(&WaitCondition::Appears(query.clone()), None, live),
        (false, None)
    );
    assert_eq!(
        check_wait(&WaitCondition::Closes(query.clone()), Some(&[]), live),
        (true, None)
    );
    assert_eq!(
        check_wait(
            &WaitCondition::Closes(query.clone()),
            Some(std::slice::from_ref(&notepad)),
            live
        ),
        (false, Some(notepad.clone()))
    );
    assert_eq!(
        check_wait(
            &WaitCondition::Appears(query),
            Some(std::slice::from_ref(&notepad)),
            live
        ),
        (true, Some(notepad.clone()))
    );
    assert_eq!(
        check_wait(&WaitCondition::ClosesWindow(notepad.window), None, |_| {
            false
        }),
        (true, None),
        "closure of one window is read from the window itself, not the scan"
    );
}

#[test]
fn keys_windows_took_none_of_sent_nothing_and_some_of_may_have_arrived() {
    let strokes = chord("4").strokes().unwrap();
    assert_eq!(DesktopError::from_sent(2, &strokes), Ok(()));
    let none = DesktopError::from_sent(0, &strokes).unwrap_err();
    assert!(none.sent_nothing(), "{none:?}");
    let some = DesktopError::from_sent(1, &strokes).unwrap_err();
    assert!(!some.sent_nothing(), "{some:?}");
}

/// A chord types its key only once Windows takes the key's own key-down; a modifier
/// alone types nothing.
#[test]
fn a_chord_whose_key_down_windows_did_not_take_sent_nothing() {
    let strokes = chord("shift+a").strokes().unwrap();
    assert_eq!(DesktopError::from_sent(4, &strokes), Ok(()));
    for accepted in [0, 1] {
        let error = DesktopError::from_sent(accepted, &strokes).unwrap_err();
        assert!(error.sent_nothing(), "{accepted}: {error:?}");
    }
    for accepted in [2, 3] {
        let error = DesktopError::from_sent(accepted, &strokes).unwrap_err();
        assert!(!error.sent_nothing(), "{accepted}: {error:?}");
    }
}

#[test]
fn a_called_off_launch_never_starts_and_a_started_one_cannot_be_called_off() {
    let gate = LaunchGate::default();
    assert_eq!(
        gate.call_off(),
        CalledOff::NotStarted,
        "nothing had started"
    );
    assert!(!gate.start(), "a called-off launch starts nothing");

    let gate = LaunchGate::default();
    assert!(gate.start(), "the first pass may start it");
    assert!(!gate.start(), "it starts once");
    gate.started();
    assert!(gate.started_yet());
    assert_eq!(
        gate.call_off(),
        CalledOff::Started,
        "the program had started"
    );
}

#[test]
fn a_failed_spawn_counts_as_nothing_opened() {
    let gate = LaunchGate::default();
    assert!(gate.start(), "the program is allowed to try");
    gate.failed();
    assert!(!gate.started_yet());
    assert_eq!(
        gate.call_off(),
        CalledOff::NotStarted,
        "a failed spawn counts as nothing opened"
    );
}

#[test]
fn a_fixture_launch_behind_a_called_off_gate_opens_nothing() {
    let gate = Arc::new(LaunchGate::default());
    let mut desktop =
        FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]);
    desktop.gate = Some(gate.clone());
    assert_eq!(gate.call_off(), CalledOff::NotStarted);
    let opened = desktop.execute(&DesktopAction::Open {
        app: AppSpec::Name("notepad".into()),
        timeout: Duration::from_secs(5),
    });
    assert!(matches!(opened, Err(DesktopError::CalledOff)), "{opened:?}");
    assert!(desktop.windows.is_empty(), "nothing opened");
}
