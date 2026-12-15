use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zipline::{
    actions::contract::{Action, ActionExecutor, Operation, Route},
    browser::{
        CdpBrowser, CdpConfig,
        contract::{Browser, BrowserDriver},
    },
    uia::contract::{Role, UiReader},
};

const SUBMISSION: &str = "/submitted?name=Alex+Morgan&email=alex%40example.com&agreed=true";
const TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> io::Result<()> {
    let profile = env::temp_dir().join(format!(
        "zipline-agent-form-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let result = run(profile.clone());
    let _ = fs::remove_dir_all(profile);
    result
}

fn run(profile: PathBuf) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let base = format!("http://{}", listener.local_addr()?);
    thread::spawn(move || {
        for stream in listener.incoming().map_while(Result::ok) {
            let _ = serve(stream);
        }
    });

    let mut browser = CdpBrowser::new(CdpConfig {
        profile_dir: Some(profile),
        headless: true,
        ..CdpConfig::default()
    });
    browser
        .connect_agent_profile(Browser::Chrome)
        .map_err(problem)?;
    let initial = browser.current_url().map_err(problem)?;
    browser.navigate(&base).map_err(io::Error::other)?;
    browser
        .wait_for_url_change(&initial, TIMEOUT)
        .ok_or_else(|| io::Error::other("form did not load"))?;
    let quiet = Duration::from_millis(100);
    if !browser.wait_for_network_idle(quiet, TIMEOUT) {
        return Err(io::Error::other("form load did not reach network idle"));
    }

    let snapshot = browser.snapshot();
    let previous = browser.current_url().map_err(problem)?;
    for (name, role, operation) in [
        (
            "Name",
            Role::Edit,
            Operation::SetValue("Alex Morgan".into()),
        ),
        (
            "Email",
            Role::Edit,
            Operation::SetValue("alex@example.com".into()),
        ),
        (
            "I agree to the demo terms",
            Role::Checkbox,
            Operation::Toggle,
        ),
        ("Submit registration", Role::Button, Operation::Invoke),
    ] {
        let element = snapshot
            .elements
            .iter()
            .find(|element| element.name == name && element.role == role)
            .ok_or_else(|| io::Error::other(format!("missing AX element: {name}")))?;
        browser
            .execute(
                &Action {
                    target: element.reference,
                    operation,
                },
                Route::BackgroundOnly,
            )
            .map_err(|error| io::Error::other(format!("could not act on {name}: {error:?}")))?;
    }

    let submitted = browser.wait_for_url_change(&previous, TIMEOUT);
    let expected = format!("{base}{SUBMISSION}");
    if submitted.as_deref() != Some(&expected) || !browser.wait_for_network_idle(quiet, TIMEOUT) {
        return Err(io::Error::other(format!(
            "submission did not settle: {submitted:?}"
        )));
    }
    let screenshot = env::temp_dir().join("zipline_browser_form.png");
    fs::write(
        &screenshot,
        browser.capture_screenshot_png().map_err(problem)?,
    )?;
    println!("Verified submission: {expected}");
    println!("Screenshot: {}", screenshot.display());
    Ok(())
}

fn problem(error: impl std::fmt::Debug) -> io::Error {
    io::Error::other(format!("{error:?}"))
}

fn serve(mut stream: TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    let mut request = BufReader::new(&mut stream);
    let mut line = String::new();
    request.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
    loop {
        line.clear();
        if request.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
    }
    let (status, body) = match path.as_str() {
        "/" => ("200 OK", page(false)),
        SUBMISSION => ("200 OK", page(true)),
        _ => ("404 Not Found", String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn page(submitted: bool) -> String {
    let (title, description, name, email, checked, button) = if submitted {
        (
            "Registration complete",
            "Chrome submitted these values from the form.",
            "value=\"Alex Morgan\" readonly",
            "value=\"alex@example.com\" readonly",
            "checked disabled",
            "<p class=\"done\">&#10003; Form submitted successfully</p>",
        )
    } else {
        (
            "Event registration",
            "Enter your details to reserve a spot.",
            "",
            "",
            "",
            "<button>Submit registration</button>",
        )
    };
    format!(
        r#"<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} · Zipline</title>
<style>
* {{ box-sizing: border-box; }}
body {{ margin: 0; background: #edf4fb; color: #172642; font: 16px system-ui, sans-serif; }}
main {{ max-width: 570px; margin: 38px auto; background: white; border: 1px solid #dce7f3;
  border-radius: 20px; padding: 32px 38px; box-shadow: 0 12px 34px #163a6615; }}
h1 {{ font-size: 32px; margin: 6px 0; letter-spacing: -.03em; }}
p {{ color: #425673; margin: 0 0 22px; }}
.tag {{ color: #1b528a; font-weight: 700; font-size: 12px; letter-spacing: .13em; text-transform: uppercase; }}
label {{ display: block; font-weight: 600; margin: 0 0 14px; }}
input:not([type=checkbox]) {{ display: block; width: 100%; margin-top: 5px; padding: 10px 12px;
  border: 1px solid #b9cee4; background: #f8fbff; border-radius: 8px; color: #172642; font: inherit; font-weight: 400; }}
input[type=checkbox] {{ accent-color: #2164a6; margin-right: 8px; }}
button, .done {{ border: 0; border-radius: 8px; padding: 11px 14px; font: inherit; font-weight: 700; }}
button {{ background: #195387; color: white; }}
.done {{ background: #e3f5eb; color: #16593b; margin: 20px 0 0; }}
</style>
<main>
  <span class="tag">Zipline &nbsp;/&nbsp; Browser demo</span>
  <h1>{title}</h1>
  <p>{description}</p>
  <form action="/submitted">
    <label>Name<input name="name" required {name}></label>
    <label>Email<input name="email" type="email" required {email}></label>
    <label><input name="agreed" type="checkbox" value="true" required {checked}>I agree to the demo terms</label>
    {button}
  </form>
</main></html>"#
    )
}
