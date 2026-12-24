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
/// Words before an order that leave it an order: "I would like you to", "try to".
const LEADS: &[&str] = &[
    "please", "just", "now", "also", "kindly", "actually", "instead", "i", "i'd", "you", "we",
    "me", "us", "to", "want", "need", "like", "should", "must", "have", "let's", "let", "go",
    "ahead", "try", "help", "remember", "don't", "dont", "do", "not", "never", "forget", "be",
    "sure", "how", "about", "mind", "is", "it", "possible", "when", "once", "after", "you're",
    "you've", "are", "done", "finished",
];
/// Verbs that work the app on the way to a save, as in "click File to save it".
const WORKS_APP: &[&str] = &["click", "press", "use", "choose", "select", "open", "go"];
/// Words that say what to save: "a copy of the whole note".
const FILED: &[&str] = &[
    "note", "notes", "document", "text", "file", "page", "copy", "backup", "export", "report",
    "letter", "list", "sheet", "table", "image", "picture", "draft", "contents", "content", "work",
    "changes", "of", "in", "on", "from", "whole", "entire", "current", "open", "full", "same",
    "new", "saved", "down", "out", "up", "back", "over",
];
/// Words that ask for a thing to be so, as in "make sure this is saved to C:\a.txt".
const WISHES: &[&str] = &[
    "sure", "ensure", "want", "like", "need", "needs", "should", "must",
];
/// Words that go with them.
const WISHED: &[&str] = &[
    "make", "is", "are", "be", "been", "being", "get", "gets", "got", "to",
];
/// Words that, with the ones above, make "no, use C:\a.txt" or "I meant C:\a.txt" a correction
/// and nothing else.
const CORRECTS: &[&str] = &[
    "use", "change", "what", "with", "from", "of", "than", "meant", "said", "maybe",
];
/// Words after a path that leave the order as it is.
const ENDS: &[&str] = &["please", "now", "instead", "of", "too", "again", "thanks"];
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
        let mut save_to = false;
        let mut rest = Vec::new();
        for line in instructions {
            let paths = paths(line);
            let kept = follow(line, &paths, &mut latest, &mut save_to);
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
/// `save_to` is whether they said "save this to" that place. Returns, for each of its `paths`,
/// whether it is a place to save to.
fn follow(
    line: &str,
    paths: &[Found],
    latest: &mut Option<Option<String>>,
    save_to: &mut bool,
) -> Vec<bool> {
    let mut saves = vec![false; paths.len()];
    let mut ordered = false;
    let given_before = latest.is_some();
    let mut carried = latest.as_ref().map(|_| Use::Save);
    // Whether a bare path would correct the place: not after "leave a note," for one.
    let mut carried_order = true;
    let mut carried_save_to = *save_to;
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
        let first = found.first().map_or(said.len(), |&(at, _)| at);
        let after = &said[(last + 1).min(said.len())..];
        let orders = !about_path(after)
            && (carried_order && corrects(&said[..last]) || files(&said[..last], found.is_empty()));
        let ends = said[first..]
            .iter()
            .all(|part| part.is(ENDS) || !numbers(part).is_empty());
        let saves_to = if found.is_empty() {
            orders && carried_save_to || save_order(&said)
        } else if swaps || purpose(&said[..=last]) != Some(Use::Save) {
            orders && carried_save_to && ends && (changes || first == 0 || said[0].is(INTO))
        } else {
            said[..first].last().is_some_and(|part| part.is(INTO))
                && save_order(&said[..first])
                && ends
        };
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
        let mut taken = false;
        for (nth, &(at, path)) in found.iter().enumerate() {
            let before = &said[..at];
            // Two paths in one pair of quotes stand at the same place.
            let from = nth
                .checked_sub(1)
                .map_or(0, |last| found[last].0 + 1)
                .min(at);
            let used = if swaps {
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
                || !orders && latest.is_some() && !current
            {
                *latest = Some(None);
            } else {
                *latest = Some(place);
                *save_to = saves_to;
                ordered = true;
                taken = true;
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
        // A question or a refusal before the new path leaves it a correction.
        carried_order =
            orders || taken || carried_order && found.is_empty() && (asks || refuses || begins);
        carried_save_to = saves_to;
    }
    saves
}

/// What the clause `said` begins as, or `None` when only its sentence can tell.
fn mood(said: &[Said], asks: bool) -> Option<Mood> {
    let mut words = said
        .iter()
        .skip_while(|part| part.is(FILLERS) || part.is(TAKES_BACK) || **part == Said::Pause);
    let first = words.next()?;
    let next = |list: &[&str]| words.clone().next().is_some_and(|part| part.is(list));
    let suggests = first.is(&["what", "how"]) && next(&["about"])
        || first.is(&["why"]) && next(&["not", "don't", "dont"]);
    if first.is(MODALS) {
        return Some(match next(&["you", "we"]) || !asks {
            true => Mood::Order,
            false => Mood::Open,
        });
    }
    if first.is(ASKS) && !suggests {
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
    // "In the note", but not "in the text format".
    let after = &said[end..];
    let into_the_text = (2..after.len()).any(|at| {
        after[at - 2].is(&["in", "into"])
            && after[at - 1].is(&["the", "my", "this", "a", "your"])
            && after[at].is(TEXT_PLACES)
            && !after.get(at + 1).is_some_and(|next| {
                matches!(next, Said::Word(_)) && !next.is(TEXT_PLACES) && !next.is(GOES_ON)
            })
    });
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

/// Whether `said`, the words up to a path if it has one, is "save this note to".
fn save_order(said: &[Said]) -> bool {
    let leads = [LEADS, FILLERS, MODALS, TAKES_BACK];
    let mut words = said
        .iter()
        .skip_while(|part| leads.iter().any(|list| part.is(list)));
    if !words.next().is_some_and(|verb| verb.is(&["save"])) {
        return false;
    }
    let what: Vec<&Said> = words.collect();
    let (into, what) = match what.as_slice() {
        [what @ .., into] if into.is(INTO) => (Some(into), what),
        what => (None, what),
    };
    // "Save a note of the file at C:\a.txt" may tell where the file is.
    let of = into.is_some_and(|into| into.is(&["to", "as", "into"]));
    let tells = [INTO, STATES, DESCRIBES, SAVES];
    what.len() < 2
        || !what
            .iter()
            .any(|part| tells.iter().any(|list| part.is(list)) || part.is(&["of", "about"]) && !of)
}

/// Whether `after`, the words after a path, may be about the path itself, as "in my notes" and
/// "is for Sam" are.
fn about_path(after: &[Said]) -> bool {
    after.iter().any(|part| part.is(INTO) && !part.is(&["it"]))
        || after.first().is_some_and(|part| part.is(STATES))
}

/// Whether `said`, the words up to a path, only puts that path in place of the last, as "no,
/// to" and "go with" do. Any other word may tell of the path, as "in my notes" does.
fn corrects(said: &[Said]) -> bool {
    let known = [
        LEADS, FILLERS, MODALS, TAKES_BACK, CHANGES, SWAPS, REFUSES, INTO, CORRECTS,
    ];
    // "It is from C:\a.txt" and "remember C:\a.txt" tell of a path too.
    let mentions = |part: &Said| part.is(&["is", "are", "also", "remember", "forget"]);
    !said.last().is_some_and(|part| part.is(&["from"]))
        && said.iter().all(|part| {
            !mentions(part) && known.iter().any(|list| part.is(list)) || !numbers(part).is_empty()
        })
}

/// Whether `said`, the words up to a path unless there is `no_path`, files the note there and
/// does nothing else. It goes by words it knows: any other may belong to a text that only
/// mentions the path.
fn files(said: &[Said], no_path: bool) -> bool {
    let leads = |part: &Said| {
        [LEADS, FILLERS, MODALS, TAKES_BACK]
            .iter()
            .any(|list| part.is(list))
    };
    let known = |part: &Said| {
        [THINGS, FILED, INTO].iter().any(|list| part.is(list)) || matches!(part, Said::Quoted(_))
    };
    let at = said
        .iter()
        .position(|part| !leads(part) || part.is(&["go"]));
    let Some((verb, rest)) = at.and_then(|at| said[at..].split_first()) else {
        return false;
    };
    let wishes = said.iter().any(|part| part.is(WISHES))
        && matches!(said, [.., tells, into] if tells.is(TELLS) && into.is(INTO))
        && !(verb.is(FILED)
            || verb.is(PUTS) && !rest.first().is_some_and(|next| next.is(&["sure"])));
    if wishes
        && said.iter().all(|part| {
            leads(part) || known(part) || part.is(WISHES) || part.is(WISHED) || part.is(TELLS)
        })
    {
        return true;
    }
    // "Set the file name to C:\a.txt"; any other verb may write a name down.
    let named = match rest {
        [of @ .., name, into] if into.is(INTO) && name.is(&["name"]) => Some(of),
        [of @ .., name] if name.is(&["name"]) => Some(of),
        _ => None,
    };
    if verb.is(&["use", "set", "change"]) && named.is_some_and(|of| of.iter().all(known)) {
        return true;
    }
    if verb.is(WORKS_APP) {
        return (1..rest.len()).any(|at| {
            rest[at - 1].is(&["to"]) && orders_save(&rest[at]) && files(&rest[at..], no_path)
        });
    }
    let saves = orders_save(verb) || verb.is(&["saving"]);
    // "Write down the file" and "a note of the file" tell of it.
    let tells_of = rest.first().is_some_and(|part| part.is(&["down"]))
        || matches!(rest, [a, thing, _, _, ..] if a.is(&["a"]) && thing.is(&["note", "list"]));
    // "The file at C:\a.txt" may tell where that file is; "the note at C:\a.txt" may not.
    let of = rest.iter().any(|part| part.is(&["of"]));
    let tells_where = matches!(rest, [.., thing, into] if !into.is(&["to", "as", "into", "it"])
            && ![THINGS, TEXT_PLACES, INTO, &["notes", "open", "up"]].iter().any(|list| thing.is(list)))
        && (of || !saves);
    // "Save file: C:\a.txt" may be a label, and "make a note" is no save.
    let leads_there = match no_path {
        true => saves,
        false => verb.is(&["name", "call"]) || rest.last().is_some_and(|part| part.is(INTO)),
    };
    // "The note that is open", "what is in the note".
    let describes =
        |at: usize| rest[at].is(STATES) && at > 0 && rest[at - 1].is(&["that", "what", "which"]);
    (saves || verb.is(PUTS) || verb.is(&["back", "set", "change"]))
        && !tells_of
        && !tells_where
        && leads_there
        && (0..rest.len()).all(|at| known(&rest[at]) || describes(at))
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
    let mut marked = marked.to_lowercase().replace("i’d", "i'd");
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
        let apostrophe = !matches!(mark, '"' | '”') && ends.any(|(_, other)| other == mark);
        return (end, !apostrophe || has_ending(&text[..end]));
    }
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
            (
                r"save it to C:\w\june.txt, then open D:\x\y.txt",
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
            (
                r"no, can you save it to C:\w\july.txt instead?",
                r"C:\w\july.txt",
            ),
            (r"could you save it as C:\w\july.txt?", r"C:\w\july.txt"),
            (
                r"please save it to C:\w\july.txt instead?",
                r"C:\w\july.txt",
            ),
            (r"go with C:\w\july.txt instead", r"C:\w\july.txt"),
            (r"switch it to C:\w\july.txt instead", r"C:\w\july.txt"),
            (r"type C:\w\july.txt instead", r"C:\w\july.txt"),
            (
                r"replace C:\w\june.txt with C:\w\july.txt",
                r"C:\w\july.txt",
            ),
            ("no, did it save?", r"C:\w\june.txt"),
            (r"was it saved as C:\w\july.txt instead?", r"C:\w\june.txt"),
            (r"replace it with C:\w\july.txt instead", r"C:\w\july.txt"),
            (r"type C:\w\july.txt into the note", r"C:\w\june.txt"),
            (r"don't save it to C:\w\march.txt", r"C:\w\june.txt"),
            ("did it save?", r"C:\w\june.txt"),
            (
                r"where is it saved? it should be in C:\w\july.txt",
                r"C:\w\july.txt",
            ),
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
            r"don't save it to c:\W\JUNE.txt",
            r"go with C:\w\july.txt or C:\w\august.txt instead",
            r"save it to C:\w\july.txt or C:\w\august.txt instead",
            r"send C:\w\july.txt to Sam instead",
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
            (r"write Buy milk to C:\w\june.txt", r"C:\w\june.txt"),
            (r"write My name is Sam to C:\w\june.txt", r"C:\w\june.txt"),
            (
                r"write what is in the note to C:\w\june.txt",
                r"C:\w\june.txt",
            ),
            (r"put this note as it is in C:\w\june.txt", r"C:\w\june.txt"),
            (r"put a backup in C:\w\june.txt", r"C:\w\june.txt"),
            (r"write the saved note to C:\w\june.txt", r"C:\w\june.txt"),
            (r"put the list I have in C:\w\june.txt", r"C:\w\june.txt"),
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
                r"write this to C:\w\june.txt in the text format",
                r"C:\w\june.txt",
            ),
            (
                r"write Buy milk and save it to C:\w\july.txt",
                r"C:\w\july.txt",
            ),
            (
                r"write The report is saved in C:\w\june.txt, then save it to C:\w\july.txt",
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
            (
                r"write The old one is saved in C:\w\may.txt",
                r"C:\w\june.txt",
            ),
            (r"write it to C:\w\july.txt instead", r"C:\w\july.txt"),
            (r"no, put it in C:\w\july.txt", r"C:\w\july.txt"),
            ("write it as july", "?"),
        ] {
            assert_eq!(asked(&[june, said]), path, "{said}");
        }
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
