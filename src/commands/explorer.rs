use super::{speech, split_verb, splits, unquote};
use crate::actions::contract::ExplorerCommand;

pub fn parse_spoken(command: &str) -> Option<ExplorerCommand> {
    let command = speech::clean_start(command);
    let (verb, rest) = split_verb(command.trim_end())?;
    let rest = speech::trim_politeness(rest);
    if verb.eq_ignore_ascii_case("create") {
        let (kind, name) = split_verb(rest)?;
        return (kind.eq_ignore_ascii_case("folder") && valid_name(unquote(name)))
            .then(|| ExplorerCommand::CreateFolder(unquote(name).to_owned()));
    }
    let parts = splits(rest, &[" to "]);
    let [(item, destination)] = parts.as_slice() else {
        return None;
    };
    let (item, destination) = (unquote(item), unquote(destination));
    if !valid_name(item) || !valid_name(destination) {
        return None;
    }
    if verb.eq_ignore_ascii_case("rename") {
        Some(ExplorerCommand::Rename {
            item: item.into(),
            name: destination.into(),
        })
    } else if verb.eq_ignore_ascii_case("move") {
        Some(ExplorerCommand::Move {
            item: item.into(),
            folder: destination.into(),
        })
    } else {
        None
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with([' ', '.'])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        && !matches!(
            name.split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase()
                .as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "CONIN$"
                | "CONOUT$"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
                | "COM¹"
                | "COM²"
                | "COM³"
                | "LPT¹"
                | "LPT²"
                | "LPT³"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spoken_explorer_commands() {
        assert_eq!(
            parse_spoken("create folder Receipts"),
            Some(ExplorerCommand::CreateFolder("Receipts".into()))
        );
        assert_eq!(
            parse_spoken("Zipline, please rename Invoice to Invoice 2026"),
            Some(ExplorerCommand::Rename {
                item: "Invoice".into(),
                name: "Invoice 2026".into()
            })
        );
        assert_eq!(
            parse_spoken("move \"Notes to Review.txt\" to Archive"),
            Some(ExplorerCommand::Move {
                item: "Notes to Review.txt".into(),
                folder: "Archive".into()
            })
        );
    }

    #[test]
    fn rejects_missing_ambiguous_or_unsafe_names() {
        for command in [
            "create folder",
            "create folder ..",
            "create folder NUL.txt",
            "rename Invoice Archive",
            "rename Invoice to",
            "move Invoice to Archive to Inbox",
            "move Invoice to C:\\Archive",
            "move ../Invoice to Archive",
            "create folder \"trailing \"",
        ] {
            assert_eq!(parse_spoken(command), None, "{command}");
        }
    }
}
