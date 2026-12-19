use std::{fs, path::Path};

fn front_matter_field(text: &str, field: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    for line in lines {
        let line = line.trim_end();
        if line == "---" {
            break;
        }
        if let Some(rest) = line
            .strip_prefix(field)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            return Some(rest.trim().trim_matches('"').trim().to_string());
        }
    }
    None
}

#[test]
fn every_claude_skill_has_name_and_description_front_matter() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".claude/skills");
    let mut checked = 0;
    for entry in fs::read_dir(&root).expect(".claude/skills exists") {
        let path = entry.expect("readable entry").path().join("SKILL.md");
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path).expect("SKILL.md is UTF-8");
        for field in ["name", "description"] {
            let value = front_matter_field(&text, field);
            assert!(
                value.is_some_and(|value| !value.is_empty()),
                "{} has no {field} in its front matter",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "no .claude/skills/*/SKILL.md found");
}
