//! Public, anonymous reads only. This module never receives a media path.
#[cfg(windows)]
pub mod winhttp;

use serde_json::{Value, json};
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub const WATCH_HOST: &str = "www.nicovideo.jp";
pub const COMMENT_HOST: &str = "public.nvcomment.nicovideo.jp";
pub const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const MAX_COMMENTS: usize = 12_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoId(String);

impl VideoId {
    pub fn parse(token: &str) -> Option<Self> {
        if !token.is_ascii() || !(3..=12).contains(&token.len()) {
            return None;
        }
        let (prefix, digits) = token.split_at(2);
        if !matches!(prefix.to_ascii_lowercase().as_str(), "sm" | "nm" | "so")
            || digits.starts_with('0')
            || !digits.bytes().all(|b| b.is_ascii_digit())
            || digits.parse::<u32>().is_err()
        {
            return None;
        }
        Some(Self(token.to_ascii_lowercase()))
    }

    /// Only the file stem is supplied. Do not guess between different IDs.
    pub fn detect(stem: &str) -> Result<Self, Failure> {
        let mut ids = stem
            .split(|c: char| !c.is_alphanumeric())
            .filter_map(Self::parse);
        let first = ids.next().ok_or(Failure::NoId)?;
        if ids.any(|other| other != first) {
            Err(Failure::Ambiguous)
        } else {
            Ok(first)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    NoId,
    Ambiguous,
    Network,
    Timeout,
    Denied,
    RateLimit,
    Unavailable,
    Invalid,
    TooLarge,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::NoId => "動画 ID がありません",
            Self::Ambiguous => "動画 ID が複数あります",
            Self::Network => "コメントの通信に失敗しました",
            Self::Timeout => "コメントの通信がタイムアウトしました",
            Self::Denied => "ゲストでは取得できません",
            Self::RateLimit => "コメントの取得回数が制限されています",
            Self::Unavailable => "動画またはコメントを取得できません",
            Self::Invalid => "コメントの応答形式を確認できません",
            Self::TooLarge => "コメントの応答が上限を超えました",
        }
    }
}

#[derive(Clone)]
pub struct Comment {
    pub time_ms: u64,
    pub text: String,
}

pub struct Request<'a> {
    pub host: &'static str,
    pub path: &'a str,
    pub post: Option<&'a [u8]>,
}

pub type Response = Result<(u32, Vec<u8>), Failure>;
pub type Transport = Arc<dyn Fn(Request<'_>) -> Response + Send + Sync>;
pub type Comments = Result<Vec<Comment>, Failure>;

fn check_status(status: u64) -> Result<(), Failure> {
    match status {
        200 => Ok(()),
        401 | 403 | 406 | 451 => Err(Failure::Denied),
        429 => Err(Failure::RateLimit),
        _ => Err(Failure::Unavailable),
    }
}

fn response(result: Response) -> Result<Value, Failure> {
    let (status, bytes) = result?;
    check_status(status.into())?;
    if bytes.len() > MAX_RESPONSE {
        return Err(Failure::TooLarge);
    }
    let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)?;
    check_status(value["meta"]["status"].as_u64().ok_or(Failure::Invalid)?)?;
    value
        .get_mut("data")
        .map(Value::take)
        .ok_or(Failure::Invalid)
}

fn thread_request(data: &Value, id: &VideoId) -> Result<Vec<u8>, Failure> {
    let video = &data["video"];
    let comment = &data["comment"];
    if video["id"] != id.as_str()
        || !data["viewer"].is_null()
        || video["isDeleted"] == true
        || video["isPrivate"] == true
        || video["isPaymentRequired"] == true
        || comment["isAttentionRequired"] == true
        || !data["reasonCode"].is_null()
    {
        return Err(Failure::Denied);
    }
    let nv = &comment["nvComment"];
    // Do not follow a response-supplied URL or forward unrelated watch data.
    if nv["server"] != format!("https://{COMMENT_HOST}") {
        return Err(Failure::Denied);
    }
    let key = nv["threadKey"]
        .as_str()
        .filter(|s| (1..=8192).contains(&s.len()))
        .ok_or(Failure::Denied)?;
    let targets = nv["params"]["targets"]
        .as_array()
        .filter(|t| (1..=16).contains(&t.len()))
        .ok_or(Failure::Invalid)?;
    let mut clean = Vec::with_capacity(targets.len());
    for target in targets {
        let thread = target["id"]
            .as_str()
            .filter(|s| (1..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            .ok_or(Failure::Invalid)?;
        let fork = target["fork"].as_str().ok_or(Failure::Invalid)?;
        if !matches!(fork, "main" | "owner" | "easy") {
            return Err(Failure::Invalid);
        }
        clean.push(json!({"id":thread, "fork":fork}));
    }
    serde_json::to_vec(&json!({
        "params":{"targets":clean, "language":"ja-jp"},
        "threadKey":key, "additionals":{}
    }))
    .map_err(|_| Failure::Invalid)
}

fn parse_threads(data: &Value) -> Comments {
    let threads = data["threads"].as_array().ok_or(Failure::Invalid)?;
    let mut comments = Vec::new();
    for thread in threads {
        for row in thread["comments"].as_array().ok_or(Failure::Invalid)? {
            if row["isDeleted"] == true {
                continue;
            }
            let (Some(time_ms), Some(body)) = (row["vposMs"].as_u64(), row["body"].as_str()) else {
                continue;
            };
            let text: String = body
                .trim()
                .chars()
                .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                .take(128)
                .collect();
            if text.is_empty() {
                continue;
            }
            if comments.len() >= MAX_COMMENTS {
                return Err(Failure::TooLarge);
            }
            comments.push(Comment { time_ms, text });
        }
    }
    comments.sort_by_key(|c| c.time_ms);
    Ok(comments)
}

pub fn fetch(id: &VideoId, send: &Transport, cancelled: &AtomicBool) -> Comments {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    // Per-request correlation only. Never include a filename or persistent identifier.
    let nonce = RandomState::new().hash_one(millis) & 0xff_ffff_ffff;
    let path = format!(
        "/api/watch/v3_guest/{}?actionTrackId={nonce:010x}_{millis}&noSideEffect=true",
        id.as_str()
    );
    let data = response(send(Request {
        host: WATCH_HOST,
        path: &path,
        post: None,
    }))?;
    let post = thread_request(&data, id)?;
    if cancelled.load(Ordering::Acquire) {
        return Err(Failure::Unavailable);
    }
    let data = response(send(Request {
        host: COMMENT_HOST,
        path: "/v1/threads?pc=1",
        post: Some(&post),
    }))?;
    parse_threads(&data)
}

// A new drop replaces the receiver itself. Even two requests for the same ID
// can never deliver an old reply to the active movie.
pub struct Pending {
    receiver: mpsc::Receiver<Comments>,
    cancelled: Arc<AtomicBool>,
}

impl Pending {
    pub fn poll(&self) -> Option<Comments> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Failure::Network)),
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Job {
    id: VideoId,
    reply: mpsc::Sender<Comments>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct Queue {
    latest: Option<Job>,
    closed: bool,
}

#[derive(Default)]
pub struct Loader(Arc<(Mutex<Queue>, Condvar)>);

impl Loader {
    pub fn new(send: Transport) -> std::io::Result<Self> {
        let loader = Self::default();
        // One slow request must not block the next video. Coalesce rapid drops.
        for _ in 0..2 {
            let shared = loader.0.clone();
            let send = send.clone();
            thread::Builder::new().spawn(move || {
                loop {
                    let (lock, ready) = &*shared;
                    let mut queue = lock.lock().unwrap();
                    while !queue.closed && queue.latest.is_none() {
                        queue = ready.wait(queue).unwrap();
                    }
                    if queue.closed {
                        break;
                    }
                    let job = queue.latest.take().unwrap();
                    drop(queue);
                    if !job.cancelled.load(Ordering::Acquire) {
                        let result = fetch(&job.id, &send, &job.cancelled);
                        let _ = job.reply.send(result);
                    }
                }
            })?;
        }
        Ok(loader)
    }

    pub fn start(&self, id: VideoId) -> Pending {
        let (reply, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (lock, ready) = &*self.0;
        lock.lock().unwrap().latest = Some(Job {
            id,
            reply,
            cancelled: cancelled.clone(),
        });
        ready.notify_one();
        Pending {
            receiver,
            cancelled,
        }
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        let (lock, ready) = &*self.0;
        lock.lock().unwrap().closed = true;
        ready.notify_all();
    }
}

#[cfg(test)]
mod tests;
