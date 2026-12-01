use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::http::{Random, Sleeper};
use crate::Client;

/// One request the fake API saw. Header names are lowercase.
#[derive(Debug, Clone)]
pub(crate) struct Recorded {
    pub(crate) method: String,
    pub(crate) uri: String,
    pub(crate) headers: HashMap<String, String>,
    pub(crate) body: Vec<u8>,
}

impl Recorded {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    pub(crate) fn path(&self) -> &str {
        self.uri.split('?').next().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stall {
    None,
    /// Never answer.
    Headers,
    /// Send the headers and part of the body, then go quiet.
    Body,
}

/// One canned response.
#[derive(Debug, Clone)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) stall: Stall,
}

pub(crate) fn ok(body: &str) -> Answer {
    answer(200, body)
}

pub(crate) fn answer(status: u16, body: &str) -> Answer {
    Answer {
        status,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
        stall: Stall::None,
    }
}

/// A fake API answering with the canned responses in order (the last one repeats), recording
/// every request.
pub(crate) struct FakeApi {
    pub(crate) addr: SocketAddr,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl FakeApi {
    pub(crate) fn start(answers: Vec<Answer>) -> FakeApi {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let answers = Arc::new(answers);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let seen = Arc::clone(&seen);
                let answers = Arc::clone(&answers);
                thread::spawn(move || serve(stream, &seen, &answers));
            }
        });
        FakeApi { addr, requests }
    }

    pub(crate) fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("lock").clone()
    }

    pub(crate) fn base_url(&self) -> String {
        format!("http://{}/api/v1", self.addr)
    }
}

fn serve(stream: TcpStream, seen: &Mutex<Vec<Recorded>>, answers: &[Answer]) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let uri = parts.next().unwrap_or_default().to_owned();
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let reply = {
        let mut seen = seen.lock().expect("lock");
        seen.push(Recorded {
            method,
            uri,
            headers,
            body,
        });
        answers[(seen.len() - 1).min(answers.len() - 1)].clone()
    };
    let mut stream = stream;
    match reply.stall {
        Stall::Headers => {
            thread::sleep(Duration::from_secs(3));
            return;
        }
        Stall::Body => {
            let head = format!(
                "HTTP/1.1 {} OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{{\"a\":",
                reply.status
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();
            thread::sleep(Duration::from_secs(3));
            return;
        }
        Stall::None => {}
    }
    let mut head = format!(
        "HTTP/1.1 {} OK\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&reply.body);
    let _ = stream.flush();
}

/// A client pointed at the fake with the API prefix; sleeps are recorded, the jitter is 0.5.
pub(crate) fn test_client(
    api: &FakeApi,
    configure: impl FnOnce(crate::ClientBuilder) -> crate::ClientBuilder,
) -> (Client, Arc<Mutex<Vec<Duration>>>) {
    let sleeps = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&sleeps);
    let sleep: Sleeper = Arc::new(move |wait| {
        record.lock().expect("lock").push(wait);
        Box::pin(async {})
    });
    let random: Random = Arc::new(|| 0.5);
    let builder = Client::builder("rk_test")
        .base_url(api.base_url())
        .hooks(sleep, random);
    (configure(builder).build().expect("client"), sleeps)
}

pub(crate) fn read_json(file: &str) -> Value {
    let path = format!("{}/testdata/{file}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).expect("json")
}
