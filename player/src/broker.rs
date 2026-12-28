//! Optional AgentOS playback over the per-application Unix HTTP socket.
//! No hardware device node, host mixer socket or HTTP listener is needed here.
use super::output::{Opened, Sink};
use crate::{Backend, Error, Mode, PcmFormat, Result, Route, SampleFormat};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid audio broker response")
}

fn unchunk(mut data: &[u8]) -> io::Result<Vec<u8>> {
    let mut body = vec![];
    loop {
        let httparse::Status::Complete((start, len)) =
            httparse::parse_chunk_size(data).map_err(|_| invalid())?
        else {
            return Err(invalid());
        };
        data = &data[start..];
        if len == 0 {
            return Ok(body);
        }
        let len = usize::try_from(len).map_err(|_| invalid())?;
        body.extend_from_slice(data.get(..len).ok_or_else(invalid)?);
        data = data[len..].strip_prefix(b"\r\n").ok_or_else(invalid)?;
    }
}

fn request(socket: &Path, method: &str, path: &str, body: &[u8]) -> io::Result<Value> {
    let mut conn = UnixStream::connect(socket)?;
    let timeout = Some(Duration::from_secs(3));
    conn.set_read_timeout(timeout)?;
    conn.set_write_timeout(timeout)?;
    let kind = if path.ends_with("/pcm") {
        "application/octet-stream"
    } else {
        "application/json"
    };
    write!(
        conn,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    conn.write_all(body)?;
    let mut wire = Vec::new();
    const MAX: usize = 256 * 1024;
    conn.take(MAX as u64 + 1).read_to_end(&mut wire)?;
    if wire.len() > MAX {
        return Err(invalid());
    }
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(offset) = response.parse(&wire).map_err(|_| invalid())? else {
        return Err(invalid());
    };
    let code = response.code.ok_or_else(invalid)?;
    let mut payload = &wire[offset..];
    let plain;
    if response.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding") && h.value.eq_ignore_ascii_case(b"chunked")
    }) {
        plain = unchunk(payload)?;
        payload = &plain;
    } else if let Some(length) = response
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("content-length"))
    {
        if std::str::from_utf8(length.value)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            != Some(payload.len())
        {
            return Err(invalid());
        }
    }
    let data = if payload.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(payload).map_err(|_| invalid())?
    };
    if !(200..300).contains(&code) {
        let msg = data["message"].as_str().unwrap_or("request rejected");
        return Err(io::Error::other(format!("audio broker HTTP {code}: {msg}")));
    }
    Ok(data)
}

struct Session {
    socket: PathBuf,
    path: String,
    stride: usize,
    rate: u32,
    start: Option<Instant>,
    submitted: u64,
    closed: bool,
}

pub(super) fn open(fmt: PcmFormat, device: &str, mode: Mode) -> Result<Opened> {
    let sock = std::env::var_os("AGENTOS_AUDIO_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/agentos-audio.sock".into());
    connect(sock, fmt, device, mode)
}

fn connect(socket: PathBuf, fmt: PcmFormat, device: &str, mode: Mode) -> Result<Opened> {
    let direct = mode != Mode::Standard;
    if direct && !device.starts_with("hw:") {
        return Err(Error::Unavailable(
            "broker direct output needs broker:hw:CARD,DEV".into(),
        ));
    }
    if !direct && !matches!(device, "" | "default") {
        return Err(Error::Unavailable(
            "select broker:default for shared output".into(),
        ));
    }
    let encoding = match fmt.sample_format {
        SampleFormat::U8 => "u8",
        SampleFormat::S16Le => "s16le",
        SampleFormat::S24Le => "s24_3le",
        SampleFormat::S32Le => "s32le",
        SampleFormat::F32Le => "f32le",
        SampleFormat::F64Le => "f64le",
    };
    let layout = if fmt.channel_mask == 4 {
        "MONO".into()
    } else {
        if fmt.channel_mask >> 11 != 0 {
            return Err(Error::Unavailable("unknown speaker map".into()));
        }
        [
            "FL", "FR", "FC", "LFE", "RL", "RR", "FLC", "FRC", "RC", "SL", "SR",
        ]
        .iter()
        .enumerate()
        .filter_map(|(i, name)| (fmt.channel_mask & (1 << i) != 0).then_some(*name))
        .collect::<Vec<_>>()
        .join(",")
    };
    let route = if direct { "exclusive" } else { "shared" };
    let device = if direct { device } else { "default" };
    let settings = json!({"mode":route, "device":device, "format":encoding,
        "sampleRate":fmt.sample_rate, "channels":fmt.channels(), "channelMap":layout});
    let reply = request(
        &socket,
        "POST",
        "/v1/sessions",
        settings.to_string().as_bytes(),
    )
    .map_err(|e| Error::Unavailable(e.to_string()))?;
    let session = reply["sessionId"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or_else(|| Error::Output("invalid audio broker session ID".into()))?;
    let session = Session {
        socket,
        path: format!("/v1/sessions/{session}"),
        stride: fmt.frame_bytes(),
        rate: fmt.sample_rate,
        start: None,
        submitted: 0,
        closed: false,
    };
    for field in [
        "mode",
        "format",
        "sampleRate",
        "channels",
        "channelMap",
        "device",
    ] {
        if !reply[field].is_null() && reply[field] != settings[field] {
            return Err(Error::Output(format!("broker changed requested {field}")));
        }
    }
    if direct && reply["mode"] != "exclusive" {
        return Err(Error::Output(
            "broker did not acknowledge exclusive mode".into(),
        ));
    }
    if direct && reply["bitPerfect"] == false {
        return Err(Error::Output(
            "broker reports a processed output path".into(),
        ));
    }
    Ok(Opened {
        sink: Box::new(session),
        backend: Backend::Broker,
        route: if direct {
            Route::Exclusive
        } else {
            Route::Shared
        },
        device_rate: direct.then_some(fmt.sample_rate),
    })
}

impl Sink for Session {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        // Bound how far we can get ahead of the host clock. Session creation,
        // not the first decoded packet, grants access to the broker.
        if self.queued()? >= u64::from(self.rate) / 10 {
            return Ok(0);
        }
        let n = data.len() / self.stride;
        self.start.get_or_insert_with(Instant::now);
        request(&self.socket, "POST", &format!("{}/pcm", self.path), data)
            .map_err(|e| Error::Output(e.to_string()))?;
        self.submitted += n as u64;
        Ok(n)
    }

    fn queued(&mut self) -> Result<u64> {
        let elapsed = self.start.map_or(0., |t| t.elapsed().as_secs_f64());
        Ok(self
            .submitted
            .saturating_sub((elapsed * f64::from(self.rate)) as u64))
    }

    fn drained(&mut self) -> Result<bool> {
        request(
            &self.socket,
            "DELETE",
            &format!("{}?drain=true", self.path),
            &[],
        )
        .map_err(|e| Error::Output(e.to_string()))?;
        self.closed = true;
        Ok(true)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.closed {
            let _ = request(&self.socket, "DELETE", &self.path, &[]);
        }
    }
}

#[cfg(test)]
mod tests;
