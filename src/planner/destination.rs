//! Where the user asked to save, read from their own words, and whether an action would
//! save somewhere else or type that place as text.
//!
//! A destination is a full path, C:\... or \\server\..., in words that ask to save. The
//! latest order wins. Words this cannot follow leave the destination unclear, which asks;
//! they never pick one.

use super::{
    repeat::{Clause, Said, clauses},
    safety::given,
};

/// Stands for a path in the words its clauses are told from; its number follows.
const PATH: char = '\u{e000}';

/// Verbs that say where something is kept, whatever stands between them and the path.
const SAVES: &[&str] = &[
    "save", "saves", "saved", "saving", "export", "exported", "store", "stored", "archive",
    "backup", "name", "call",
];
/// Verbs that do so only when a word of [`INTO`] leads to the path: "put it in C:\a.txt"
/// but not "put C:\a.txt in the note".
const PUTS: &[&str] = &[
    "put", "place", "drop", "write", "keep", "copy", "make", "create", "rename", "print", "dump",
    "stick", "record",
];
const INTO: &[&str] = &[
    "to", "in", "into", "at", "as", "under", "on", "inside", "it", "called", "named",
];
/// Verbs that do something else with a path or a text.
const OTHERS: &[&str] = &[
    "type", "enter", "insert", "paste", "add", "append", "input", "fill", "dictate", "replace",
    "open", "go", "navigate", "visit", "browse", "search", "find", "look", "show", "attach",
    "upload", "load", "run", "launch", "start", "play", "delete", "remove", "select", "choose",
    "click", "press", "read", "compare", "close", "send", "email", "switch", "check",
];
/// Words that change what was said before them.
const CHANGES: &[&str] = &[
    "instead",
    "rather",
    "actually",
    "elsewhere",
    "somewhere",
    "different",
    "another",
    "other",
];
/// Words that do so when they begin a clause.
const TAKES_BACK: &[&str] = &["no", "nope", "wait", "sorry", "oops", "scratch"];
/// Places named without a path.
const PLACES: &[&str] = &["folder", "desktop", "documents", "downloads", "drive"];
/// Words of a later instruction that leave the place as it is.
const GOES_ON: &[&str] = &[
    "yes", "yeah", "ok", "okay", "sure", "please", "thanks", "thank", "you", "go", "ahead", "on",
    "continue", "do", "it", "that", "this", "the", "note", "file", "now", "again", "save", "and",
    "then", "also", "just",
];
const REFUSES: &[&str] = &["not", "never", "don't", "dont"];
/// Words that begin a question, which orders nothing, with or without its mark.
const ASKS: &[&str] = &[
    "did", "does", "is", "was", "has", "have", "had", "were", "where", "what", "which", "why",
    "how", "when", "who",
];
/// Words that may follow a path without a comma.
const JOINS: &[&str] = &[
    "and", "then", "but", "or", "so", "not", "instead", "rather", "please", "now", "because",
    "before", "after", "when", "with", "without", "for",
];

/// What a path is there for.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Save,
    Other,
}

/// Where the user asked to save.
pub(super) struct Destination {
    /// The full path; `None` when their words leave it unclear.
    path: Option<String>,
    /// Their words without the paths to save to: what they may have given as text.
    rest: Vec<String>,
}

/// What is wrong with an action, as far as the destination goes.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Misplaced {
    /// The path, or part of it, goes into a control that is not the file-name box.
    Elsewhere,
    /// The file-name box is given something else than the whole path.
    NotWhole,
    /// Save would use a name that is not the whole path.
    Unsaved,
    /// Only the user can tell.
    Unclear,
}

impl Misplaced {
    /// What the model can do about it. It names no path, as the plan is kept.
    pub(super) fn advice(self) -> Option<&'static str> {
        match self {
            Self::Elsewhere => Some(
                "that is where to save, not text for this control: open Save As, and type the full path into its File name box",
            ),
            Self::NotWhole => Some(
                "File name needs the full path of the latest instruction that gives one, folder included, exactly as the user wrote it",
            ),
            Self::Unsaved => Some(
                "File name does not hold the full path of the latest instruction that gives one: type that path into it first",
            ),
            Self::Unclear => None,
        }
    }
}

impl Destination {
    /// The place `instructions` ask to save to, if they name one by a full path.
    pub(super) fn asked(instructions: &[String]) -> Option<Self> {
        let mut latest = None;
        let mut rest = Vec::new();
        for line in instructions {
            let paths = paths(line);
            let kept = follow(line, &paths, &mut latest);
            let mut from = 0;
            for (path, saves) in paths.iter().zip(kept) {
                if saves {
                    rest.push(line[from..path.at].to_owned());
                    from = path.at + path.text.len();
                }
            }
            rest.push(line[from..].to_owned());
        }
        latest.map(|path| Self { path, rest })
    }

    /// Whether `name` is the whole path.
    fn is(&self, name: &str) -> bool {
        let name = name.trim();
        let name = name
            .strip_prefix('"')
            .and_then(|name| name.strip_suffix('"'))
            .unwrap_or(name);
        self.path
            .as_ref()
            .is_some_and(|path| path.to_lowercase() == name.to_lowercase())
    }

    /// What is wrong with `name` as the file name to save under.
    fn name(&self, name: &str, wrong: Misplaced) -> Option<Misplaced> {
        match &self.path {
            None => Some(Misplaced::Unclear),
            Some(_) => (!self.is(name)).then_some(wrong),
        }
    }

    /// What is wrong with typing `text` into the file-name box.
    pub(super) fn typed_as_name(&self, text: &str) -> Option<Misplaced> {
        self.name(text, Misplaced::NotWhole)
            .filter(|_| !text.trim().is_empty())
    }

    /// What is wrong with saving while the file-name box holds `name`.
    pub(super) fn saved_as(&self, name: &str) -> Option<Misplaced> {
        self.name(name, Misplaced::Unsaved)
    }

    /// What is wrong with typing `text` into a control not known to be the file-name box.
    /// `labelled` so, it may be one that Windows does not vouch for, which only the user can
    /// tell.
    pub(super) fn typed_elsewhere(
        &self,
        text: &str,
        labelled: bool,
        instructions: &[String],
    ) -> Option<Misplaced> {
        (given(text, instructions) && !given(text, &self.rest)).then_some(match labelled {
            true => Misplaced::Unclear,
            false => Misplaced::Elsewhere,
        })
    }
}

/// Take what `line` says into `latest`, the destination so far: unset, unclear or a path.
/// Returns, for each of its `paths`, whether it is a place to save to.
fn follow(line: &str, paths: &[Found], latest: &mut Option<Option<String>>) -> Vec<bool> {
    let mut saves = vec![false; paths.len()];
    let mut ordered = false;
    let given_before = latest.is_some();
    let mut carried = latest.as_ref().map(|_| Use::Save);
    for Clause {
        said,
        asks,
        governed,
    } in clauses(&marked(line, paths))
    {
        let suggests = said.first().is_some_and(|part| part.is(&["what", "how"]))
            && said.get(1).is_some_and(|part| part.is(&["about"]));
        let asks = !suggests && (asks || said.first().is_some_and(|part| part.is(ASKS)));
        let says = |list: &[&str]| said.iter().any(|part| part.is(list));
        let refuses = says(REFUSES) && !says(&["forget"]);
        let changes = says(CHANGES) || said.first().is_some_and(|part| part.is(TAKES_BACK));
        let found: Vec<(usize, usize)> = said
            .iter()
            .enumerate()
            .flat_map(|(at, part)| numbers(part).into_iter().map(move |path| (at, path)))
            .filter(|(_, path)| *path < paths.len())
            .collect();
        let here = purpose(&said).or(carried);
        if changes && !asks && here != Some(Use::Other) {
            ordered = false;
            if latest.is_some() {
                *latest = Some(None);
            }
        }
        for (nth, &(at, path)) in found.iter().enumerate() {
            let from = nth.checked_sub(1).map_or(0, |before| found[before].0 + 1);
            let before = &said[..at];
            let used = purpose(&said[..=at]).or(carried);
            // "Copy C:\a.txt to C:\b.txt" is about files, not about saving this one.
            let about_files = nth > 0 && !saves[found[nth - 1].1];
            if used != Some(Use::Save) || about_files && !before.iter().any(|part| part.is(SAVES)) {
                continue;
            }
            saves[path] = true;
            let since = &said[from..at];
            let refused = !says(&["forget"]) && since.iter().any(|part| part.is(REFUSES))
                || since.last().is_some_and(|part| part.is(&["of", "than"]));
            let place = paths[path].exact.then(|| paths[path].text.clone());
            let a_folder = !has_ending(&paths[path].text) && said.iter().any(names_a_file);
            if asks {
                latest.get_or_insert(None);
            } else if refused {
                if latest.is_none() || *latest == Some(place) {
                    *latest = Some(None);
                }
            } else if governed || a_folder || ordered && *latest != Some(place.clone()) {
                *latest = Some(None);
            } else {
                *latest = Some(place);
                ordered = true;
            }
        }
        if found.is_empty() && latest.is_some() && !asks && here != Some(Use::Other) {
            let renames = said.windows(2).any(|two| {
                two[0].is(&["name", "call", "rename"]) && two[1].is(&["it", "this", "that", "the"])
            });
            let saves_as = says(&["save"]) && says(&["as", "to", "in", "into", "under", "at"]);
            // Any later words this cannot follow may be a correction, as "make it july" is.
            let unknown = given_before
                && !ordered
                && said.iter().any(|part| match part {
                    Said::Word(_) => !part.is(GOES_ON),
                    Said::Quoted(_) => true,
                    Said::Pause | Said::End { .. } => false,
                });
            if renames
                || saves_as
                || unknown
                || refuses && (says(SAVES) || said.len() < 3)
                || says(PLACES)
                || said.iter().any(names_a_file)
            {
                *latest = Some(None);
            }
        }
        carried = here;
    }
    saves
}

/// What the last verb of `said` does with what comes after it.
fn purpose(said: &[Said]) -> Option<Use> {
    let path = said.last().is_some_and(|part| !numbers(part).is_empty());
    let leads = said.len() > 1 && said[said.len() - 2].is(INTO);
    let backs_up = said.iter().any(|part| part.is(&["up"]));
    said.iter().rev().find_map(|part| {
        let puts = part.is(PUTS) || backs_up && part.is(&["back"]);
        if part.is(SAVES) || path && leads && puts {
            Some(Use::Save)
        } else {
            (part.is(OTHERS) || path && puts).then_some(Use::Other)
        }
    })
}

/// The paths `part` stands for or quotes.
fn numbers(part: &Said) -> Vec<usize> {
    let number = |word: &String| word.strip_prefix(PATH)?.parse().ok();
    match part {
        Said::Word(word) => number(word).into_iter().collect(),
        Said::Quoted(words) => words.iter().filter_map(number).collect(),
        Said::Pause | Said::End { .. } => Vec::new(),
    }
}

/// Whether `part` names a file without its folder, such as april.txt.
fn names_a_file(part: &Said) -> bool {
    match part {
        Said::Word(word) => has_ending(word),
        Said::Quoted(words) => words.last().is_some_and(|word| has_ending(word)),
        Said::Pause | Said::End { .. } => false,
    }
}

/// `line` with each path in it as one word, and "I want to" as the order it is.
fn marked(line: &str, paths: &[Found]) -> String {
    let mut marked = String::new();
    let mut from = 0;
    for (number, path) in paths.iter().enumerate() {
        marked.push_str(&line[from..path.at]);
        marked.push_str(&format!("{PATH}{number}"));
        from = path.at + path.text.len();
    }
    marked.push_str(&line[from..]);
    let mut marked = marked.to_lowercase().replace("i’d", "i'd");
    for wish in [
        "i want to ",
        "i need to ",
        "i'd like to ",
        "i would like to ",
    ] {
        marked = marked.replace(wish, "");
    }
    marked
}

/// A full path in the user's words.
struct Found {
    at: usize,
    text: String,
    /// Whether it is plain where it ends.
    exact: bool,
}

fn paths(line: &str) -> Vec<Found> {
    let starts: Vec<usize> = line
        .char_indices()
        .map(|(at, _)| at)
        .filter(|&at| starts_path(line, at))
        .collect();
    let ends = starts.iter().skip(1).copied().chain([line.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&at, end)| {
            let (len, exact) = path_end(&line[at..end], line[..at].chars().next_back());
            let text = line[at..at + len].to_owned();
            Found { at, text, exact }
        })
        .collect()
}

fn starts_path(line: &str, at: usize) -> bool {
    let rest = &line[at..];
    let drive =
        matches!(rest.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic());
    (drive || rest.starts_with(r"\\"))
        && line[..at]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || "\"'`(“‘".contains(c))
}

/// How long the path `text` starts with is, and whether that is certain. In quotes it ends
/// with them; else at its first file ending, or where the sentence goes on. A name with
/// spaces can hold either, so when more of `text` could still belong to it, it is not.
fn path_end(text: &str, before: Option<char>) -> (usize, bool) {
    let close = match before {
        Some('“') => Some('”'),
        Some('‘') => Some('’'),
        Some(quote @ ('"' | '\'' | '`')) => Some(quote),
        _ => None,
    };
    // No Windows name holds a double quote, so one ends the path even when it opened
    // before the words around it.
    let ends = |c: char| Some(c) == close || c == '"' || c == '”';
    if let Some(end) = text.find(ends) {
        return (end, true);
    }
    let more = |rest: &str| {
        rest.split_whitespace()
            .any(|word| word.contains('\\') || has_ending(bare(word)))
    };
    let mut at = 0;
    for word in text.split_inclusive(char::is_whitespace) {
        let start = at;
        at += word.len();
        let spoken = word.trim_end().to_lowercase();
        if start > 0 && JOINS.contains(&bare(&spoken)) {
            let rest = &text[at..];
            let next = rest.split_whitespace().next().unwrap_or_default();
            let next = bare(next).to_lowercase();
            let goes_on = [SAVES, PUTS, OTHERS]
                .iter()
                .any(|verbs| verbs.contains(&next.as_str()));
            let ends = goes_on || rest.trim().is_empty();
            if ends || !more(rest) {
                return (text[..start].trim_end().len(), ends && !more(rest));
            }
            continue;
        }
        let end = start + bare(word.trim_end()).len();
        if has_ending(bare(word.trim_end())) {
            // Another ending before the sentence goes on: "my.notes v2.txt".
            let on = text[at..]
                .split_whitespace()
                .take_while(|word| !JOINS.contains(&bare(&word.to_lowercase())));
            let pauses = end < start + word.trim_end().len();
            let on = on.collect::<Vec<_>>().join(" ");
            return (end, pauses || !more(&on));
        }
        if end < start + word.trim_end().len() {
            return (end, !more(&text[at..]));
        }
    }
    let path = text.trim_end();
    // One that ends in its separator is a folder, with the file's name left open.
    (path.len(), !path.ends_with(['\\', '/']))
}

/// `word` without the marks a sentence puts after it.
fn bare(word: &str) -> &str {
    word.trim_end_matches(|c| ".,;:!?".contains(c))
}

/// Whether the last part of `path` ends as a file does, such as .txt but not .5.
fn has_ending(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(stem, ending)| {
        !stem.is_empty()
            && ending.chars().all(char::is_alphanumeric)
            && ending.chars().any(char::is_alphabetic)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "-" when no place to save is named, "?" when it is unclear, else the path.
    fn asked(said: &[&str]) -> String {
        let said: Vec<String> = said.iter().map(|&line| line.to_owned()).collect();
        match Destination::asked(&said) {
            None => "-".into(),
            Some(Destination { path: None, .. }) => "?".into(),
            Some(Destination {
                path: Some(path), ..
            }) => path,
        }
    }

    #[test]
    fn one_order_names_the_place_whatever_its_wording() {
        for (said, path) in [
            (r"save this note to C:\w\june.txt", r"C:\w\june.txt"),
            (r"Please save it as C:\w\june.txt.", r"C:\w\june.txt"),
            (r"put a copy of this in C:\w\june.txt", r"C:\w\june.txt"),
            (r"store this note at C:\w\june.txt", r"C:\w\june.txt"),
            (r"make a copy of this at C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"export the sheet to \\nas\team\june.csv",
                r"\\nas\team\june.csv",
            ),
            (r"can you save this to C:\w\june.txt?", r"C:\w\june.txt"),
            (r"I want to save this to C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"I'd like you to save this in C:/w/june.txt",
                "C:/w/june.txt",
            ),
            (
                r"don't forget to save this to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (
                r"make sure this is saved to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (r"save this, please, to C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"type Buy milk and save it to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (
                r"save it to C:\w\june.txt and then close Notepad",
                r"C:\w\june.txt",
            ),
            (
                r"save it to C:\w\june.txt but don't close it",
                r"C:\w\june.txt",
            ),
            (
                r"save this as C:\w\june.txt, not C:\w\march.txt",
                r"C:\w\june.txt",
            ),
            (
                r"save this to C:\w\june.txt instead of C:\w\march.txt",
                r"C:\w\june.txt",
            ),
            (
                r"don't save it to C:\w\march.txt but to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (
                r"save this to C:\w\garden plan.txt please",
                r"C:\w\garden plan.txt",
            ),
            (
                r"save this to C:\w\Rock and roll.txt",
                r"C:\w\Rock and roll.txt",
            ),
            (r"save this to C:\w\v1.2 notes.txt", r"C:\w\v1.2 notes.txt"),
            (r"save this to C:\my docs\june.txt", r"C:\my docs\june.txt"),
            (
                r#"save this as "C:\w\a, b and c", then close it"#,
                r"C:\w\a, b and c",
            ),
            (r"save it to C:\w\new notes", r"C:\w\new notes"),
            (
                r"save it to C:\w\new notes and type Buy milk",
                r"C:\w\new notes",
            ),
            (r"save note.txt as C:\w\june.txt", r"C:\w\june.txt"),
            (r"back this up to C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"save this to C:\w\june.txt and call me when done",
                r"C:\w\june.txt",
            ),
            (
                r"save this to C:\w\june.txt because I need it",
                r"C:\w\june.txt",
            ),
        ] {
            assert_eq!(asked(&[said]), path, "{said}");
        }
    }

    #[test]
    fn the_latest_order_wins_and_talk_about_it_changes_nothing() {
        let june = r"save this note to C:\w\june.txt";
        for (said, path) in [
            (r"no, C:\w\july.txt instead", r"C:\w\july.txt"),
            (r"C:\w\july.txt", r"C:\w\july.txt"),
            (r"actually make it C:\w\july.txt", r"C:\w\july.txt"),
            (r"change it to C:\w\july.txt", r"C:\w\july.txt"),
            (r"what about C:\w\july.txt?", r"C:\w\july.txt"),
            (r"not C:\w\june.txt, C:\w\july.txt", r"C:\w\july.txt"),
            (r"set it to C:\w\july.txt", r"C:\w\july.txt"),
            ("did it save?", r"C:\w\june.txt"),
            ("did it save", r"C:\w\june.txt"),
            (r"did you save it to C:\w\march.txt?", r"C:\w\june.txt"),
            ("yes", r"C:\w\june.txt"),
            ("save it now please", r"C:\w\june.txt"),
            ("then close the window", r"C:\w\june.txt"),
            ("and type Buy milk at the end", r"C:\w\june.txt"),
            (r"then open C:\w\march.txt", r"C:\w\june.txt"),
        ] {
            assert_eq!(asked(&[june, said]), path, "{said}");
        }
    }

    #[test]
    fn words_that_leave_the_place_open_leave_it_unclear() {
        let june = r"save this note to C:\w\june.txt";
        for said in [
            "no, call it july.txt",
            "call it july",
            "make it july",
            "change it to july",
            "july, not june",
            "cancel that",
            "never mind",
            "july.txt instead",
            "save it in the other folder",
            "put it on my desktop instead",
            "actually don't save it",
            "don't",
            "save it as july",
            r"don't save it to C:\w\june.txt",
            r"if it is taken, save it to C:\w\july.txt",
        ] {
            assert_eq!(asked(&[june, said]), "?", "{said}");
        }
        for said in [
            r"save it to C:\w\june.txt and to C:\w\july.txt",
            r"save this as june.txt in C:\w",
            r"save this to C:\w\",
            r"save this to C:\w\june.txt, actually call it july.txt",
            r"save this to C:\w\my.notes v2.txt",
            r"save this to C:\w\new notes for Asha",
            r"did you save this to C:\w\june.txt?",
        ] {
            assert_eq!(asked(&[said]), "?", "{said}");
        }
    }

    #[test]
    fn a_path_for_anything_else_is_no_place_to_save() {
        for said in [
            r"type C:\w\june.txt into the note",
            r"write down C:\w\june.txt",
            r"put C:\w\june.txt in the note",
            r#"type "save this to C:\w\june.txt" in the note"#,
            r"open C:\w\june.txt",
            r"go back to C:\w",
            r"go to C:\w and open june.txt",
            r"copy C:\w\june.txt to C:\w\july.txt",
            r"rename C:\w\june.txt to C:\w\july.txt",
            "save this as june.txt",
            "save my changes",
        ] {
            assert_eq!(asked(&[said]), "-", "{said}");
        }
    }
}
