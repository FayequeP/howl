#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, time::Duration};
    use zipline::{
        actions::contract::{Action, ActionExecutor, Operation, Route},
        uia::{
            NativeUi,
            contract::{Role, UiEvents, UiReader},
        },
        verification::{
            EventVerifier,
            contract::{Verification, Verifier},
        },
    };

    let mut args = env::args().skip(1);
    let pid = args.next().ok_or("missing fixture PID")?.parse()?;
    let command = args.next();
    let (mut reader, mut events, mut executor) = NativeUi::for_process(pid)?;
    let snapshot = reader.snapshot();
    if command.as_deref() == Some("inspect") {
        println!("quality: {:?}", snapshot.quality);
        for element in &snapshot.elements {
            println!("{:?}", element.name);
        }
        return Ok(());
    }
    let (name, role, operation) = match command.as_deref() {
        Some("type") => (
            "Query",
            Role::Edit,
            Operation::SetValue(args.next().ok_or("missing query text")?),
        ),
        Some("search") => ("Search", Role::Button, Operation::Invoke),
        Some("click") => ("Apply", Role::Button, Operation::Invoke),
        _ => return Err("expected inspect, type, search, or click".into()),
    };

    let target = snapshot
        .elements
        .iter()
        .find(|element| element.name == name && element.role == role)
        .ok_or("fixture control not found")?
        .reference;
    events.discard_pending();
    let receipt = executor
        .execute(&Action { target, operation }, Route::BackgroundOnly)
        .map_err(|error| format!("fixture action failed: {error:?}"))?;
    match EventVerifier.verify(receipt, &mut events, Duration::from_secs(2)) {
        Verification::Verified => {
            println!("Verified: {name}");
            Ok(())
        }
        Verification::Unknown => Err("Unverified (Unknown)".into()),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The low-spec UIA benchmark requires Windows.");
    std::process::exit(1);
}
