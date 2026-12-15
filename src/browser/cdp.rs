use super::{
    json::JsonValue as Json,
    ws::{WebSocket, http, invalid, timed_out},
};
use std::{collections::VecDeque, io, time::Instant};

pub(super) struct Session {
    socket: WebSocket,
    next_id: u64,
    events: VecDeque<Json>,
}

pub(super) enum CommandError {
    Transport(io::Error),
    Rejected(Json),
}

impl Session {
    pub fn connect(endpoint: &str, until: Instant) -> io::Result<Self> {
        let list = http(endpoint, "GET", "/json/list", until)?;
        let targets = Json::parse(&list).ok_or_else(invalid)?;
        let url = targets
            .array()
            .ok_or_else(invalid)?
            .iter()
            .find_map(|target| {
                (target.get("type")?.str()? == "page")
                    .then(|| target.get("webSocketDebuggerUrl")?.str())
                    .flatten()
            });
        let new_target;
        let url = match url {
            Some(url) => url,
            None => {
                let data = http(endpoint, "PUT", "/json/new?about:blank", until)?;
                new_target = Json::parse(&data).ok_or_else(invalid)?;
                new_target
                    .get("webSocketDebuggerUrl")
                    .and_then(Json::str)
                    .ok_or_else(invalid)?
            }
        };
        Ok(Self {
            socket: WebSocket::connect(url, until)?,
            next_id: 0,
            events: VecDeque::new(),
        })
    }

    pub fn send(
        &mut self,
        method: &str,
        params: Json,
        until: Instant,
    ) -> Result<Json, CommandError> {
        self.next_id += 1;
        let id = self.next_id;
        let message = Json::object([
            ("id", Json::Number(id.to_string())),
            ("method", method.into()),
            ("params", params),
        ]);
        self.socket
            .send_text(&message.encode(), until)
            .map_err(CommandError::Transport)?;
        loop {
            let mut message = self.read(until).map_err(CommandError::Transport)?;
            if message.get("method").and_then(Json::str).is_some() {
                if self.events.len() >= 16_384 {
                    return Err(CommandError::Transport(io::Error::other(
                        "CDP event buffer is full",
                    )));
                }
                self.events.push_back(message);
            } else if message.get("id").and_then(Json::u64) == Some(id)
                && let Json::Object(ref mut fields) = message
            {
                return if let Some(error) = fields.remove("error") {
                    Err(CommandError::Rejected(error))
                } else {
                    fields.remove("result").ok_or_else(|| {
                        CommandError::Transport(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "CDP response has neither result nor error",
                        ))
                    })
                };
            }
        }
    }

    pub fn take_event(&mut self) -> Option<Json> {
        self.events.pop_front()
    }

    pub fn poll_event(&mut self, until: Instant) -> io::Result<Option<Json>> {
        if let Some(event) = self.take_event() {
            return Ok(Some(event));
        }
        loop {
            match self.read(until) {
                Ok(message) if message.get("method").and_then(Json::str).is_some() => {
                    return Ok(Some(message));
                }
                Ok(_) => {}
                Err(error) if timed_out(&error) => return Ok(None),
                Err(error) => return Err(error),
            }
        }
    }

    fn read(&mut self, until: Instant) -> io::Result<Json> {
        Json::parse(&self.socket.read_text(until)?).ok_or_else(invalid)
    }
}
