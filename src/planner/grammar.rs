use super::boundary::Snapshot;

/// GBNF for llama.cpp that forces the structure and key order of a reply.
/// The parser still checks ranges, lengths and ids. Kept identical to the
/// grammar in docs/planner-reply-format.md.
pub const GRAMMAR: &str = r#"root    ::= (body nl)* (body | end | step nl end) nl?
body    ::= step nl (act | cancel) | act | cancel
end     ::= ask | done
nl      ::= "\n"
step    ::= "{\"step\":" id ",\"goal\":" text "}"
act     ::= "{\"act\":" id ",\"step\":" id ",\"do\":" op confirm? "}"
op      ::= click | type | toggle | select | press | scroll | open
click   ::= "\"click\",\"control\":" control
type    ::= "\"type\",\"control\":" control ",\"text\":" text
toggle  ::= "\"toggle\",\"control\":" control
select  ::= "\"select\",\"control\":" control ",\"option\":" text
press   ::= "\"press\"" (",\"control\":" control)? ",\"keys\":" keys
scroll  ::= "\"scroll\",\"control\":" control ",\"lines\":" lines
open    ::= "\"open\",\"app\":" text
confirm ::= ",\"confirm\":" text
cancel  ::= "{\"cancel\":" id "}"
ask     ::= "{\"ask\":" text "}"
done    ::= "{\"done\":" text "}"
control ::= id
id      ::= [1-9] [0-9]? [0-9]? [0-9]?
lines   ::= "-"? [1-9] [0-9]?
keys    ::= "\"" [a-z0-9]+ ("+" [a-z0-9]+)* "\""
text    ::= "\"" char+ "\""
char    ::= [^"\\\x00-\x1F] | "\\" (["\\/bfnrt] | "u" [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F] [0-9a-fA-F])
"#;

/// The grammar with `control` narrowed to the ids in this turn's table.
pub fn for_table(snapshot: &Snapshot) -> String {
    if snapshot.controls.is_empty() {
        return GRAMMAR.to_owned();
    }
    let ids: Vec<String> = snapshot
        .controls
        .iter()
        .map(|control| format!("\"{}\"", control.id))
        .collect();
    GRAMMAR.replace(
        "control ::= id",
        &format!("control ::= {}", ids.join(" | ")),
    )
}
