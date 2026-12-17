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
    }
}

#[derive(Default)]
struct Pc {
    windows: Vec<WindowInfo>,
    installed: Vec<InstalledApp>,
    programs: Vec<&'static str>,
    paths: Vec<&'static str>,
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
}

fn shell(target: &str, title: &str) -> Opening {
    Opening::Launch(AppSpec::Shell {
        target: target.into(),
        title: title.into(),
    })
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
fn an_owned_dialog_is_not_a_window_to_switch_to() {
    let main = window(1, "Untitled - Notepad", "notepad.exe");
    let mut dialog = window(2, "Notepad", "notepad.exe");
    dialog.owner = Some(1);
    assert_eq!(running("Notepad", &[dialog, main.clone()]), Ok(main));
}

#[test]
fn two_open_windows_of_the_app_ask_which_one_and_open_nothing() {
    let first = window(1, "A.docx - Word", "WINWORD.EXE");
    let second = window(2, "B.docx - Word", "WINWORD.EXE");
    let pc = Pc {
        windows: vec![first.clone(), second.clone()],
        installed: vec![app("Word", "Microsoft.Office.WINWORD.EXE.15")],
        ..Pc::default()
    };
    let refused = resolve("Word", &pc);
    assert_eq!(refused, Err(DesktopError::Ambiguous(vec![first, second])));
    assert_eq!(
        refusal("Word", &refused.unwrap_err()),
        "Which one: \"A.docx - Word\" or \"B.docx - Word\"? Nothing was opened."
    );
    assert_eq!(
        running("B.docx - Word", &pc.windows).map(|window| window.window.handle),
        Ok(2),
        "a full title names one of them"
    );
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
    assert_eq!(
        resolve("spotify", &pc),
        Ok(shell(
            r"shell:AppsFolder\SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "Spotify"
        ))
    );
    assert_eq!(
        resolve("Notepad", &pc),
        Ok(shell(
            r"shell:AppsFolder\{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe",
            "Notepad"
        ))
    );
    assert_eq!(
        resolve("Edge", &pc),
        Ok(shell(r"shell:AppsFolder\MSEdge", "Microsoft Edge")),
        "Microsoft's prefix is optional"
    );
    assert_eq!(
        resolve("calc", &pc),
        Ok(Opening::Launch(AppSpec::Path(PathBuf::from(
            r"C:\Windows\calc.exe"
        ))))
    );
    assert_eq!(resolve("Photoshop", &pc), Err(DesktopError::AppNotFound));
}

#[test]
fn a_start_menu_name_must_match_whole_and_two_different_apps_ask_which() {
    let pc = Pc {
        installed: vec![
            app("Notepad++", "notepad++"),
            app("Word Setup", "setup"),
            app("Paint", "paint-store"),
            app("Paint", "paint-classic"),
        ],
        ..Pc::default()
    };
    assert_eq!(resolve("Notepad", &pc), Err(DesktopError::AppNotFound));
    assert_eq!(resolve("Word", &pc), Err(DesktopError::AppNotFound));
    let refused = resolve("paint", &pc);
    assert_eq!(
        refused,
        Err(DesktopError::AmbiguousApp(vec![
            "Paint".into(),
            "Paint".into()
        ]))
    );
    assert_eq!(
        refusal("paint", &refused.unwrap_err()),
        "2 apps in the Start menu are called \"Paint\". Open the one you want from the Start menu. Nothing was opened."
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
        Ok(shell(r"shell:AppsFolder\calc!App", "Calculator"))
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
        Ok(shell(r"C:\Users\me\Downloads", "Downloads")),
        "a folder opens even when a window has its name"
    );
    assert_eq!(
        resolve("my documents folder", &pc),
        Ok(shell(r"C:\Users\me\Documents", "Documents"))
    );
    assert_eq!(
        resolve(r#""C:\Users\me\report.docx""#, &pc),
        Ok(shell(r"C:\Users\me\report.docx", "report"))
    );
    assert_eq!(
        resolve("D:/Projects", &pc),
        Ok(shell(r"D:\Projects", "Projects"))
    );
    assert_eq!(
        resolve(r"C:\Users\me\missing.txt", &pc),
        Err(DesktopError::AppNotFound)
    );
    assert_eq!(
        resolve("https://example.com/a?b=c", &pc),
        Ok(shell("https://example.com/a?b=c", ""))
    );
    assert_eq!(
        resolve("mailto:ana@example.com?subject=Hi", &pc),
        Ok(shell("mailto:ana@example.com?subject=Hi", ""))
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
