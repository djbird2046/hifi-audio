use super::*;
use std::{
    io::{BufRead, BufReader},
    os::unix::net::UnixListener,
    thread,
};

fn receive(server: &UnixListener, expected: &str, body: &str) -> Vec<u8> {
    let (conn, _) = server.accept().unwrap();
    let mut reader = BufReader::new(conn);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, format!("{expected} HTTP/1.1\r\n"));
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            length = Some(n.trim().parse::<usize>().unwrap())
        }
    }
    let mut payload = vec![0; length.unwrap()];
    reader.read_exact(&mut payload).unwrap();
    write!(
        reader.get_mut(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
        body.len()
    )
    .unwrap();
    payload
}
fn format() -> PcmFormat {
    PcmFormat {
        sample_rate: 96000,
        channel_mask: 3,
        sample_format: SampleFormat::S24Le,
    }
}
#[test]
fn broker_sends_packed_pcm_then_drains_at_eof() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("test.sock");
    let server = UnixListener::bind(&socket).unwrap();
    let worker = thread::spawn(move || {
        let msg = receive(
            &server,
            "POST /v1/sessions",
            r#"{"sessionId":"pcm-1","mode":"exclusive","bitPerfect":null}"#,
        );
        let parameters: Value = serde_json::from_slice(&msg).unwrap();
        assert_eq!(
            parameters,
            json!({"mode":"exclusive","device":"hw:2,0","format":"s24_3le",
            "sampleRate":96000,"channels":2,"channelMap":"FL,FR"})
        );
        let pcm = receive(&server, "POST /v1/sessions/pcm-1/pcm", "{}");
        assert_eq!(pcm, [0, 0, 128, 255, 255, 127]);
        receive(&server, "DELETE /v1/sessions/pcm-1?drain=true", "{}");
    });
    let mut out = connect(socket, format(), "hw:2,0", Mode::BitPerfect).unwrap();
    assert_eq!(out.route, Route::Exclusive);
    assert_eq!(out.sink.write(&[0, 0, 128, 255, 255, 127]).unwrap(), 1);
    assert!(out.sink.drained().unwrap());
    drop(out);
    worker.join().unwrap();
}
#[test]
fn broker_closes_an_unexpected_shared_session_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("test.sock");
    let server = UnixListener::bind(&socket).unwrap();
    let worker = thread::spawn(move || {
        receive(
            &server,
            "POST /v1/sessions",
            r#"{"sessionId":"abc","mode":"shared"}"#,
        );
        receive(&server, "DELETE /v1/sessions/abc", "{}");
    });
    assert!(matches!(
        connect(socket, format(), "hw:0", Mode::BitPerfect),
        Err(Error::Output(_))
    ));
    worker.join().unwrap();
}

#[test]
fn malformed_broker_frames_are_errors() {
    for data in [
        &b"abc"[..],
        b"6\r\nshort",
        b"3\r\nbad",
        b"ffffffffffffffff\r\n",
    ] {
        assert!(unchunk(data).is_err());
    }
}
