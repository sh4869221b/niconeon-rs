//! Exercise the real WinHTTP request and response handling against a local
//! synthetic service. The release build has no override for guest endpoints.
use super::*;
use crate::comments::{COMMENT_HOST, Transport, VideoId, WATCH_HOST, fetch};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, atomic::AtomicBool},
    thread,
};

fn receive(stream: &mut TcpStream) -> (String, Vec<u8>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).unwrap() > 0 && headers.len() < 16_384);
    }
    let headers = headers.to_ascii_lowercase();
    let length = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length:"))
        .map(|s| s.trim().parse::<usize>().unwrap())
        .unwrap_or_default();
    assert!(length < 16_384);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (headers, body)
}

fn respond(stream: &mut TcpStream, data: Value) {
    let payload = json!({"meta":{"status":200}, "data":data}).to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\nSet-Cookie: test=fixture\r\n\r\n{}", payload.len(), payload).unwrap();
}

#[test]
fn winhttp_sends_anonymous_get_and_post_and_decodes_utf8() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for index in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            let (header, body) = receive(&mut socket);
            assert_eq!(
                header
                    .lines()
                    .filter(|s| s.starts_with("accept:"))
                    .collect::<Vec<_>>(),
                ["accept: */*"]
            );
            assert!(header.contains("\r\nx-frontend-id: 6\r\n"));
            assert!(header.contains("\r\nx-frontend-version: 0\r\n"));
            assert!(!header.contains("\r\ncookie:") && !header.contains("authorization:"));
            if index == 0 {
                assert!(header.starts_with("get /api/watch/v3_guest/sm9?actiontrackid="));
                assert!(header.contains("&nosideeffect=true "));
                assert!(body.is_empty());
                respond(
                    &mut socket,
                    json!({
                        "viewer":null, "video":{"id":"sm9"},
                        "comment":{"nvComment":{
                            "server":"https://public.nvcomment.nicovideo.jp",
                            "threadKey":"synthetic",
                            "params":{"targets":[{"id":"456","fork":"main"}]}
                        }}
                    }),
                );
            } else {
                assert!(header.starts_with("post /v1/threads?pc=1 "));
                assert!(header.contains("content-type: text/plain;charset=utf-8"));
                let post: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(post["params"]["language"], "ja-jp");
                assert_eq!(post["params"]["targets"][0]["id"], "456");
                assert_eq!(post["threadKey"], "synthetic");
                respond(
                    &mut socket,
                    json!({"threads":[{"comments":[
                        {"body":"テスト","vposMs":1250}
                    ]}]}),
                );
            }
        }
    });
    let transport: Transport = Arc::new(move |request| {
        assert_eq!(
            request.host,
            if request.post.is_some() {
                COMMENT_HOST
            } else {
                WATCH_HOST
            }
        );
        exchange(request, Endpoint::Loopback(port))
    });
    let rows = fetch(
        &VideoId::parse("sm9").unwrap(),
        &transport,
        &AtomicBool::new(false),
    )
    .unwrap();
    server.join().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].time_ms, 1250);
    assert_eq!(rows[0].text, "テスト");
}

#[test]
fn winhttp_stops_before_a_redirect() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let _ = receive(&mut socket);
        socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    let response = exchange(
        Request {
            host: WATCH_HOST,
            path: "/before",
            post: None,
        },
        Endpoint::Loopback(port),
    )
    .unwrap();
    server.join().unwrap();
    assert_eq!(response, (302, Vec::new()));
}
