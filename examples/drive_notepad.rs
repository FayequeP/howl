#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        env,
        path::PathBuf,
        process::Command,
        thread,
        time::{Duration, Instant},
    };
    use zipline::{
        actions::contract::{Action, ActionExecutor, Operation, Route},
        uia::{
            NativeUi,
            contract::{Role, UiEvents, UiReader},
        },
        verification::{EventVerifier, contract::Verifier},
    };

    let text = env::args()
        .nth(1)
        .unwrap_or_else(|| "Zipline wrote this in Notepad using Windows UI Automation.".into());
    let notepad = PathBuf::from(env::var_os("SystemRoot").ok_or("SystemRoot is not set")?)
        .join("System32")
        .join("notepad.exe");
    let mut child = Command::new(notepad).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut reader, mut events, mut executor) = loop {
        if let Some(status) = child.try_wait()? {
            return Err(format!("Notepad exited before opening an editor: {status}").into());
        }
        match NativeUi::for_process(child.id()) {
            Ok(adapters) => break adapters,
            Err(error) if Instant::now() >= deadline => return Err(error.into()),
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    };
    let target = loop {
        let snapshot = reader.snapshot();
        let mut edits = snapshot
            .elements
            .iter()
            .filter(|element| element.role == Role::Edit);
        if let Some(element) = edits.next()
            && edits.next().is_none()
        {
            break element.reference;
        }
        if Instant::now() >= deadline {
            return Err("Notepad did not expose exactly one editor".into());
        }
        thread::sleep(Duration::from_millis(100));
    };
    let action = Action {
        target,
        operation: Operation::SetValue(text),
    };
    events.discard_pending();
    let receipt = executor
        .execute(&action, Route::ForegroundAllowed)
        .map_err(|error| format!("Notepad action failed: {error:?}"))?;
    let result = EventVerifier.verify(receipt, &mut events, Duration::from_secs(2));
    println!("Notepad postcondition: {result:?}");
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Notepad demo requires Windows.");
}
