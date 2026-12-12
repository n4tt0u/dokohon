use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dokohon::gemini::{GeminiTranslator, Translator};

const PART1: &str = "これは";
const PART2: &str = "テストです。";

fn read_request(stream: &TcpStream) -> std::io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before headers ended",
            ));
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    String::from_utf8(body).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[test]
fn translate_stream_reads_sse_from_mock_server() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    let recorded: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let recorded_server = Arc::clone(&recorded);

    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("set read timeout");
        let body = read_request(&stream).expect("read request");
        *recorded_server.lock().unwrap() = Some(body);

        let sse = format!(
            "data: {}\n\ndata: {}\n\n",
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":PART1}],"role":"model"}}]}),
            serde_json::json!({"candidates":[{"content":{"parts":[{"text":PART2}],"role":"model"}}]}),
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse.len(),
            sse
        );
        let mut stream = stream;
        stream
            .write_all(response.as_bytes())
            .expect("write response");
        stream.flush().expect("flush response");
    });

    let mut translator = GeminiTranslator::new("test-key".to_string(), "gemini-test".to_string());
    translator.base_url = format!("http://127.0.0.1:{}", port);

    let mut calls = 0usize;
    let mut received = String::new();
    let result = translator.translate_stream("Hello world", &mut |chunk| {
        calls += 1;
        received.push_str(chunk);
    });

    server.join().expect("server thread panicked");

    let full = result.expect("translate_stream should succeed");
    assert_eq!(full, format!("{}{}", PART1, PART2));
    assert!(calls >= 1, "on_chunk should be called at least once");
    assert_eq!(received, full);

    let body = recorded
        .lock()
        .unwrap()
        .clone()
        .expect("request body should have been recorded");
    assert!(!body.contains("thinkingConfig"), "body: {}", body);
    assert!(body.contains("Hello world"), "body: {}", body);
}

#[test]
fn translate_stream_reports_http_error_status() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let body = read_request(&stream).expect("read request");
        assert!(!body.contains("thinkingConfig"));
        let payload = r#"{"error":{"code":400,"message":"bad request"}}"#;
        let response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        let mut stream = stream;
        stream
            .write_all(response.as_bytes())
            .expect("write response");
        stream.flush().expect("flush response");
    });

    let mut translator = GeminiTranslator::new("test-key".to_string(), "gemini-test".to_string());
    translator.base_url = format!("http://127.0.0.1:{}", port);

    let result = translator.translate_stream("Hello world", &mut |_| {});
    server.join().expect("server thread panicked");

    assert_eq!(
        result,
        Err(
            "Gemini API error: HTTP 400: {\"error\":{\"code\":400,\"message\":\"bad request\"}}"
                .to_string()
        )
    );
}

/// Serve one fixed SSE body on a fresh port and return the port. The
/// server thread is left detached: it ends with the test process.
fn serve_sse_once(sse: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("set read timeout");
        let _body = read_request(&stream).expect("read request");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse.len(),
            sse
        );
        let mut stream = stream;
        stream
            .write_all(response.as_bytes())
            .expect("write response");
        stream.flush().expect("flush response");
    });
    port
}

#[test]
fn translate_stream_treats_textless_stream_as_error() {
    // A safety-blocked answer: HTTP 200 and a well-formed stream, but
    // the only payload is promptFeedback — no candidate text at all.
    // That must surface as an error, not as an empty "translation"
    // that paints a blank block over the covered English.
    let port =
        serve_sse_once("data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n".to_string());
    let mut translator = GeminiTranslator::new("test-key".to_string(), "gemini-test".to_string());
    translator.base_url = format!("http://127.0.0.1:{}", port);
    let result = translator.translate_stream("Hello world", &mut |_| {});
    let err = result.expect_err("a stream without text must be an error");
    assert!(err.contains("empty response"), "err: {err}");
}

#[test]
fn translate_stream_treats_whitespace_only_stream_as_error() {
    let payload =
        serde_json::json!({"candidates":[{"content":{"parts":[{"text":"  \n"}],"role":"model"}}]});
    let port = serve_sse_once(format!("data: {}\n\n", payload));
    let mut translator = GeminiTranslator::new("test-key".to_string(), "gemini-test".to_string());
    translator.base_url = format!("http://127.0.0.1:{}", port);
    let result = translator.translate_stream("Hello world", &mut |_| {});
    assert!(result.is_err(), "whitespace-only output must be an error");
}

#[test]
fn translate_stream_reuses_one_connection_across_requests() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Keep-alive server: unlike the other mocks it does NOT send
    // `Connection: close`, and it counts accepted connections. Each
    // connection is served in a loop until the client goes away. The
    // threads are detached and end with the test process.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let accepted_server = Arc::clone(&accepted);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            accepted_server.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                stream
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .expect("set read timeout");
                loop {
                    let Ok(_body) = read_request(&stream) else {
                        break;
                    };
                    let sse = format!(
                        "data: {}\n\n",
                        serde_json::json!({"candidates":[{"content":{"parts":[{"text":PART1}],"role":"model"}}]})
                    );
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let mut stream = &stream;
                    if stream.write_all(response.as_bytes()).is_err() {
                        break;
                    }
                }
            });
        }
    });

    let mut translator = GeminiTranslator::new("test-key".to_string(), "gemini-test".to_string());
    translator.base_url = format!("http://127.0.0.1:{}", port);

    // Two sequential requests through the same translator: the shared
    // agent must pool the first connection and reuse it for the second
    // instead of paying a fresh connect per request.
    for _ in 0..2 {
        let full = translator
            .translate_stream("Hello world", &mut |_| {})
            .expect("translate_stream should succeed");
        assert_eq!(full, PART1);
    }
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "both requests must share a single pooled connection"
    );
}

#[test]
fn translate_stream_reports_network_error() {
    // Bind and immediately drop the listener so nothing is listening on the port.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().unwrap().port()
    };
    let mut translator = GeminiTranslator::new("test-key".to_string(), "gemini-test".to_string());
    translator.base_url = format!("http://127.0.0.1:{}", port);
    let result = translator.translate_stream("Hello world", &mut |_| {});
    assert!(result.is_err());
}
