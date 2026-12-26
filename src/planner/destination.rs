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
/// Forms of those that tell of a save rather than order one.
const TELLS: &[&str] = &["saves", "saved", "saving", "exported", "stored"];
/// Verbs that take all that follows them in their clause as text.
const TEXTS: &[&str] = &[
    "type", "enter", "insert", "paste", "add", "append", "input", "fill", "dictate",
];
const TEXT_PLACES: &[&str] = &["note", "document", "text", "editor", "page"];
/// Verbs that file a thing, as "put this in C:\a.txt" does, or dictate a text, as "write The
/// report is saved in C:\a.txt" does.
const WRITES: &[&str] = &["write", "put"];
/// Words that make a statement of what stands around them.
const STATES: &[&str] = &[
    "is", "are", "was", "were", "be", "been", "being", "has", "have", "had", "it's", "that's",
    "they're", "i've", "we've",
];
/// Words that make one describe a thing instead, as in "what is in the note".
const DESCRIBES: &[&str] = &[
    "what", "whatever", "which", "who", "where", "how", "as", "that",
];
/// Words a thing to file begins with, and a text need not.
const THINGS: &[&str] = &[
    "this",
    "that",
    "these",
    "those",
    "it",
    "them",
    "the",
    "my",
    "your",
    "our",
    "a",
    "an",
    "all",
    "everything",
    "what",
    "whatever",
    "where",
];
/// Verbs that do something else with a path.
const OTHERS: &[&str] = &[
    "replace", "open", "go", "navigate", "visit", "browse", "search", "find", "look", "show",
    "attach", "upload", "load", "run", "launch", "start", "play", "delete", "remove", "select",
    "choose", "click", "press", "read", "compare", "close", "send", "email", "switch", "check",
];
/// Verbs that name another path to use, as "go with C:\b.txt instead" does.
const SWAPS: &[&str] = &[
    "type", "enter", "input", "switch", "choose", "select", "replace", "send",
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
/// Words that may stand before a correction, and after it.
const OPENS: &[&str] = &["no", "sorry", "wait", "actually", "ok", "yes", "please"];
const CLOSES: &[&str] = &["instead", "please", "now"];
/// Words that begin a trailing time clause, as in "call me when done".
const DATES: &[&str] = &["before", "after", "until", "while", "when"];
/// Words that make a clause a condition or a delay, as in "close it if it worked".
const CONDITIONS: &[&str] = &["if", "unless", "soon", "later"];
/// Words that cancel or delay an order, besides [`TAKES_BACK`] and [`REFUSES`].
const WITHHOLDS: &[&str] = &["cancel", "stop", "hold", "delay", "nevermind", "nothing"];
/// What a correction may say between those and its path, besides "save it to".
const CORRECTIONS: &[&str] = &[
    "to",
    "use",
    "go with",
    "change it to",
    "switch it to",
    "make it",
    "make that",
    "i meant",
    "it should be",
    "it should go to",
    "i want it saved to",
    "i want this note saved to",
];
/// The first words of a request that only works the app: "open Notepad. Save it to C:\a.txt".
const WORKS_APP: &[&str] = &["open", "start", "run", "launch", "click", "press"];
const REFUSES: &[&str] = &["not", "never", "don't", "dont"];
/// Words before what a clause asks for.
const FILLERS: &[&str] = &[
    "and", "so", "but", "ok", "okay", "yes", "hey", "well", "then",
];
const MODALS: &[&str] = &["can", "could", "would", "will"];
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
    Text,
    Other,
    /// A place to save or part of a text.
    Unclear,
}

/// What a clause is, by its own first words and the mark its sentence ends with.
#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Order,
    /// It asks what happened, which changes nothing.
    Status,
    /// It may be either.
    Open,
}

/// Where the user asked to save.
pub(super) struct Destination {
    /// The full path; `None` when their words leave it unclear.
    path: Option<String>,
    /// Whether they said "save this to" the path in so many words: only then is the model told
    /// how to save.
    save_to: bool,
    /// Their words without the paths to save to: what they may have given as text.
    rest: Vec<String>,
    /// The words only mention a path and order no save: saving there asks, while what they
    /// gave as text may still be typed.
    mention: bool,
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
        let mut latest: Option<Option<String>> = None;
        let mut save_to = false;
        let mut rest = Vec::new();
        let mut mention = false;
        for line in instructions {
            let paths = paths(line);
            if mention {
                latest = None;
            }
            let before = latest.clone();
            let mut kept = follow(line, &paths, &mut latest);
            // Once there is a place, only a message that does nothing but correct it moves
            // it. Any other with a path may just mention that one, so the user decides.
            if before.is_some() && !paths.is_empty() {
                let exact = exact(line, &paths);
                latest = Some(exact.map(|_| paths[0].text.clone()));
                save_to = exact == Some(Exact::Save);
                kept[0] |= exact.is_some();
                mention = false;
            } else if before.is_none() {
                save_to = save_order(line, &paths);
                if paths.is_empty() {
                    if mention {
                        latest = Some(None);
                    }
                } else if ordered_first(line, &paths) {
                    mention = false;
                }
                if !paths.is_empty() && !ordered_first(line, &paths) {
                    mention = latest.is_none();
                    latest = Some(None);
                }
            }
            let mut from = 0;
            for (path, saves) in paths.iter().zip(kept) {
                if saves {
                    rest.push(line[from..path.at].to_owned());
                    from = path.at + path.text.len();
                }
            }
            rest.push(line[from..].to_owned());
        }
        latest.map(|path| Self {
            path,
            save_to,
            rest,
            mention,
        })
    }

    /// Whether `name` is the whole path.
    fn is(&self, name: &str) -> bool {
        let name = name.trim();
        let name = name
            .strip_prefix('"')
            .and_then(|name| name.strip_suffix('"'))
            .unwrap_or(name);
        self.path.as_deref().is_some_and(|path| same(path, name))
    }

    /// What is wrong with `name` as the file name to save under.
    fn name(&self, name: &str, wrong: Misplaced) -> Option<Misplaced> {
        match &self.path {
            None => Some(Misplaced::Unclear),
            Some(_) if self.is(name) => None,
            Some(_) if !self.save_to => Some(Misplaced::Unclear),
            Some(_) => Some(wrong),
        }
    }

    /// What is wrong with typing `text` into the file-name box.
    pub(super) fn typed_as_name(&self, text: &str) -> Option<Misplaced> {
        if self.mention {
            return None;
        }
        self.name(text, Misplaced::NotWhole)
            .filter(|_| !text.trim().is_empty())
    }

    /// What is wrong with saving while the file-name box holds `name`.
    pub(super) fn saved_as(&self, name: &str) -> Option<Misplaced> {
        if self.mention {
            return Some(Misplaced::Unclear);
        }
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
        if self.mention {
            return None;
        }
        (given(text, instructions) && !given(text, &self.rest)).then_some(match labelled {
            true => Misplaced::Unclear,
            false if self.path.is_none() || !self.save_to => Misplaced::Unclear,
            false => Misplaced::Elsewhere,
        })
    }
}

/// Whether two paths are one, as Windows compares them.
fn same(path: &str, other: &str) -> bool {
    path.to_lowercase() == other.to_lowercase()
}

/// Take what `line` says into `latest`, the destination so far: unset, unclear or a path.
/// Returns, for each of its `paths`, whether it is a place to save to.
fn follow(line: &str, paths: &[Found], latest: &mut Option<Option<String>>) -> Vec<bool> {
    let mut saves = vec![false; paths.len()];
    let mut ordered = false;
    // Whether this line gave a place, even if it took it back.
    let mut placed = false;
    let given_before = latest.is_some();
    let mut carried = latest.as_ref().map(|_| Use::Save);
    let mut asked = Mood::Open;
    // Whether this line just took the place back, so that a path after it is the new one.
    let mut taken_back = false;
    for Clause {
        said,
        asks,
        governed,
        or,
    } in clauses(&marked(line, paths))
    {
        let says = |list: &[&str]| said.iter().any(|part| part.is(list));
        let mood = match mood(&said, asks) {
            Some(mood) => mood,
            None if asks => asked,
            None => Mood::Order,
        };
        asked = if asks { mood } else { Mood::Open };
        let refuses = says(REFUSES) && !says(&["forget"]);
        let begins = said.first().is_some_and(|part| part.is(TAKES_BACK));
        let mut found: Vec<(usize, usize)> = said
            .iter()
            .enumerate()
            .flat_map(|(at, part)| numbers(part).into_iter().map(move |path| (at, path)))
            .filter(|(_, path)| *path < paths.len())
            .collect();
        // "No, did it save?" starts a question, which may yet order nothing.
        let quiet = asks && mood == Mood::Open && found.is_empty();
        let changes = (says(CHANGES) || begins) && mood != Mood::Status;
        let mut here = purpose(&said).or(carried);
        let last = found.last().map_or(said.len(), |&(at, _)| at);
        if written(&said, last) == Some(Use::Text) && (!found.is_empty() || latest.is_none()) {
            here = Some(Use::Text);
        }
        // "Replace C:\a.txt with C:\b.txt", when it is to be saved to the first.
        let replaces = match (&*latest, found.as_slice()) {
            (Some(Some(latest)), [(_, old), (at, _)]) => {
                same(latest, &paths[*old].text)
                    && *at > 0
                    && !into_text(&said)
                    && says(&["replace", "switch", "change"])
                    && said[at - 1].is(&["to", "with", "for", "by"])
            }
            _ => false,
        };
        if replaces {
            saves[found.remove(0).1] = true;
        }
        // Another path for the same save: "type C:\b.txt instead", "go with C:\b.txt".
        let swaps = replaces
            || latest.is_some()
                && !found.is_empty()
                && !into_text(&said)
                && !sends_on(&said)
                && (says(&["go"]) && says(&["with"])
                    || says(SWAPS) && (taken_back || begins || says(&["instead", "rather"])));
        if swaps {
            here = Some(Use::Save);
        }
        if changes && here == Some(Use::Save)
            || latest.is_some()
                && !found.is_empty()
                && !swaps
                && mood != Mood::Status
                && says(&["instead"])
        {
            // "C:\a.txt or C:\b.txt instead" is still a choice.
            ordered &= or;
            taken_back = true;
            if latest.is_some() && !quiet && !ordered {
                *latest = Some(None);
            }
        }
        // Words such as "it is saved in C:\a.txt" after "type" may go on with the text.
        let dictated = carried == Some(Use::Text)
            && (into_text(&said) || !says(PUTS) && !said.iter().any(orders_save));
        for (nth, &(at, path)) in found.iter().enumerate() {
            let before = &said[..at];
            // Two paths in one pair of quotes stand at the same place.
            let from = nth
                .checked_sub(1)
                .map_or(0, |last| found[last].0 + 1)
                .min(at);
            let used = if swaps || named_as_file(&said, at) {
                Some(Use::Save)
            } else {
                written(&said, at)
                    .or_else(|| quoted(&said[..at]))
                    .or_else(|| purpose(&said[..=at]))
                    .or(carried)
            };
            let dictated = dictated || used == Some(Use::Unclear);
            // "Copy C:\a.txt to C:\b.txt" is about files, not about saving this one.
            let about_files = nth > 0 && !saves[found[nth - 1].1];
            if !matches!(used, Some(Use::Save | Use::Unclear))
                || about_files && !before.iter().any(|part| part.is(SAVES))
            {
                continue;
            }
            saves[path] = true;
            let since = &said[from..at];
            let refused = !says(&["forget"]) && since.iter().any(|part| part.is(REFUSES))
                || since.last().is_some_and(|part| part.is(&["of", "than"]));
            let place = paths[path].exact.then(|| paths[path].text.clone());
            let current = match (&*latest, &place) {
                (Some(Some(latest)), Some(place)) => same(latest, place),
                _ => false,
            };
            let a_folder = !has_ending(&paths[path].text) && said.iter().any(names_a_file);
            if mood == Mood::Status {
                latest.get_or_insert(None);
            } else if refused {
                if latest.is_none() || current || place.is_none() {
                    *latest = Some(None);
                }
            } else if mood == Mood::Open && current {
            } else if mood == Mood::Open
                || governed
                || dictated
                || a_folder
                || ordered && !current
                || placed && !current && !corrects(&said, at)
            {
                *latest = Some(None);
            } else {
                *latest = Some(place);
                ordered = true;
                placed = true;
            }
        }
        if found.is_empty()
            && latest.is_some()
            && mood != Mood::Status
            && !quiet
            && !matches!(here, Some(Use::Text | Use::Other))
        {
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

/// What the clause `said` begins as, or `None` when only its sentence can tell.
fn mood(said: &[Said], asks: bool) -> Option<Mood> {
    let mut words = said
        .iter()
        .skip_while(|part| part.is(FILLERS) || part.is(TAKES_BACK) || **part == Said::Pause);
    let first = words.next()?;
    let second = words.clone().next();
    let next = |list: &[&str]| words.clone().next().is_some_and(|part| part.is(list));
    let suggests = first.is(&["what", "how"]) && next(&["about"])
        || first.is(&["why"]) && next(&["not", "don't", "dont"]);
    if first.is(MODALS) {
        return Some(match next(&["you", "we"]) || !asks {
            true => Mood::Order,
            false => Mood::Open,
        });
    }
    if first.is(ASKS)
        && !suggests
        && (!first.is(&["when"])
            || second.is_none_or(|second| {
                second.is(&[
                    "did", "does", "do", "is", "are", "was", "were", "has", "have", "had", "can",
                    "could", "would", "will",
                ])
            }))
    {
        return Some(Mood::Status);
    }
    let orders = [
        PUTS,
        TEXTS,
        OTHERS,
        &["please", "use", "change", "set", "let's"],
    ];
    let orders = suggests || orders_save(first) || orders.iter().any(|list| first.is(list));
    orders.then_some(Mood::Order)
}

/// Whether `part` is a verb that orders a save, as "saved" does not.
fn orders_save(part: &Said) -> bool {
    part.is(SAVES) && !part.is(TELLS)
}

/// Whether `said` says to put something in the text, as in "into the note".
fn into_text(said: &[Said]) -> bool {
    let last = said.iter().rposition(|part| !numbers(part).is_empty());
    let after = &said[last.map_or(0, |at| at + 1)..];
    let into = after.iter().position(|part| part.is(&["in", "into"]));
    into.is_some_and(|at| after[at..].iter().any(|part| part.is(TEXT_PLACES)))
}

/// What "write" or "put" in `said` does with the words up to the one at `end`, a path if
/// there is one, when they may be a text and not only a thing to file.
fn written(said: &[Said], end: usize) -> Option<Use> {
    let verb = said[..end]
        .iter()
        .position(|part| part.is(WRITES) || part.is(SAVES) || part.is(TEXTS))
        .filter(|&at| said[at].is(WRITES))?;
    let down = usize::from(said.get(verb + 1).is_some_and(|part| part.is(&["down"])));
    let text = &said[(verb + 1 + down).min(end)..end];
    let says = |list: &[&str]| text.iter().any(|part| part.is(list));
    let first = text.first()?;
    let into_the_text = in_the_text(&said[end..]);
    let write = said[verb].is(&["write"]);
    // "That it is saved", "a note that it is saved", "in the note that it is saved"; but
    // "the note that is saved" is a thing.
    let that = text.windows(4).any(|four| {
        let note = write && four[0].is(&["a"])
            || four[0].is(&["the", "my"]) && first.is(&["in", "into"]) && four[1].is(TEXT_PLACES);
        note && four[2].is(&["that"]) && !four[3].is(STATES)
    });
    let quotes = that || first.is(&["that"]) || says(&["saying", "says"]);
    let states = text.iter().enumerate().any(|(at, part)| {
        let from = usize::from(first.is(&["that"]));
        part.is(STATES) && !text[from.min(at)..at].iter().any(|part| part.is(DESCRIBES))
    });
    // "The saved note" is a thing too.
    let tells = text.iter().enumerate().any(|(at, part)| {
        part.is(TELLS) && !(at > 0 && text[at - 1].is(&["the", "my", "your", "a", "this"]))
    });
    // "The report is in C:\a.txt" says where it is; "is Sam to C:\a.txt" may not.
    let place =
        matches!(text, [.., is, into] if is.is(&["is", "are", "was", "were"]) && into.is(INTO));
    let saves = tells || says(&["save"]);
    let literal = !first.is(THINGS);
    let writes = literal && write;
    let no_path = end == said.len();
    if (quotes || states) && (tells || place || no_path)
        || into_the_text && (saves || literal)
        || writes && (saves || no_path)
    {
        Some(Use::Text)
    } else if saves
        || writes && says(SAVES)
        || into_the_text && text.last().is_some_and(|part| part.is(INTO))
    {
        Some(Use::Unclear)
    } else {
        None
    }
}

/// Whether `after`, the words from a path on, put it "in the note", but not "in the text
/// format".
fn in_the_text(after: &[Said]) -> bool {
    (2..after.len()).any(|at| {
        after[at - 2].is(&["in", "into"])
            && after[at - 1].is(&["the", "my", "this", "a", "your"])
            && after[at].is(TEXT_PLACES)
            && !after.get(at + 1).is_some_and(|next| {
                matches!(next, Said::Word(_)) && !next.is(TEXT_PLACES) && !next.is(GOES_ON)
            })
    })
}

/// A message, or a clause, that does nothing but give the place.
#[derive(Clone, Copy, PartialEq)]
enum Exact {
    /// "Save this note to C:\a.txt", or "as".
    Save,
    Other,
}

/// What `before` and `after`, all the words around a path, make of it when they are a
/// correction word for word.
fn form(before: &str, after: &str) -> Option<Exact> {
    let mut words: Vec<&str> = before.split_whitespace().collect();
    let opened = words
        .iter()
        .take_while(|word| OPENS.contains(&word.trim_end_matches([',', '.', '!'])))
        .count();
    let only_please = words[..opened]
        .iter()
        .all(|word| word.starts_with("please"));
    words.drain(..opened);
    let mut after = after.split_whitespace();
    if !after.all(|word| CLOSES.contains(&word.trim_matches([',', '.', '!']))) {
        return None;
    }
    if words.is_empty() {
        return (!only_please).then_some(Exact::Other);
    }
    if CORRECTIONS.contains(&words.join(" ").as_str()) {
        return Some(Exact::Other);
    }
    if let ["can" | "could", "you", rest @ ..] = words.as_slice() {
        words = rest.strip_prefix(&["please"]).unwrap_or(rest).to_vec();
    }
    let [verb @ ("save" | "store" | "put" | "move"), thing @ .., into] = words.as_slice() else {
        return None;
    };
    let thing = match thing {
        ["the" | "my" | "this", "open", thing] | ["the" | "my" | "this", thing] => {
            ["note", "document", "file"].contains(thing)
        }
        [thing] => ["it", "this"].contains(thing),
        _ => false,
    };
    match (thing, *verb, *into) {
        (true, "save", "to" | "as") => Some(Exact::Save),
        (true, _, "to" | "as" | "in") => Some(Exact::Other),
        _ => None,
    }
}

/// Whether the whole `line` gives its one path as the place and does nothing else.
fn exact(line: &str, paths: &[Found]) -> Option<Exact> {
    let [path] = paths else {
        return None;
    };
    let quote = |c: char| "\"'`“”‘’".contains(c);
    let before = line[..path.at].trim_end_matches(quote).to_lowercase();
    let after = line[path.at + path.text.len()..]
        .trim_start_matches(quote)
        .trim_end();
    let asks = before.contains("can you ") || before.contains("could you ");
    let after = if asks {
        after.trim_end_matches('?')
    } else {
        after
    };
    let after = after.trim_start_matches(['.', '!', ',']).to_lowercase();
    path.exact.then(|| form(&before, &after)).flatten()
}

/// Whether the clause `said`, with a path at `at`, corrects the place given before it.
fn corrects(said: &[Said], at: usize) -> bool {
    let words = |said: &[Said]| {
        let words = said.iter().map(|part| match part {
            Said::Word(word) => word.as_str(),
            _ => "\"",
        });
        words.collect::<Vec<_>>().join(" ")
    };
    // Its "no," was the clause before.
    form(
        &format!("no {}", words(&said[..at])),
        &words(&said[at + 1..]),
    )
    .is_some()
}

/// Whether `line`, or its last sentence after others that only work the app, is "save this
/// note to" its one path. Words given as text may hold just that, so any others will not do.
fn save_order(line: &str, paths: &[Found]) -> bool {
    let [path] = paths else {
        return false;
    };
    let start = line[..path.at].rfind(". ").map_or(0, |at| at + 2);
    let works_app = |sentence: &str| {
        let words: Vec<&str> = sentence.split_whitespace().collect();
        words.len() < 4
            && words
                .first()
                .is_some_and(|first| WORKS_APP.contains(&first.to_lowercase().as_str()))
            && !sentence.contains([',', ':', ';', '"', '“', '—', '–'])
    };
    let path = Found {
        at: path.at - start,
        text: path.text.clone(),
        exact: path.exact,
    };
    line[..start].split_terminator(". ").all(works_app)
        && exact(&line[start..], &[path]) == Some(Exact::Save)
}

/// The text that `said`, the words up to a path, gives after "say", "a line saying" or "a
/// note that".
fn quoted(said: &[Said]) -> Option<Use> {
    let from = said.iter().enumerate().position(|(at, part)| {
        let that = part.is(&["that"]) && !said.get(at + 1).is_some_and(|next| next.is(STATES));
        let of_text = |note: &Said| note.is(TEXT_PLACES) || note.is(&["down", "line", "reminder"]);
        part.is(&["say", "says", "saying"])
            || that
                && at > 0
                && of_text(&said[at - 1])
                && !(at > 1 && said[at - 2].is(&["the", "my", "your", "this"]))
    })?;
    let (before, text) = (&said[..from], &said[from + 1..]);
    let saves = before.iter().any(orders_save);
    let tells = text.iter().any(|part| part.is(TELLS));
    (tells && !saves).then_some(Use::Text)
}

/// Whether `said`, after the path at `at`, says it is the name the file is to have, as
/// "use C:\a.txt as the file name" does.
fn named_as_file(said: &[Said], at: usize) -> bool {
    let words: Vec<&str> = said[at + 1..]
        .iter()
        .map_while(|part| match part {
            Said::Word(word) => Some(word.as_str()),
            _ => None,
        })
        .collect();
    let Some(rest) = words.strip_prefix(&["as"]) else {
        return false;
    };
    let rest = rest
        .strip_prefix(&["the", "file", "name"])
        .or_else(|| rest.strip_prefix(&["a", "file", "name"]))
        .or_else(|| rest.strip_prefix(&["my", "file", "name"]))
        .or_else(|| rest.strip_prefix(&["the", "filename"]))
        .or_else(|| rest.strip_prefix(&["a", "filename"]))
        .or_else(|| rest.strip_prefix(&["my", "filename"]))
        .or_else(|| rest.strip_prefix(&["file", "name"]))
        .or_else(|| rest.strip_prefix(&["filename"]))
        .or_else(|| rest.strip_prefix(&["the", "name", "of", "the", "file"]));
    rest.is_some_and(|rest| rest.iter().all(|word| matches!(*word, "please" | "now")))
}

/// The words a first request may say before an order to save, and still be only that
/// order.
fn leads_first(part: &Said) -> bool {
    part.is(OPENS) || part.is(FILLERS) || part.is(MODALS) || part.is(&["you", "just", "kindly"])
}

/// Whether `words`, which stand between a save verb and its path, name a thing saved by
/// one of the exact first-request forms.
fn first_phrase(words: &[&str]) -> bool {
    match words {
        ["it"] | ["this"] => true,
        [det @ ("the" | "my" | "this"), noun] => {
            matches!(*det, "the" | "my" | "this") && matches!(*noun, "note" | "document" | "file")
        }
        ["the" | "my" | "this", "open", noun] => {
            matches!(*noun, "note" | "document" | "file")
        }
        _ => false,
    }
}

/// Whether `said`, the first-request clause with its path at `at`, is a listed exact
/// order to save to that path, rather than only a mention of it.
fn clause_orders(said: &[Said], at: usize) -> bool {
    if numbers(&said[at]).len() != 1 {
        return false;
    }
    if matches!(&said[at], Said::Quoted(words) if words.len() != 1) {
        return false;
    }
    let mut start = 0;
    while start < at && leads_first(&said[start]) {
        start += 1;
    }
    if start >= at {
        return false;
    }
    if said[start].is(&["use"]) {
        return at == start + 1 && named_as_file(said, at);
    }
    if !said[at + 1..].iter().all(|part| part.is(CLOSES)) {
        return false;
    }
    let mut words = Vec::new();
    for part in &said[start..at] {
        match part {
            Said::Word(word) => words.push(word.as_str()),
            _ => return false,
        }
    }
    match words.as_slice() {
        ["write", "this", "note", "to"] => true,
        ["save", "a", "copy", "of", "this", "note", "to"] => true,
        ["save", "a", "note", "of", "the", "file", "at"] => true,
        ["make", "sure", "this", "is", "saved", "to"] => true,
        ["set", "the", "file", "name", "to"] => true,
        ["store", "this", "note", "at"] => true,
        [
            "save" | "store" | "put" | "move",
            rest @ ..,
            "to" | "as" | "in",
        ] if !rest.is_empty() && first_phrase(rest) => true,
        _ => false,
    }
}

/// Whether the whole `line` is a plain first-request order to save to its one `path`: an
/// optional leading "also", "save" or "store", optionally "a copy of", "it", "this", or
/// "this"/"the"/"my" with "note", "document" or "file", "to", "as" or "in", and `path`
/// last.
fn plain_order(line: &str, path: &Found) -> bool {
    if !path.exact {
        return false;
    }
    let quote = |c: char| "\"'`“”‘’".contains(c);
    let after = line[path.at + path.text.len()..]
        .trim_start_matches(quote)
        .trim();
    if !after.trim_end_matches(['.', '!', ',']).is_empty() {
        return false;
    }
    let before = line[..path.at].trim_end_matches(quote).to_lowercase();
    let raw: Vec<&str> = before.split_whitespace().collect();
    let words = raw.strip_prefix(&["also"]).unwrap_or(&raw);
    let Some((verb, rest)) = words.split_first() else {
        return false;
    };
    if !matches!(*verb, "save" | "store") {
        return false;
    }
    let rest = rest.strip_prefix(&["a", "copy", "of"]).unwrap_or(rest);
    let Some((into, thing)) = rest.split_last() else {
        return false;
    };
    if !matches!(*into, "to" | "as" | "in") {
        return false;
    }
    match thing {
        [] => raw == ["save", "to"] || raw == ["save", "as"],
        [it] => matches!(*it, "it" | "this"),
        [det, noun] => {
            matches!(*det, "this" | "the" | "my") && matches!(*noun, "note" | "document" | "file")
        }
        _ => false,
    }
}

/// `said` from its first word that is not a filler, a modal, or a courtesy.
fn lead(said: &[Said]) -> &[Said] {
    let skip = |part: &Said| {
        part.is(FILLERS)
            || part.is(MODALS)
            || part.is(&["please", "you", "just", "kindly"])
            || *part == Said::Pause
    };
    let at = said
        .iter()
        .position(|part| !skip(part))
        .unwrap_or(said.len());
    &said[at..]
}

/// The words `said` holds, without pauses, quoted text, or ends.
fn words(said: &[Said]) -> Vec<&str> {
    said.iter()
        .filter_map(|part| match part {
            Said::Word(word) => Some(word.as_str()),
            _ => None,
        })
        .collect()
}

/// Whether the path clause `said` asks as a polite request, which still orders a save.
fn polite(said: &[Said]) -> bool {
    let words = words(said);
    words.contains(&"please")
        || words
            .windows(2)
            .any(|pair| MODALS.contains(&pair[0]) && pair[1] == "you")
}

/// Whether `said` only gives text to type or write, whatever the text holds.
fn dictates(said: &[Said]) -> bool {
    let rest = lead(said);
    let Some(Said::Word(verb)) = rest.first() else {
        return false;
    };
    let verb = verb.as_str();
    let content = &rest[1..];
    let holds = content
        .iter()
        .any(|part| matches!(part, Said::Word(_) | Said::Quoted(_)));
    if holds
        && (TEXTS.contains(&verb)
            || WRITES.contains(&verb)
            || matches!(verb, "say" | "says" | "saying" | "jot" | "note" | "draft"))
    {
        return true;
    }
    if matches!(verb, "make" | "create") {
        let words = words(content);
        let note = words.iter().position(|word| TEXT_PLACES.contains(word));
        return note.is_some_and(|at| words.len() > at + 1);
    }
    false
}

/// Whether `said` adds a condition or a timing that is not an ordinal first or a count once.
fn conditioned(said: &[Said]) -> bool {
    let words = words(said);
    if words
        .iter()
        .any(|word| CONDITIONS.contains(word) || DATES.contains(word))
    {
        return true;
    }
    for (at, word) in words.iter().enumerate() {
        if *word == "first" {
            let ordinal = at > 0
                && at + 1 < words.len()
                && [
                    "the", "a", "an", "my", "your", "this", "that", "these", "those", "its",
                ]
                .contains(&words[at - 1]);
            if !ordinal {
                return true;
            }
        }
        if *word == "once"
            && !words[at + 1..].iter().all(|next| {
                CLOSES.contains(next) || FILLERS.contains(next) || matches!(*next, "more" | "again")
            })
        {
            return true;
        }
    }
    false
}

/// Whether `said` asks for a delay before the save.
fn delayed(said: &[Said]) -> bool {
    let words = words(lead(said));
    matches!(
        words.as_slice(),
        ["give", "me" | "us", "a", "minute" | "moment" | "second", ..]
            | ["hang", "on", ..]
            | ["wait", ..]
            | ["a", "minute" | "moment" | "second", ..]
            | ["in", "a", "minute" | "moment" | "second", ..]
    )
}

/// Whether `said` asks for confirmation or approval before the save.
fn awaits(said: &[Said]) -> bool {
    let words = words(lead(said));
    let Some(&first) = words.first() else {
        return false;
    };
    if matches!(first, "confirm" | "approve") {
        return true;
    }
    matches!(first, "check" | "ask" | "show" | "let")
        && words[1..].iter().any(|word| matches!(*word, "me" | "us"))
}

/// Whether `said` withdraws or refuses the save, rather than only saying what not to do.
fn blocks(said: &[Said]) -> bool {
    let mut words = words(lead(said));
    if words.first() == Some(&"do") {
        if words.get(1) == Some(&"nothing") {
            return true;
        }
        if words.get(1) == Some(&"not") {
            words.remove(0);
        }
    }
    let Some(&first) = words.first() else {
        return false;
    };
    let saving = words.iter().any(|word| SAVES.contains(word));
    if matches!(first, "let's" | "lets") && words.get(1) == Some(&"not") {
        return saving
            || words[2..].iter().any(|word| {
                TAKES_BACK.contains(word) || WITHHOLDS.contains(word) || REFUSES.contains(word)
            });
    }
    if REFUSES.contains(&first) {
        if matches!(first, "don't" | "dont") && words.get(1) == Some(&"forget") {
            return false;
        }
        let after = &words[1..];
        let acts = after.first().is_some_and(|word| OTHERS.contains(word)) && after.len() > 1;
        let be = after.first() == Some(&"be") && after.len() > 1;
        return after.is_empty() || saving || !(acts || be);
    }
    if ["no", "nope"].contains(&first) {
        return words.len() < 2
            || saving
            || words[1..].iter().any(|word| {
                TAKES_BACK.contains(word) || WITHHOLDS.contains(word) || REFUSES.contains(word)
            });
    }
    if ["cancel", "stop"].contains(&first) {
        return words.len() < 2
            || ["that", "this", "it", "them", "these", "those"].contains(&words[1])
            || saving;
    }
    TAKES_BACK.contains(&first) || WITHHOLDS.contains(&first)
}

/// Whether `said` only says what not to do elsewhere, as "Don't close Notepad" does.
fn harmless(said: &[Said]) -> bool {
    let mut words = words(lead(said));
    if words.first() == Some(&"do") && words.get(1) == Some(&"not") {
        words.remove(0);
    }
    let Some(&first) = words.first() else {
        return false;
    };
    let rest = &words[1..];
    match first {
        "no" | "nope" => !rest.is_empty(),
        "not" | "never" | "don't" | "dont" => {
            rest.len() > 1 && (rest[0] == "be" || OTHERS.contains(&rest[0]))
        }
        "let's" | "lets" if rest.first() == Some(&"not") => {
            let after = &rest[1..];
            after.len() > 1 && (after[0] == "be" || OTHERS.contains(&after[0]))
        }
        _ => false,
    }
}

/// Whether `said` orders a complete action besides saving, without asking for me.
fn acts(said: &[Said]) -> bool {
    let rest = lead(said);
    let Some(Said::Word(first)) = rest.first() else {
        return false;
    };
    let first = first.as_str();
    let action = OTHERS.contains(&first)
        || PUTS.contains(&first)
        || TEXTS.contains(&first)
        || SAVES.contains(&first);
    let after = &rest[1..];
    let words = words(after);
    let complete = !words.is_empty()
        || first == "save"
        || after.iter().any(|part| matches!(part, Said::Quoted(_)));
    action && complete && !words.iter().any(|word| ["me", "us"].contains(word))
}

/// Whether a clause beside the save order only changes something else or asks a status
/// question, without conditioning, refusing, or rivaling the save.
fn aside(clause: &Clause, status: bool) -> bool {
    let said = &clause.said;
    if clause.or {
        return false;
    }
    if !said
        .iter()
        .any(|part| matches!(part, Said::Word(_) | Said::Quoted(_)))
    {
        return true;
    }
    if status && clause.asks && mood(said, clause.asks) == Some(Mood::Status) {
        return true;
    }
    if clause.asks {
        return false;
    }
    if said
        .iter()
        .all(|part| part.is(CLOSES) || *part == Said::Pause)
    {
        return true;
    }
    if dictates(said) && mood(said, clause.asks) == Some(Mood::Order) {
        return true;
    }
    if clause.governed || conditioned(said) || blocks(said) {
        return false;
    }
    harmless(said) || acts(said)
}

/// Whether a clause before the save order holds none of its conditions, withdrawals, or
/// requests to wait or confirm.
fn clears(clause: &Clause) -> bool {
    let said = &clause.said;
    if clause.or {
        return false;
    }
    if !said
        .iter()
        .any(|part| matches!(part, Said::Word(_) | Said::Quoted(_)))
    {
        return true;
    }
    if clause.asks {
        return mood(said, true) == Some(Mood::Status);
    }
    if dictates(said) {
        return true;
    }
    !(clause.governed || conditioned(said) || blocks(said) || delayed(said) || awaits(said))
}

/// Whether the first request `line` orders a save to its one path, and does nothing else
/// with it. Only the exact whole-message forms a correction may take, or a listed order to
/// save, count; any other request with a path only mentions it.
fn ordered_first(line: &str, paths: &[Found]) -> bool {
    if paths.len() != 1 {
        return false;
    }
    let mut marked = marked(line, paths);
    for wish in [
        "i want you to ",
        "i need you to ",
        "i'd like you to ",
        "i would like you to ",
        "don't forget to ",
        "dont forget to ",
    ] {
        marked = marked.replace(wish, "");
    }
    for clause in clauses(&marked) {
        if clause.said.iter().any(|part| !numbers(part).is_empty()) {
            if delayed(&clause.said) {
                return false;
            }
            break;
        }
        if !clears(&clause) {
            return false;
        }
    }
    if exact(line, paths).is_some() || save_order(line, paths) {
        return true;
    }
    let prefix = &line[..paths[0].at];
    if prefix.contains([',', ';', ':', '—', '–']) {
        return false;
    }
    if plain_order(line, &paths[0]) {
        return true;
    }
    let mut ordered = false;
    for clause in clauses(&marked) {
        let found: Vec<usize> = clause
            .said
            .iter()
            .enumerate()
            .filter(|(_, part)| !numbers(part).is_empty())
            .map(|(at, _)| at)
            .collect();
        if found.is_empty() {
            if ordered && !aside(&clause, false) {
                return false;
            }
            continue;
        }
        if (clause.asks && !polite(&clause.said))
            || clause.governed
            || clause.or
            || found.len() != 1
            || !clause_orders(&clause.said, found[0])
        {
            return false;
        }
        ordered = true;
    }
    ordered
}

/// Whether `said` sends its path on to someone, as "send C:\a.txt to Sam" does.
fn sends_on(said: &[Said]) -> bool {
    let last = said.iter().rposition(|part| !numbers(part).is_empty());
    let after = &said[last.map_or(0, |at| at + 1)..];
    said.iter().any(|part| part.is(&["send"])) && after.iter().any(|part| part.is(&["to"]))
}

/// What the first verb of `said` does with what comes after it. A save anywhere behind
/// another verb still counts, as in "click File to save it", but not behind one that
/// takes text.
fn purpose(said: &[Said]) -> Option<Use> {
    let path = said.last().is_some_and(|part| !numbers(part).is_empty());
    let leads = said.len() > 1 && said[said.len() - 2].is(INTO);
    let backs_up = said.iter().any(|part| part.is(&["up"]));
    let mut found = None;
    for (at, part) in said.iter().enumerate() {
        let after = |list: &[&str]| at > 0 && said[at - 1].is(list);
        // "The open document" and "press enter" hold no verb of these.
        let named = after(&["the", "a", "an", "my", "your"]) && !part.is(SAVES)
            || part.is(&["enter"]) && after(&["press", "hit", "tap"]);
        let puts = part.is(PUTS) || backs_up && part.is(&["back"]);
        if named {
            continue;
        }
        if part.is(SAVES) || path && leads && puts {
            return Some(Use::Save);
        }
        if part.is(TEXTS) {
            return Some(Use::Text);
        }
        if part.is(OTHERS) || path && puts {
            found = Some(Use::Other);
        }
    }
    found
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
    // After a colon comes what its clause is about: "type: save to C:\a.txt".
    let lowered = marked.to_lowercase();
    let mut marked = String::with_capacity(lowered.len());
    let mut before = None;
    let mut chars = lowered.chars().peekable();
    while let Some(c) = chars.next() {
        let apostrophe = c == '’'
            && before.is_some_and(char::is_alphanumeric)
            && chars.peek().copied().is_some_and(char::is_alphanumeric);
        marked.push(if apostrophe { '\'' } else { c });
        before = Some(c);
    }
    marked = marked.replace(": ", " ");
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
    // A single quote inside a word is an apostrophe; one between words may be either.
    let mut ends = text.char_indices().filter(|&(at, c)| {
        let next = text[at + c.len_utf8()..].chars().next();
        matches!(c, '"' | '”') || Some(c) == close && !next.is_some_and(char::is_alphanumeric)
    });
    if let Some((end, mark)) = ends.next() {
        if Some(mark) == close || !matches!(mark, '"' | '”') {
            let apostrophe = !matches!(mark, '"' | '”') && ends.any(|(_, other)| other == mark);
            return (end, !apostrophe || has_ending(&text[..end]));
        }
        return (end, true);
    }
    scan_path(text)
}

/// How long the path at the start of `text` is, by its file ending and the words after it.
fn scan_path(text: &str) -> (usize, bool) {
    let more = |rest: &str| {
        rest.split_whitespace()
            .any(|word| word.contains('\\') || has_ending(bare(word)))
    };
    // Whether a later folder or name shows that the path goes on over a space.
    let separator = text.chars().nth(2).filter(|c| *c == '/').unwrap_or('\\');
    let goes_on = |rest: &str| {
        for word in rest.split_whitespace() {
            if word.contains(separator) {
                return true;
            }
            let plain = bare(word).to_lowercase();
            if plain.len() < word.len() || JOINS.contains(&plain.as_str()) || is_verb(&plain) {
                return false;
            }
        }
        false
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
            let ends = is_verb(&next) || rest.trim().is_empty();
            if ends || !more(rest) {
                return (text[..start].trim_end().len(), ends && !more(rest));
            }
            continue;
        }
        let end = start + bare(word.trim_end()).len();
        let stops = end < start + word.trim_end().len();
        if (stops || has_ending(bare(word.trim_end()))) && goes_on(&text[at..]) {
            continue;
        }
        if has_ending(bare(word.trim_end())) {
            // Another ending before the sentence goes on: "my.notes v2.txt".
            let on = text[at..]
                .split_whitespace()
                .take_while(|word| !JOINS.contains(&bare(&word.to_lowercase())));
            let on = on.collect::<Vec<_>>().join(" ");
            return (end, stops || !more(&on));
        }
        if stops {
            return (end, !more(&text[at..]));
        }
    }
    let path = text.trim_end();
    // One that ends in its separator is a folder, with the file's name left open.
    (path.len(), !path.ends_with(['\\', '/']))
}

fn is_verb(word: &str) -> bool {
    [SAVES, PUTS, TEXTS, OTHERS]
        .iter()
        .any(|verbs| verbs.contains(&word))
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
            Some(Destination {
                path: None,
                mention: true,
                ..
            }) => "-".into(),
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
            (r"store this note at C:\w\june.txt", r"C:\w\june.txt"),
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
            (r"save the open document as C:\w\june.txt", r"C:\w\june.txt"),
            (r"save the open file to C:\w\june.txt", r"C:\w\june.txt"),
            (r"set the file name to C:\w\june.txt", r"C:\w\june.txt"),
        ] {
            assert_eq!(asked(&[said]), path, "{said}");
        }
    }

    #[test]
    fn a_path_keeps_its_apostrophes_and_dotted_folders() {
        for (said, path) in [
            (
                r"save it to 'C:\w\Sam's notes.txt'",
                r"C:\w\Sam's notes.txt",
            ),
            (
                r"save it to ‘C:\w\Sam’s notes.txt’",
                r"C:\w\Sam’s notes.txt",
            ),
            (r"save it to 'C:\w\june.txt' now", r"C:\w\june.txt"),
            (
                r"save it to C:\w\old.docs folder\june.txt",
                r"C:\w\old.docs folder\june.txt",
            ),
            (
                r"save it to C:\Users\John A. Smith\june.txt",
                r"C:\Users\John A. Smith\june.txt",
            ),
            (
                r"save it to C:\Acme, Inc\june.txt",
                r"C:\Acme, Inc\june.txt",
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
            (r"actually make it C:\w\july.txt", r"C:\w\july.txt"),
            (r"change it to C:\w\july.txt", r"C:\w\july.txt"),
            (
                r"no, can you save it to C:\w\july.txt instead?",
                r"C:\w\july.txt",
            ),
            (r"could you save it as C:\w\july.txt?", r"C:\w\july.txt"),
            (r"go with C:\w\july.txt instead", r"C:\w\july.txt"),
            (r"switch it to C:\w\july.txt instead", r"C:\w\july.txt"),
            ("no, did it save?", r"C:\w\june.txt"),
            ("did it save?", r"C:\w\june.txt"),
            ("did it save", r"C:\w\june.txt"),
            ("yes", r"C:\w\june.txt"),
            ("save it now please", r"C:\w\june.txt"),
            ("then close the window", r"C:\w\june.txt"),
            ("and type Buy milk at the end", r"C:\w\june.txt"),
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
            r"don't save it to c:\W\JUNE.txt",
            r"go with C:\w\july.txt or C:\w\august.txt instead",
            r"save it to C:\w\july.txt or C:\w\august.txt instead",
            r"send C:\w\july.txt to Sam instead",
            r"if it is taken, save it to C:\w\july.txt",
            r"C:\w\july.txt",
            r"what about C:\w\july.txt?",
            r"not C:\w\june.txt, C:\w\july.txt",
            r"please save it to C:\w\july.txt instead?",
            r"set it to C:\w\july.txt",
            r"type C:\w\july.txt instead",
            r"replace C:\w\june.txt with C:\w\july.txt",
            r"was it saved as C:\w\july.txt instead?",
            r"replace it with C:\w\july.txt instead",
            r"type C:\w\july.txt into the note",
            r"don't save it to C:\w\march.txt",
            r"where is it saved? it should be in C:\w\july.txt",
            r"did you save it to C:\w\march.txt?",
            r"then open C:\w\march.txt",
            r"write The old one is saved in C:\w\may.txt",
        ] {
            assert_eq!(asked(&[june, said]), "?", "{said}");
        }
        for said in [
            r"save this to C:\w\june.txt, but check with me first",
            r"save this to C:\w\june.txt and close it if it worked",
            r"save this to C:\w\june.txt please confirm first",
            r"wait until I finish and save it to C:\w\june.txt",
            r"when I say so save it to C:\w\june.txt",
            r"save this to C:\w\june.txt and call me when done",
        ] {
            assert_eq!(asked(&[said]), "?", "{said}");
        }
        for said in [
            r"save it to C:\w\june.txt and to C:\w\july.txt",
            r"save this as june.txt in C:\w",
            r"save this to C:\w\",
            r"save this to C:\w\june.txt, actually call it july.txt",
            r"save this to C:\w\my.notes v2.txt",
            r"save this to C:\w\new notes for Asha",
            r"did you save this to C:\w\june.txt?",
            "save it to \"C:\\w\\june.txt or C:\\w\\july.txt\"",
            "save it to \"C:\\w\\june.txt and C:\\w\\july.txt\"",
        ] {
            assert_eq!(asked(&[said]), "?", "{said}");
        }
    }

    #[test]
    fn write_and_put_file_a_thing_but_dictate_a_statement() {
        for (said, path) in [
            (r"write this note to C:\w\june.txt", r"C:\w\june.txt"),
            (r"put this in C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"write a note that the photos are saved in C:\w\june.txt",
                "-",
            ),
            (
                r"put in the note that the report is saved in C:\w\june.txt",
                "-",
            ),
            (r"put the note that I had saved in C:\w\june.txt", "?"),
            (r"write We store the photos in C:\w\june.txt", "?"),
            (
                r"write Buy milk and save it to C:\w\july.txt",
                r"C:\w\july.txt",
            ),
            (r"write The report is saved in C:\w\june.txt", "-"),
            (
                r"write down that the photos are saved in C:\w\june.txt",
                "-",
            ),
            (
                r"write a line saying the backup is stored at C:\w\june.txt",
                "-",
            ),
            (r"put Backup saved to C:\w\june.txt in the note", "-"),
            (r"write The report is in C:\w\june.txt", "-"),
            (r"write Photos saved in C:\w\june.txt", "-"),
            (r"write Remember to save it to C:\w\june.txt", "-"),
            (r"can you write that I saved it in C:\w\june.txt?", "-"),
            (r"write the report saved in C:\w\june.txt", "?"),
            (r"put this back where it was saved in C:\w\june.txt", "?"),
            (r"write The report is done, saved in C:\w\june.txt", "?"),
        ] {
            assert_eq!(asked(&[said]), path, "{said}");
        }
        let june = r"save this note to C:\w\june.txt";
        for (said, path) in [
            (r"write it to C:\w\july.txt instead", "?"),
            (r"no, put it in C:\w\july.txt", r"C:\w\july.txt"),
            ("write it as july", "?"),
        ] {
            assert_eq!(asked(&[june, said]), path, "{said}");
        }
    }

    #[test]
    fn a_quoted_pair_in_a_correction_asks_instead_of_panicking() {
        let june = r"save this note to C:\w\june.txt";
        for said in [
            r#""C:\w\june.txt to C:\w\july.txt" change it"#,
            r#""C:\w\june.txt or C:\w\july.txt" switch to the second"#,
        ] {
            assert_eq!(asked(&[june, said]), "?", "{said}");
        }
    }

    #[test]
    fn a_quoted_choice_in_a_correction_asks() {
        let june = r"save this note to C:\w\june.txt";
        for said in [
            r#"change it to "C:\w\june.txt or C:\w\july.txt""#,
            r#"switch it to "C:\w\june.txt or C:\w\july.txt""#,
            r#"change it to "C:\w\june.txt" or "C:\w\july.txt""#,
            r"change it to C:\w\june.txt or C:\w\july.txt",
        ] {
            assert_eq!(asked(&[june, said]), "?", "{said}");
        }
    }

    #[test]
    fn let_say_it_is_saved_keeps_the_destination_open() {
        let june = r"save this note to C:\w\june.txt";
        for said in [
            r#"let's say it is saved in C:\w\july.txt"#,
            r#"just say it's saved in C:\w\july.txt"#,
            r#"let's say we save it in C:\w\july.txt"#,
            "let's say it is saved in july",
        ] {
            assert_eq!(asked(&[june, said]), "?", "{said}");
        }
    }

    #[test]
    fn a_path_used_as_the_file_name_is_a_place_to_save() {
        for said in [
            r"use C:\w\june.txt as the file name",
            r"please use C:\w\june.txt as the file name and click Save",
            r"use C:\w\june.txt as the file name and save this note",
            r"use C:\w\june.txt as the filename",
            r"use C:\w\june.txt as my file name",
        ] {
            assert_eq!(asked(&[said]), r"C:\w\june.txt", "{said}");
            let line = said.to_owned();
            let destination =
                Destination::asked(std::slice::from_ref(&line)).expect("a place to save");
            assert!(
                destination
                    .typed_elsewhere(r"C:\w\june.txt", false, &[line])
                    .is_some(),
                "{said}"
            );
            assert!(destination.saved_as(r"C:\w\june.txt").is_none(), "{said}");
        }
        let may = r"save this note to C:\w\may.txt";
        for said in [
            r"use C:\w\june.txt as the file name",
            r"please use C:\w\june.txt as the file name and click Save",
        ] {
            assert_eq!(asked(&[may, said]), "?", "{said}");
        }
    }

    #[test]
    fn a_first_request_outside_the_exact_save_forms_asks() {
        for said in [
            r"save it to C:\w\june.txt, then open D:\x\y.txt",
            r"save this, please, to C:\w\june.txt",
            r"save this as C:\w\june.txt, not C:\w\march.txt",
            r"save this to C:\w\june.txt instead of C:\w\march.txt",
            r"don't save it to C:\w\march.txt but to C:\w\june.txt",
            r"save this to C:\w\june.txt because I need it",
            r"write Buy milk to C:\w\june.txt",
            r"write My name is Sam to C:\w\june.txt",
            r"write what is in the note to C:\w\june.txt",
            r"put this note as it is in C:\w\june.txt",
            r"put the list I have in C:\w\june.txt",
            r"write this to C:\w\june.txt in the text format",
            r"write The report is saved in C:\w\june.txt, then save it to C:\w\july.txt",
            r#"save this note to C:\w\may.txt, copy "hello" to C:\w\june.txt"#,
            r"record that the photos are saved in C:\w\june.txt",
            r"write My backup lives in C:\w\june.txt",
            r"leave Sam a reminder to save it to C:\w\june.txt",
            r"save the file name C:\w\june.txt in the note",
            r"use the file name C:\w\june.txt in the note as an example",
            r"use the file name C:\w\june.txt as the first line of the note",
            r"Add this line to the footer, Save location: C:\w\june.txt",
            r"Write this field label, Save error in C:\w\june.txt",
            r"save a bookmark for the report at C:\w\june.txt",
            r"put a copy of this in C:\w\june.txt",
            r"make a copy of this at C:\w\june.txt",
            r"export the sheet to \\nas\team\june.csv",
            r"save note.txt as C:\w\june.txt",
            r"back this up to C:\w\june.txt",
            r"put a backup in C:\w\june.txt",
            r"write the saved note to C:\w\june.txt",
        ] {
            assert_eq!(asked(&[said]), "?", "{said}");
        }
        for (said, path) in [
            (r"save this to C:\w\june.txt", r"C:\w\june.txt"),
            (r"save this as C:\w\june.txt", r"C:\w\june.txt"),
            (r"save this note to C:\w\june.txt", r"C:\w\june.txt"),
            (r"save it to C:\w\june.txt and close it", r"C:\w\june.txt"),
            (r"write this note to C:\w\june.txt", r"C:\w\june.txt"),
            (r"put this in C:\w\june.txt", r"C:\w\june.txt"),
            (r"set the file name to C:\w\june.txt", r"C:\w\june.txt"),
            (r"store this note at C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"save a copy of this note to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (
                r"save a note of the file at C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (
                r"make sure this is saved to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (
                r"write Buy milk and save it to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (r"Open Notepad. Save it to C:\w\june.txt.", r"C:\w\june.txt"),
            (r"use C:\w\june.txt as the file name", r"C:\w\june.txt"),
        ] {
            assert_eq!(asked(&[said]), path, "{said}");
        }
    }

    #[test]
    fn plain_save_orders_with_a_copy_or_also_save_to_a_path() {
        for (said, path) in [
            (
                r"save a copy of this file as C:\w\summary.txt",
                r"C:\w\summary.txt",
            ),
            (r"also save this as C:\w\backup.txt", r"C:\w\backup.txt"),
            (r"also save it to C:\w\june.txt", r"C:\w\june.txt"),
            (r"save a copy of it as C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"store a copy of the note in C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (r"also save my document to C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"save a copy of this note to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (r"Also store this file as C:\w\june.txt.", r"C:\w\june.txt"),
            (
                r"also save a copy of the file in C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (r"store my document in C:\w\june.txt", r"C:\w\june.txt"),
            (r#"also save this as "C:\w\june.txt""#, r"C:\w\june.txt"),
        ] {
            assert_eq!(asked(&[said]), path, "{said}");
            let line = said.to_owned();
            let destination =
                Destination::asked(std::slice::from_ref(&line)).expect("a place to save");
            assert!(!destination.mention, "{said}");
            assert!(
                destination
                    .typed_elsewhere(path, false, std::slice::from_ref(&line))
                    .is_some(),
                "{said}"
            );
            assert!(destination.saved_as(path).is_none(), "{said}");
        }
        for said in [
            r"also save this as a reminder about C:\w\june.txt",
            r"save a copy of this file as C:\w\june.txt or C:\w\july.txt",
            r"I also saved this as C:\w\june.txt",
            r"also save this as C:\w\june.txt because I need it",
            r"also save this as C:\w\june.txt please",
            r"save a copy of the it as C:\w\june.txt",
            r"save the copy of this note as C:\w\june.txt",
            r"save a copy of a note as C:\w\june.txt",
            r"save also this as C:\w\june.txt",
            r"please also save this as C:\w\june.txt",
            r"also save this as C:\w\june.txt and close it",
            r"also save this as C:\w\june.txt now",
            r"also save this as C:\w\june.txt?",
            r"also save this at C:\w\june.txt",
            r"also store it into C:\w\june.txt",
            r"save a copy this note to C:\w\june.txt",
            r"save a copy of the open note to C:\w\june.txt",
            r"save a copy of the this note to C:\w\june.txt",
        ] {
            assert!(matches!(asked(&[said]).as_str(), "?" | "-"), "{said}");
        }
    }

    #[test]
    fn a_mentioned_path_never_authorizes_saving() {
        for said in [
            r"actually leave a note about the file at C:\w\june.txt",
            r"open C:\w\june.txt",
            r"type C:\w\june.txt into the note",
            r"go to C:\w",
            r#"let's say it is saved in C:\w\june.txt"#,
        ] {
            let line = said.to_owned();
            let destination =
                Destination::asked(std::slice::from_ref(&line)).expect("the path is mentioned");
            assert!(destination.saved_as(r"C:\w\june.txt").is_some(), "{said}");
            assert!(
                destination
                    .typed_elsewhere(r"C:\w\june.txt", false, &[line])
                    .is_none(),
                "{said}"
            );
        }
        for said in [
            r"Add this line to the footer, Save location: C:\w\june.txt",
            r"Write this field label, Save error in C:\w\june.txt",
            r"save a bookmark for the report at C:\w\june.txt",
            r"record that the photos are saved in C:\w\june.txt",
            r#"save this note to C:\w\may.txt, copy "hello" to C:\w\june.txt"#,
        ] {
            let line = said.to_owned();
            let destination = Destination::asked(&[line]).expect("the path is mentioned");
            assert!(destination.saved_as(r"C:\w\june.txt").is_some(), "{said}");
            assert!(
                destination.typed_as_name(r"C:\w\june.txt").is_some(),
                "{said}"
            );
        }
        let line = r"save this note to C:\w\june.txt".to_owned();
        let destination = Destination::asked(&[line]).unwrap();
        assert!(destination.saved_as(r"C:\w\june.txt").is_none());
    }

    #[test]
    fn a_path_for_anything_else_is_no_place_to_save() {
        for said in [
            r"type save to C:\w\june.txt into the note",
            r"type the file name C:\w\june.txt into the note",
            r"type The report is saved in C:\w\june.txt",
            r"add a line that says the backup is stored at C:\w\june.txt",
            "type \"C:\\w\\june.txt or C:\\w\\july.txt\" into the note",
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
