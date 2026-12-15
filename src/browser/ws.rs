use std::{
    collections::hash_map::RandomState,
    hash::BuildHasher,
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const MAX_HEADERS: usize = 32 * 1024;
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(super) fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(super) fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

pub(super) fn deadline(timeout: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(timeout)
        .unwrap_or_else(|| now + Duration::from_secs(u32::MAX.into()))
}

fn remaining(until: Instant) -> io::Result<Duration> {
    let duration = until.saturating_duration_since(Instant::now());
    if duration.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(duration)
    }
}

struct Endpoint<'a> {
    authority: &'a str,
    address: SocketAddr,
    path: &'a str,
}

impl<'a> Endpoint<'a> {
    fn parse(url: &'a str, scheme: &str) -> io::Result<Self> {
        let rest = url.strip_prefix(scheme).ok_or_else(invalid)?;
        let (authority, path) = rest.find('/').map_or((rest, "/"), |i| rest.split_at(i));
        let (host, port) = authority.rsplit_once(':').ok_or_else(invalid)?;
        let ip: IpAddr = if host == "localhost" {
            Ipv4Addr::LOCALHOST.into()
        } else {
            host.strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(host)
                .parse()
                .map_err(|_| invalid())?
        };
        if !ip.is_loopback() || !path.bytes().all(|b| b.is_ascii_graphic() && b != b'#') {
            return Err(invalid());
        }
        Ok(Self {
            authority,
            address: SocketAddr::new(ip, port.parse().map_err(|_| invalid())?),
            path,
        })
    }

    fn connect(&self, until: Instant) -> io::Result<Wire> {
        let stream = TcpStream::connect_timeout(&self.address, remaining(until)?)?;
        stream.set_nodelay(true)?;
        Ok(Wire {
            stream,
            bytes: Vec::new(),
            cursor: 0,
        })
    }
}

struct Wire {
    stream: TcpStream,
    bytes: Vec<u8>,
    cursor: usize,
}

impl Wire {
    fn unread(&self) -> &[u8] {
        &self.bytes[self.cursor..]
    }

    fn read_more(&mut self, until: Instant) -> io::Result<()> {
        if self.cursor != 0 {
            self.bytes.drain(..self.cursor);
            self.cursor = 0;
        }
        let mut bytes = [0; 8192];
        loop {
            self.stream.set_read_timeout(Some(remaining(until)?))?;
            match self.stream.read(&mut bytes) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    self.bytes.extend_from_slice(&bytes[..n]);
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn fill(&mut self, len: usize, until: Instant) -> io::Result<()> {
        while self.unread().len() < len {
            self.read_more(until)?;
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8], until: Instant) -> io::Result<()> {
        let mut bytes = bytes;
        while !bytes.is_empty() {
            self.stream.set_write_timeout(Some(remaining(until)?))?;
            match self.stream.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => bytes = &bytes[n..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn line_section(
        &mut self,
        delimiter: &[u8],
        limit: usize,
        until: Instant,
    ) -> io::Result<String> {
        let mut checked = 0;
        loop {
            let unread = self.unread();
            if let Some(index) = unread[checked..]
                .windows(delimiter.len())
                .position(|window| window == delimiter)
            {
                let end = checked + index;
                if end > limit {
                    return Err(invalid());
                }
                let section = String::from_utf8(unread[..end].to_vec()).map_err(|_| invalid())?;
                self.cursor += end + delimiter.len();
                return Ok(section);
            }
            if unread.len() >= limit + delimiter.len() {
                return Err(invalid());
            }
            checked = unread.len().saturating_sub(delimiter.len() - 1);
            self.read_more(until)?;
        }
    }
}

struct Headers {
    status: u16,
    fields: Vec<(String, String)>,
}

impl Headers {
    fn read(wire: &mut Wire, until: Instant) -> io::Result<Self> {
        let head = wire.line_section(b"\r\n\r\n", MAX_HEADERS, until)?;
        let mut lines = head.split("\r\n");
        let mut status_line = lines.next().ok_or_else(invalid)?.split_whitespace();
        if !matches!(status_line.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
            return Err(invalid());
        }
        let status = status_line
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        let fields = lines
            .map(|line| {
                let (name, value) = line.split_once(':').ok_or_else(invalid)?;
                Ok((name.to_ascii_lowercase(), value.trim().to_owned()))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self { status, fields })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn has_token(&self, name: &str, token: &str) -> bool {
        self.get(name).is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    }
}

pub(super) fn http(endpoint: &str, method: &str, path: &str, until: Instant) -> io::Result<String> {
    let url = Endpoint::parse(endpoint, "http://")?;
    if url.path != "/" {
        return Err(invalid());
    }
    let mut wire = url.connect(until)?;
    wire.write(format!("{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n", url.authority).as_bytes(), until)?;
    let headers = Headers::read(&mut wire, until)?;
    if !(200..300).contains(&headers.status) {
        return Err(invalid());
    }
    let bytes = if headers.has_token("transfer-encoding", "chunked") {
        let mut body = Vec::new();
        loop {
            let line = wire.line_section(b"\r\n", MAX_HEADERS, until)?;
            let length = usize::from_str_radix(line.split(';').next().ok_or_else(invalid)?, 16)
                .map_err(|_| invalid())?;
            if length == 0 {
                break;
            }
            if length > MAX_MESSAGE - body.len() {
                return Err(invalid());
            }
            wire.fill(length + 2, until)?;
            let bytes = wire.unread();
            if &bytes[length..length + 2] != b"\r\n" {
                return Err(invalid());
            }
            body.extend_from_slice(&bytes[..length]);
            wire.cursor += length + 2;
        }
        body
    } else if let Some(length) = headers.get("content-length") {
        let length = length.parse::<usize>().map_err(|_| invalid())?;
        if length > MAX_MESSAGE {
            return Err(invalid());
        }
        wire.fill(length, until)?;
        wire.unread()[..length].to_vec()
    } else {
        loop {
            if wire.unread().len() > MAX_MESSAGE {
                return Err(invalid());
            }
            match wire.read_more(until) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(error) => return Err(error),
            }
        }
        wire.unread().to_vec()
    };
    String::from_utf8(bytes).map_err(|_| invalid())
}

pub(super) struct WebSocket {
    wire: Wire,
    random: RandomState,
    nonce: u64,
    partial: Option<Vec<u8>>,
}

impl WebSocket {
    pub fn connect(url: &str, until: Instant) -> io::Result<Self> {
        let endpoint = Endpoint::parse(url, "ws://")?;
        let mut wire = endpoint.connect(until)?;
        let random = RandomState::new();
        let mut nonce = [0; 16];
        nonce[..8].copy_from_slice(&random.hash_one(0_u64).to_be_bytes());
        nonce[8..].copy_from_slice(&random.hash_one(1_u64).to_be_bytes());
        let key = base64(&nonce);
        wire.write(format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n",
            endpoint.path, endpoint.authority,
        ).as_bytes(), until)?;
        let headers = Headers::read(&mut wire, until)?;
        let accept = base64(&sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        if headers.status != 101
            || !headers.has_token("upgrade", "websocket")
            || !headers.has_token("connection", "upgrade")
            || headers.get("sec-websocket-accept") != Some(accept.as_str())
            || headers.get("sec-websocket-extensions").is_some()
            || headers.get("sec-websocket-protocol").is_some()
        {
            return Err(invalid());
        }
        Ok(Self {
            wire,
            random,
            nonce: 2,
            partial: None,
        })
    }

    fn send(&mut self, opcode: u8, payload: &[u8], until: Instant) -> io::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        match payload.len() {
            0..=125 => frame.push(0x80 | payload.len() as u8),
            126..=65535 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        let mask = self.random.hash_one(self.nonce).to_le_bytes();
        self.nonce = self.nonce.wrapping_add(1);
        frame.extend_from_slice(&mask[..4]);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );
        self.wire.write(&frame, until)
    }

    pub fn send_text(&mut self, text: &str, until: Instant) -> io::Result<()> {
        self.send(1, text.as_bytes(), until)
    }

    pub fn read_text(&mut self, until: Instant) -> io::Result<String> {
        loop {
            remaining(until)?;
            self.wire.fill(2, until)?;
            let first = self.wire.unread()[0];
            let second = self.wire.unread()[1];
            let fin = first & 0x80 != 0;
            let opcode = first & 0xf;
            if first & 0x70 != 0 || second & 0x80 != 0 || (opcode >= 8 && (!fin || second > 125)) {
                return Err(invalid());
            }
            let (head, length) = match second {
                126 => {
                    self.wire.fill(4, until)?;
                    (
                        4,
                        u16::from_be_bytes(self.wire.unread()[2..4].try_into().unwrap()) as u64,
                    )
                }
                127 => {
                    self.wire.fill(10, until)?;
                    (
                        10,
                        u64::from_be_bytes(self.wire.unread()[2..10].try_into().unwrap()),
                    )
                }
                n => (2, u64::from(n)),
            };
            if length > MAX_MESSAGE as u64
                || (second == 126 && length < 126)
                || (second == 127 && length < 65536)
            {
                return Err(invalid());
            }
            let end = head + length as usize;
            self.wire.fill(end, until)?;
            let payload = &self.wire.bytes[self.wire.cursor + head..self.wire.cursor + end];
            self.wire.cursor += end;
            let message = match opcode {
                0 => {
                    let partial = self.partial.as_mut().ok_or_else(invalid)?;
                    if payload.len() > MAX_MESSAGE - partial.len() {
                        return Err(invalid());
                    }
                    partial.extend_from_slice(payload);
                    if fin { self.partial.take() } else { None }
                }
                1 if self.partial.is_none() => {
                    if fin {
                        Some(payload.to_vec())
                    } else {
                        self.partial = Some(payload.to_vec());
                        None
                    }
                }
                8 if payload.len() != 1 => {
                    let payload = payload.to_vec();
                    let _ = self.send(8, &payload, until);
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                9 => {
                    let payload = payload.to_vec();
                    self.send(10, &payload, until)
                        .map_err(|error| io::Error::new(io::ErrorKind::ConnectionAborted, error))?;
                    None
                }
                10 => None,
                _ => return Err(invalid()),
            };
            if let Some(bytes) = message {
                return String::from_utf8(bytes).map_err(|_| invalid());
            }
        }
    }
}

fn base64(bytes: &[u8]) -> String {
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        encoded.push(ALPHABET[(a >> 2) as usize] as char);
        encoded.push(ALPHABET[((a & 3) << 4 | b >> 4) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[((b & 15) << 2 | c >> 6) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

pub(super) fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn digit(byte: u8) -> Option<u8> {
        Some(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        })
    }
    let (chunks, rest) = input.as_bytes().as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let mut output = Vec::with_capacity(chunks.len() * 3);
    for (index, &[a, b, c, d]) in chunks.iter().enumerate() {
        let (a, b) = (digit(a)?, digit(b)?);
        output.push(a << 2 | b >> 4);
        match (c, d) {
            (b'=', b'=') if index + 1 == chunks.len() && b & 15 == 0 => {}
            (c, b'=') if index + 1 == chunks.len() => {
                let c = digit(c)?;
                if c & 3 != 0 {
                    return None;
                }
                output.push(b << 4 | c >> 2);
            }
            (c, d) => {
                let (c, d) = (digit(c)?, digit(d)?);
                output.extend([b << 4 | c >> 2, c << 6 | d]);
            }
        }
    }
    Some(output)
}

fn sha1(bytes: &[u8]) -> [u8; 20] {
    let mut padded = bytes.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&(bytes.len() as u64 * 8).to_be_bytes());
    let mut state = [
        0x67452301_u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 80];
        for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (i, word) in words.into_iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            [a, b, c, d, e] = [next, a, b.rotate_left(30), c, d];
        }
        for (sum, value) in state.iter_mut().zip([a, b, c, d, e]) {
            *sum = sum.wrapping_add(value);
        }
    }
    let mut digest = [0; 20];
    for (bytes, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        bytes.copy_from_slice(&word.to_be_bytes());
    }
    digest
}
