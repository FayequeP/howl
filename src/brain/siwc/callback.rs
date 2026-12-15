use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

use super::{BrainError, REGISTRATION_CLIENT};

const PATH: &str = "/auth/callback";

pub(super) struct Listener(TcpListener);

impl Listener {
    pub(super) fn bind() -> Result<Self, BrainError> {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| BrainError::SignInFailed)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| BrainError::SignInFailed)?;
        Ok(Self(listener))
    }

    pub(super) fn redirect_uri(&self) -> Result<String, BrainError> {
        let address = self.0.local_addr().map_err(|_| BrainError::SignInFailed)?;
        Ok(format!("http://{address}{PATH}"))
    }

    pub(super) fn wait(
        self,
        state: &str,
        client: Option<&str>,
    ) -> Result<(String, String), BrainError> {
        let deadline = Instant::now() + Duration::from_secs(180);
        while Instant::now() < deadline {
            match self.0.accept() {
                Ok((mut stream, _)) => {
                    let result = read_headers(&mut stream, deadline)
                        .and_then(|request| parse(&request, state, client));
                    let (status, message) = if result.is_some() {
                        ("200 OK", "Return to Zipline to finish signing in.")
                    } else {
                        ("400 Bad Request", "This callback is not valid.")
                    };
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=UTF-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
                        message.len()
                    );
                    if let Some(result) = result {
                        return result;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(50))
                }
                Err(_) => return Err(BrainError::SignInFailed),
            }
        }
        Err(BrainError::SignInCancelled)
    }
}

fn read_headers(stream: &mut TcpStream, deadline: Instant) -> Option<String> {
    stream.set_nonblocking(false).ok()?;
    let end = deadline.min(Instant::now() + Duration::from_secs(2));
    let mut data = [0; 8192];
    let mut len = 0;
    while len < data.len() {
        stream
            .set_read_timeout(Some(end.checked_duration_since(Instant::now())?))
            .ok()?;
        let read = stream.read(&mut data[len..]).ok()?;
        if read == 0 {
            return None;
        }
        len += read;
        if let Some(end) = data[..len]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
        {
            return String::from_utf8(data[..end].to_vec()).ok();
        }
    }
    None
}

fn parse(
    request: &str,
    state: &str,
    client: Option<&str>,
) -> Option<Result<(String, String), BrainError>> {
    let line = request.lines().next()?;
    let uri = line.strip_prefix("GET ")?.strip_suffix(" HTTP/1.1")?;
    let (path, query) = uri.split_once('?')?;
    if path != PATH {
        return None;
    }
    let mut params = HashMap::new();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        if params.insert(name, value).is_some() {
            return None;
        }
    }
    if params.get("state")?.as_ref() != state {
        return None;
    }
    if let Some(error) = params.get("error") {
        return Some(Err(if error == "access_denied" {
            BrainError::SignInCancelled
        } else {
            BrainError::SignInFailed
        }));
    }
    let client_id = match (client, params.get("client_id").map(|id| id.as_ref())) {
        (Some(expected), None) => expected,
        (Some(expected), Some(returned)) if returned == expected => expected,
        (None, Some(issued)) if !issued.is_empty() && issued != REGISTRATION_CLIENT => issued,
        _ => return Some(Err(BrainError::SignInFailed)),
    };
    let code = match params.get("code") {
        Some(code) if !code.is_empty() => code.to_string(),
        _ => return Some(Err(BrainError::SignInFailed)),
    };
    Some(Ok((code, client_id.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_callback_requires_state_and_binds_client_registration() {
        let get = |query: &str| format!("GET {PATH}?{query} HTTP/1.1");
        assert_eq!(
            parse(&get("code=c&state=bogus&client_id=issued"), "s", None),
            None
        );
        assert_eq!(
            parse(
                &get("code=c&state=s&state=bogus&client_id=issued"),
                "s",
                None
            ),
            None
        );
        assert_eq!(
            parse(&get("error=access_denied&state=s"), "s", None),
            Some(Err(BrainError::SignInCancelled))
        );
        assert_eq!(
            parse(&get("code=c%2B&state=s&client_id=issued"), "s", None),
            Some(Ok(("c+".into(), "issued".into())))
        );
        assert_eq!(
            parse(&get("code=c&state=s"), "s", Some("issued")),
            Some(Ok(("c".into(), "issued".into())))
        );
        assert_eq!(
            parse(&get("code=c&state=s&client_id=other"), "s", Some("issued")),
            Some(Err(BrainError::SignInFailed))
        );
        assert_eq!(
            parse(
                &get("code=c&state=s&client_id=dynamic_agent_client"),
                "s",
                None
            ),
            Some(Err(BrainError::SignInFailed))
        );
    }
}
