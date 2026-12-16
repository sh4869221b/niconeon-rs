use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

fn sample_watch(id: &str) -> Value {
    json!({
        "video": { "id":id },
        "viewer":null,
        "comment":{"nvComment":{
            "server":"https://public.nvcomment.nicovideo.jp",
            "params":{"targets":[{"id":"123","fork":"main","unused":false}]},
            "threadKey":"synthetic"
        }},
        "ignored":"local"
    })
}

fn ok(data: Value) -> Response {
    Ok((
        200,
        json!({"meta":{"status":200}, "data":data})
            .to_string()
            .into_bytes(),
    ))
}

fn load(send: Transport) -> Comments {
    fetch(
        &VideoId::parse("sm9").unwrap(),
        &send,
        &AtomicBool::new(false),
    )
}

#[test]
fn matches_only_complete_positive_ids() {
    for (stem, id) in [
        ("sm9", "sm9"),
        ("作品名 [SO12]", "so12"),
        ("下書き_nm42_1080p", "nm42"),
        ("[sm123].sm123", "sm123"),
        ("（sm999）", "sm999"),
    ] {
        assert_eq!(VideoId::detect(stem).unwrap().as_str(), id);
    }
    for invalid in [
        "sm",
        "sm0",
        "sm001",
        "aSM2",
        "som3",
        "nm３",
        "sm4b",
        "smo4",
        "sm-9",
        "sm4294967296",
        "sm４3",
        "sm5Ａ",
        "作品sm9",
        "xyz",
        "sm+9",
        "so222222222222222222222",
    ] {
        assert_eq!(VideoId::detect(invalid), Err(Failure::NoId));
    }
    assert_eq!(VideoId::detect("sm9_so10"), Err(Failure::Ambiguous));
}

#[test]
fn follows_the_guest_contract_without_forwarding_extra_fields() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let rows = load(Arc::new(move |req| {
        let index = count.fetch_add(1, Ordering::Relaxed);
        match index {
            0 => {
                assert_eq!(req.host, WATCH_HOST);
                assert!(
                    req.path
                        .starts_with("/api/watch/v3_guest/sm9?actionTrackId=")
                );
                let track = req
                    .path
                    .split_once('=')
                    .unwrap()
                    .1
                    .strip_suffix("&noSideEffect=true")
                    .unwrap();
                let (nonce, millis) = track.split_once('_').unwrap();
                assert!(nonce.len() == 10 && nonce.bytes().all(|b| b.is_ascii_alphanumeric()));
                assert!(millis.len() == 13 && millis.bytes().all(|b| b.is_ascii_digit()));
                assert!(req.post.is_none());
                ok(sample_watch("sm9"))
            }
            1 => {
                assert_eq!(req.host, COMMENT_HOST);
                assert_eq!(req.path, "/v1/threads?pc=1");
                let payload: Value = serde_json::from_slice(req.post.unwrap()).unwrap();
                assert!(
                    payload
                        == json!({"threadKey":"synthetic","additionals":{},
                    "params":{"targets":[{"id":"123","fork":"main"}],"language":"ja-jp"}})
                );
                ok(json!({"threads":[{"comments":[
                    {"vposMs": 12345, "body":"B"},
                    {"vposMs": -1, "body":"skip"},
                    {"vposMs": 100, "body":"  "},
                    {"vposMs": 1, "body":"skip","isDeleted":true},
                    {"vposMs": 4},
                    {"vposMs": 9, "body":"x".repeat(200)}
                ]},{"comments":[{"vposMs":5,"body":"A\n"}]}]}))
            }
            _ => panic!("unexpected extra request"),
        }
    }))
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(rows.len(), 3);
    assert!(rows[0].time_ms == 5 && rows[0].text == "A");
    assert_eq!(rows[1].text.len(), 128);
    assert_eq!(rows[2].time_ms, 12345);
}

#[test]
fn refuses_restricted_misrouted_or_changed_watch_payloads() {
    for case in 0..9 {
        let mut watch = sample_watch("sm9");
        match case {
            0 => watch["video"]["id"] = json!("so9"),
            1 => watch["viewer"] = json!({}),
            2 => watch["video"]["isDeleted"] = json!(true),
            3 => watch["comment"]["nvComment"]["threadKey"] = json!(""),
            4 => {
                watch["comment"]["nvComment"]["server"] =
                    json!("https://public.nvcomment.nicovideo.jp.invalid")
            }
            5 => watch["comment"]["nvComment"]["params"]["targets"] = json!([]),
            6 => watch["video"]["isPaymentRequired"] = json!(true),
            7 => watch["reasonCode"] = json!("forbidden"),
            _ => watch["comment"]["isAttentionRequired"] = json!(true),
        }
        let result = load(Arc::new(move |req| {
            assert!(req.post.is_none());
            ok(watch.clone())
        }));
        assert!(matches!(result, Err(Failure::Denied | Failure::Invalid)));
    }
}

#[test]
fn failures_and_empty_results_have_distinct_outcomes() {
    for (status, failure) in [
        (403, Failure::Denied),
        (406, Failure::Denied),
        (429, Failure::RateLimit),
        (302, Failure::Unavailable),
        (500, Failure::Unavailable),
    ] {
        assert_eq!(response(Ok((status, vec![]))).err(), Some(failure));
        assert!(!failure.message().is_empty());
    }
    assert_eq!(
        response(Ok((200, br#"{"meta":{"status":403}}"#.to_vec()))).err(),
        Some(Failure::Denied)
    );
    assert_eq!(
        response(Ok((200, vec![0; MAX_RESPONSE + 1]))).err(),
        Some(Failure::TooLarge)
    );
    assert_eq!(
        response(Ok((200, b"wrong format".to_vec()))).err(),
        Some(Failure::Invalid)
    );
    assert_eq!(
        load(Arc::new(|_| Err(Failure::Timeout))).err(),
        Some(Failure::Timeout)
    );
    assert!(parse_threads(&json!({"threads":[]})).unwrap().is_empty());
    assert_eq!(parse_threads(&json!({})).err(), Some(Failure::Invalid));
}

#[test]
fn old_reply_is_isolated_even_for_the_same_id() {
    let (started, entered) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let blocked = Mutex::new(blocked);
    let calls = AtomicUsize::new(0);
    let loader = Loader::new(Arc::new(move |req| {
        if req.post.is_none() {
            return ok(sample_watch("sm9"));
        }
        if calls.fetch_add(1, Ordering::Relaxed) == 0 {
            started.send(()).unwrap();
            blocked
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            Err(Failure::Denied)
        } else {
            ok(json!({"threads":[]}))
        }
    }))
    .unwrap();
    let id = VideoId::parse("sm9").unwrap();
    let old = loader.start(id.clone());
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let current = loader.start(id);
    assert!(
        current
            .receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
            .is_empty()
    );
    release.send(()).unwrap();
    assert_eq!(
        old.receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .err(),
        Some(Failure::Denied)
    );
    assert!(matches!(current.poll(), Some(Err(Failure::Network))));
}
