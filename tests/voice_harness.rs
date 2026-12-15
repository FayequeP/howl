#[cfg(windows)]
#[path = "voice_harness/windows.rs"]
mod windows;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
        .map(|word| word.replace(['\'', '’'], "").to_lowercase())
        .filter(|word| !word.is_empty())
        .collect()
}

fn word_errors(reference: &[String], hypothesis: &[String]) -> usize {
    let mut row: Vec<_> = (0..=hypothesis.len()).collect();
    for (i, expected) in reference.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, actual) in hypothesis.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(expected != actual)).min(1 + above.min(row[j]));
            diagonal = above;
        }
    }
    row[hypothesis.len()]
}

#[test]
fn normalizes_case_and_punctuation_for_wer() {
    assert_eq!(words("  DON’T, click Save! "), ["dont", "click", "save"]);
    assert_eq!(words(" ' ' … "), Vec::<String>::new());
}

#[test]
fn counts_word_substitutions_insertions_and_deletions() {
    let expected = words("click the save button now");
    assert_eq!(word_errors(&expected, &expected), 0);
    assert_eq!(word_errors(&expected, &[]), 5);
    assert_eq!(
        word_errors(&expected, &words("click the red save button")),
        2
    );
    assert_eq!(word_errors(&words("save"), &words("please save it")), 2);
}
