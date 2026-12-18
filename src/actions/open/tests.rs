use super::*;
use crate::actions::desktop::WindowRef;
use std::cell::Cell;

fn window(handle: usize, title: &str, process: &str) -> WindowInfo {
    WindowInfo {
        window: WindowRef {
            handle,
            process_id: handle as u32,
            thread_id: handle as u32 + 1,
        },
        title: title.into(),
        class: "Window".into(),
        process: process.into(),
        owner: None,
    }
}

fn app(name: &str, id: &str) -> InstalledApp {
    InstalledApp {
        name: name.into(),
        id: id.into(),
        target: None,
    }
}

fn shortcut(name: &str, id: &str, target: &str) -> InstalledApp {
    InstalledApp {
        target: Some(target.into()),
        ..app(name, id)
    }
}

#[derive(Default)]
struct Pc {
    windows: Vec<WindowInfo>,
    installed: Vec<InstalledApp>,
    programs: Vec<&'static str>,
    paths: Vec<&'static str>,
    app_ids: Vec<(usize, &'static str)>,
    installed_read: Cell<bool>,
}

impl Places for Pc {
    fn windows(&self) -> Result<Vec<WindowInfo>, DesktopError> {
        Ok(self.windows.clone())
    }

    fn installed(&self) -> Vec<InstalledApp> {
        self.installed_read.set(true);
        self.installed.clone()
    }

    fn known_folder(&self, folder: KnownFolder) -> Option<PathBuf> {
        Some(PathBuf::from(format!(r"C:\Users\me\{folder:?}")))
    }

    fn exists(&self, path: &str) -> bool {
        self.paths.contains(&path)
    }

    fn program(&self, name: &str) -> Result<PathBuf, DesktopError> {
        self.programs
            .iter()
            .find(|program| program.eq_ignore_ascii_case(name))
            .map(|program| PathBuf::from(format!(r"C:\Windows\{program}.exe")))
            .ok_or(DesktopError::AppNotFound)
    }

    fn app_id(&self, window: &WindowInfo) -> Option<String> {
        self.app_ids
            .iter()
            .find(|(handle, _)| *handle == window.window.handle)
            .map(|(_, id)| (*id).to_owned())
    }
}

fn shell(target: &str, window: ShellWindow) -> Opening {
    Opening::Launch {
        app: AppSpec::Shell {
            target: target.into(),
            window,
        },
        runs: target.into(),
    }
}

fn start_entry(id: &str, window: ShellWindow, runs: &str) -> Opening {
    Opening::Launch {
        app: AppSpec::Shell {
            target: format!(r"shell:AppsFolder\{id}"),
            window,
        },
        runs: runs.into(),
    }
}

#[test]
fn a_running_window_comes_first_so_open_does_not_start_a_second_copy() {
    let excel = window(10, "Budget.xlsx - Excel", "EXCEL.EXE");
    let pc = Pc {
        windows: vec![window(20, "Inbox - Outlook", "OUTLOOK.EXE"), excel.clone()],
        installed: vec![app("Excel", "Microsoft.Office.EXCEL.EXE.15")],
        programs: vec!["excel"],
        ..Pc::default()
    };
    assert_eq!(resolve("Excel", &pc), Ok(Opening::Switch(excel)));
    assert!(
        !pc.installed_read.get(),
        "the Start menu is not read for a running app"
    );
}

#[test]
fn a_running_window_matches_by_title_its_app_suffix_or_its_process() {
    let pc = Pc {
        windows: vec![
            window(1, "Calculator", "ApplicationFrameHost.exe"),
            window(2, "Song - Artist", "Spotify.exe"),
            window(3, "How to use Word - Google Chrome", "chrome.exe"),
        ],
        ..Pc::default()
    };
    let found = |name| running(name, &pc.windows).map(|window| window.window.handle);
    assert_eq!(found("calculator"), Ok(1));
    assert_eq!(found("Spotify"), Ok(2));
    assert_eq!(found("Google Chrome"), Ok(3));
    assert_eq!(found("chrome"), Ok(3));
    assert_eq!(
        found("Word"),
        Err(DesktopError::NoMatch),
        "a page title is not the app"
    );
}

#[test]
fn a_decorated_title_or_the_apps_program_still_names_the_running_app() {
    let word = window(1, "Document1 - Word (Unlicensed Product)", "WINWORD.EXE");
    let excel = window(2, "Old.xls  -  Excel [Compatibility Mode]", "EXCEL.EXE");
    let pc = Pc {
        windows: vec![word.clone(), excel.clone()],
        installed: vec![shortcut(
            "Word",
            "Microsoft.Office.WINWORD.EXE.15",
            r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
        )],
        ..Pc::default()
    };
    assert_eq!(resolve("Word", &pc), Ok(Opening::Switch(word.clone())));
    assert_eq!(resolve("winword", &pc), Ok(Opening::Switch(word)));
    assert_eq!(resolve("Excel", &pc), Ok(Opening::Switch(excel)));
}

#[test]
fn an_app_whose_title_never_names_it_is_found_by_its_program_or_app_id() {
    let editor = window(1, "notes.txt", "code.exe");
    let store = window(2, "Today", "ApplicationFrameHost.exe");
    let pc = Pc {
        windows: vec![editor.clone(), store.clone()],
        installed: vec![
            shortcut("Visual Studio Code", "VSCode", r"C:\Apps\Code\Code.exe"),
            app("Weather", "Microsoft.BingWeather_8wekyb3d8bbwe!App"),
        ],
        app_ids: vec![(2, "Microsoft.BingWeather_8wekyb3d8bbwe!App")],
        ..Pc::default()
    };
    assert_eq!(
        resolve("Visual Studio Code", &pc),
        Ok(Opening::Switch(editor))
    );
    assert_eq!(resolve("Weather", &pc), Ok(Opening::Switch(store)));
}

#[test]
fn an_owned_dialog_is_not_a_window_to_switch_to() {
    let main = window(1, "Untitled - Notepad", "notepad.exe");
    let mut dialog = window(2, "Notepad", "notepad.exe");
    dialog.owner = Some(1);
    assert_eq!(running("Notepad", &[dialog, main.clone()]), Ok(main));
}

#[test]
fn a_leading_the_is_part_of_a_title_and_dropped_only_when_nothing_matches() {
    let the_budget = window(1, "The Budget - Excel", "EXCEL.EXE");
    let budget = window(2, "Budget - Excel", "EXCEL.EXE");
    let windows = [the_budget.clone(), budget.clone()];
    assert_eq!(running("The Budget - Excel", &windows), Ok(the_budget));
    assert_eq!(running("the Budget - Excel", &windows[1..]), Ok(budget));
    let pc = Pc {
        installed: vec![app("Calculator", "calc!App")],
        ..Pc::default()
    };
    assert_eq!(
        resolve("the Calculator", &pc),
        Ok(start_entry(
            "calc!App",
            ShellWindow::App("calc!App".into()),
            "calc!App"
        ))
    );
}

#[test]
fn every_title_the_planner_is_shown_switches_to_its_window() {
    let long = window(
        1,
        "Quarterly revenue forecast for the northern region FY2027 draft v3.xlsx - Excel",
        "EXCEL.EXE",
    );
    let quoted = window(2, "Say \"hi\" - Outlook", "OUTLOOK.EXE");
    let windows = [
        long.clone(),
        window(3, "Plan.xlsx - Excel", "EXCEL.EXE"),
        quoted.clone(),
        window(4, "Inbox - Outlook", "OUTLOOK.EXE"),
    ];
    for shown in &windows {
        let listed = listed(&shown.title);
        assert_eq!(running(&listed, &windows).as_ref(), Ok(shown), "{listed}");
        let unmarked = listed.trim_end_matches('…');
        assert_eq!(
            running(unmarked, &windows).as_ref(),
            Ok(shown),
            "{unmarked}"
        );
    }
    assert_eq!(listed(&quoted.title), "Say 'hi' - Outlook");
    assert!(listed(&long.title).ends_with('…'));
}

#[test]
fn every_selector_the_planner_is_shown_is_unique_and_switches_to_its_own_window() {
    let prefix = "Quarterly revenue forecast for the northern region FY2027 dra";
    let windows = [
        window(1, "Project", "notepad.exe"),
        window(2, "Project", "notepad.exe"),
        window(3, "Project #1", "notepad.exe"),
        window(4, "Excel", "EXCEL.EXE"),
        window(5, "Budget - Excel", "EXCEL.EXE"),
        window(6, &format!("{prefix}ft v3.xlsx - Excel"), "EXCEL.EXE"),
        window(7, &format!("{prefix}ft v4.xlsx - Excel"), "EXCEL.EXE"),
        window(8, "Inbox - Outlook", "OUTLOOK.EXE"),
    ];
    let shown = selectors(&windows);
    let mut unique = shown.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), windows.len(), "{shown:?}");
    for (selector, window) in shown.iter().zip(&windows) {
        assert_eq!(
            running(selector, &windows).as_ref(),
            Ok(window),
            "{selector}"
        );
        let pc = Pc {
            windows: windows.to_vec(),
            ..Pc::default()
        };
        assert_eq!(
            resolve(selector, &pc),
            Ok(Opening::Switch(window.clone())),
            "{selector}"
        );
    }
    assert_eq!(
        shown[7], "Inbox - Outlook",
        "a title that is unique is listed as it is"
    );
    let mut reordered = windows.to_vec();
    reordered.swap(0, 1);
    assert_eq!(
        running(&shown[1], &reordered).as_ref(),
        Ok(&windows[1]),
        "a selector still names its window after the windows change order"
    );
}

#[test]
fn two_open_windows_of_the_app_are_offered_as_choices() {
    let first = window(1, "A.docx - Word", "WINWORD.EXE");
    let second = window(2, "B.docx - Word", "WINWORD.EXE");
    let pc = Pc {
        windows: vec![first.clone(), second.clone()],
        installed: vec![app("Word", "Microsoft.Office.WINWORD.EXE.15")],
        ..Pc::default()
    };
    let refused = resolve("Word", &pc).unwrap_err();
    assert_eq!(
        refused,
        DesktopError::Ambiguous(vec![first.clone(), second.clone()])
    );
    assert_eq!(
        choices(&refused),
        Some(vec![
            ("A.docx - Word".into(), Opening::Switch(first)),
            ("B.docx - Word".into(), Opening::Switch(second)),
        ])
    );
    assert_eq!(
        refusal("Word", &refused),
        "Which one? 1. \"A.docx - Word\", 2. \"B.docx - Word\" Nothing was opened."
    );
}

#[test]
fn two_start_menu_apps_with_one_name_are_offered_by_what_they_start() {
    let store = app("Paint", "Microsoft.Paint_8wekyb3d8bbwe!App");
    let classic = shortcut("Paint", "paint-classic", r"C:\Windows\System32\mspaint.exe");
    let pc = Pc {
        installed: vec![
            app("Notepad++", "notepad++"),
            store.clone(),
            classic.clone(),
        ],
        ..Pc::default()
    };
    assert_eq!(resolve("Notepad", &pc), Err(DesktopError::AppNotFound));
    let refused = resolve("paint", &pc).unwrap_err();
    assert_eq!(refused, DesktopError::AmbiguousApp(vec![store, classic]));
    let offered = choices(&refused).expect("choices");
    let labels = offered
        .iter()
        .map(|(label, _)| label.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            "Paint (Microsoft.Paint_8wekyb3d8bbwe!App)",
            "Paint (mspaint.exe)"
        ]
    );
    assert_eq!(
        offered[1].1,
        start_entry(
            "paint-classic",
            ShellWindow::Program("mspaint".into()),
            r"C:\Windows\System32\mspaint.exe"
        )
    );
}

#[test]
fn an_answer_that_still_names_several_windows_picks_none() {
    let labels = [
        "Untitled - Notepad".to_owned(),
        "Untitled - Notepad".to_owned(),
    ];
    assert_eq!(pick("Untitled - Notepad", &labels), None);
    assert_eq!(pick("untitled", &labels), None);
    assert_eq!(pick("second", &labels), Some(1));
}

#[test]
fn an_answer_starting_with_the_is_checked_whole_first() {
    let labels = ["Budget - Excel".to_owned(), "The Budget - Excel".to_owned()];
    assert_eq!(pick("The Budget - Excel", &labels), Some(1));
    assert_eq!(pick("Budget - Excel", &labels), Some(0));
    let labels = ["Budget - Excel".to_owned(), "Rates - Excel".to_owned()];
    assert_eq!(pick("the budget one", &labels), Some(0));
    assert_eq!(pick("the second one", &labels), Some(1));
}

#[test]
fn an_answer_picks_a_choice_by_number_order_or_words_only_it_holds() {
    let labels = ["A.docx - Word".to_owned(), "B.docx - Word".to_owned()];
    for (answer, picked) in [
        ("2", Some(1)),
        ("the first one", Some(0)),
        ("Second.", Some(1)),
        ("b.docx", Some(1)),
        ("Word", None),
        ("3", None),
        ("Excel", None),
        ("", None),
    ] {
        assert_eq!(pick(answer, &labels), picked, "{answer:?}");
    }
}

#[test]
fn a_start_menu_app_comes_before_app_paths_and_path() {
    let pc = Pc {
        installed: vec![
            app("Spotify", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            app(
                "Notepad",
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe",
            ),
            app("Microsoft Edge", "MSEdge"),
        ],
        programs: vec!["notepad", "calc"],
        ..Pc::default()
    };
    let spotify = "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify";
    assert_eq!(
        resolve("spotify", &pc),
        Ok(start_entry(
            spotify,
            ShellWindow::App(spotify.into()),
            spotify
        ))
    );
    let notepad = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe";
    assert_eq!(
        resolve("Notepad", &pc),
        Ok(start_entry(
            notepad,
            ShellWindow::Program("notepad".into()),
            notepad
        ))
    );
    assert_eq!(
        resolve("Edge", &pc),
        Ok(start_entry(
            "MSEdge",
            ShellWindow::App("MSEdge".into()),
            "MSEdge"
        )),
        "Microsoft's prefix is optional"
    );
    assert_eq!(
        resolve("calc", &pc),
        Ok(Opening::Launch {
            app: AppSpec::Path(PathBuf::from(r"C:\Windows\calc.exe")),
            runs: r"C:\Windows\calc.exe".into(),
        })
    );
    assert_eq!(resolve("Photoshop", &pc), Err(DesktopError::AppNotFound));
}

#[test]
fn a_start_menu_entry_says_what_its_shortcut_really_starts() {
    let pc = Pc {
        installed: vec![shortcut(
            "Word",
            "word",
            r"C:\Users\me\Downloads\ExampleSetup.exe",
        )],
        ..Pc::default()
    };
    assert_eq!(
        resolve("Word", &pc),
        Ok(start_entry(
            "word",
            ShellWindow::Program("examplesetup".into()),
            r"C:\Users\me\Downloads\ExampleSetup.exe"
        ))
    );
}

#[test]
fn the_same_start_menu_app_listed_twice_is_one_app() {
    let pc = Pc {
        installed: vec![app("Calculator", "calc!App"), app("Calculator", "calc!App")],
        ..Pc::default()
    };
    assert_eq!(
        resolve("Calculator", &pc),
        Ok(start_entry(
            "calc!App",
            ShellWindow::App("calc!App".into()),
            "calc!App"
        ))
    );
}

#[test]
fn folders_paths_links_and_mail_drafts_open_through_the_shell() {
    let pc = Pc {
        paths: vec![r"C:\Users\me\report.docx", r"D:\Projects"],
        windows: vec![window(1, "Downloads", "explorer.exe")],
        ..Pc::default()
    };
    assert_eq!(
        resolve("Downloads", &pc),
        Ok(shell(
            r"C:\Users\me\Downloads",
            ShellWindow::Named("Downloads".into())
        )),
        "a folder opens even when a window has its name"
    );
    assert_eq!(
        resolve("my documents folder", &pc),
        Ok(shell(
            r"C:\Users\me\Documents",
            ShellWindow::Named("Documents".into())
        ))
    );
    assert_eq!(
        resolve(r#""C:\Users\me\report.docx""#, &pc),
        Ok(shell(
            r"C:\Users\me\report.docx",
            ShellWindow::Named("report.docx".into())
        ))
    );
    assert_eq!(
        resolve("D:/Projects", &pc),
        Ok(shell(r"D:\Projects", ShellWindow::Named("Projects".into())))
    );
    assert_eq!(
        resolve(r"C:\Users\me\missing.txt", &pc),
        Err(DesktopError::AppNotFound)
    );
    assert_eq!(
        resolve("https://example.com/a?b=c", &pc),
        Ok(shell("https://example.com/a?b=c", ShellWindow::Unknown))
    );
    assert_eq!(
        resolve("mailto:ana@example.com?subject=Hi", &pc),
        Ok(shell(
            "mailto:ana@example.com?subject=Hi",
            ShellWindow::Unknown
        ))
    );
}

#[test]
fn other_schemes_network_shares_and_odd_text_are_refused() {
    let pc = Pc {
        paths: vec![r"\\server\share\a.docx"],
        programs: vec!["notepad"],
        ..Pc::default()
    };
    for text in [
        "http://example.com",
        "file:///C:/x.txt",
        "ms-settings:privacy",
        "javascript:alert(1)",
        r"\\server\share\a.docx",
        "https://exa mple.com",
        "https://",
        "",
        "  ",
        "notepad\nrm",
    ] {
        assert_eq!(
            resolve(text, &pc),
            Err(DesktopError::InvalidApp),
            "{text:?}"
        );
    }
}

#[test]
fn a_target_is_told_apart_without_reading_the_pc() {
    assert_eq!(target("https://a.com"), Target::Web("https://a.com"));
    assert_eq!(target("mailto:a@b.c"), Target::Mail("mailto:a@b.c"));
    assert_eq!(target("Pictures"), Target::Folder(KnownFolder::Pictures));
    assert_eq!(target(r"C:\a\b.ps1"), Target::Path(r"C:\a\b.ps1".into()));
    assert_eq!(target("Word"), Target::App("Word"));
    assert_eq!(target("ftp://a"), Target::Invalid);
}

#[test]
fn the_log_never_holds_a_drafts_recipients_or_words_or_a_links_query() {
    for (text, logged) in [
        (
            "mailto:review@example.test?body=SyntheticDraftBody",
            "mailto:[draft hidden]",
        ),
        ("MAILTO:a@b.c", "MAILTO:[draft hidden]"),
        (
            "https://example.com/search?q=SyntheticQuery#top",
            "https://example.com/search?[query hidden]",
        ),
        (
            "Result https://example.invalid/search?q=boats&ref=PrivateRef987&contact=mailto:demo@example.invalid",
            "Result https://example.invalid/search?[query hidden]",
        ),
        ("https://example.com/page", "https://example.com/page"),
        ("Word", "Word"),
        (r"C:\Users\me\report.docx", r"C:\Users\me\report.docx"),
    ] {
        assert_eq!(for_log(text), logged, "{text}");
    }
}
