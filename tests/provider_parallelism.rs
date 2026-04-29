use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    num::NonZeroUsize,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use kuusi::{
    config::{load_config_from_path, ProviderConfig},
    diagnostics::REDACTED_SECRET,
    summarizer::{FileSummaryRequest, OpenAiCompatibleSummarizer},
    KuusiError,
};
use serde_json::json;
use tempfile::tempdir;
use url::Url;
use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

const FAKE_API_KEY: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";

#[tokio::test]
async fn empty_batch_returns_empty_without_contacting_provider() {
    let summarizer = OpenAiCompatibleSummarizer::new(provider_config(
        "http://127.0.0.1:9/v1".to_owned(),
        non_zero(4),
    ));

    let summaries = summarizer
        .summarize_files_bounded(Vec::new(), non_zero(4))
        .await
        .expect("empty batches should succeed without network I/O");

    assert!(summaries.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_parallelism_one_behaves_sequentially() {
    let server = ConcurrencyProbeServer::start(4, 1);
    let summarizer =
        OpenAiCompatibleSummarizer::new(provider_config(server.provider_base_url(), non_zero(1)));

    let summaries = summarizer
        .summarize_files_bounded(file_requests(4), non_zero(1))
        .await
        .expect("sequential bounded batch should succeed");

    assert_eq!(summaries, expected_summaries(4));
    assert_eq!(server.max_in_flight(), 1);
    server.assert_handled_all();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn explicit_parallelism_two_never_exceeds_two_and_preserves_input_order() {
    let server = ConcurrencyProbeServer::start(6, 2);
    let summarizer =
        OpenAiCompatibleSummarizer::new(provider_config(server.provider_base_url(), non_zero(2)));

    let summaries = summarizer
        .summarize_files_bounded(file_requests(6), non_zero(2))
        .await
        .expect("parallelism-two bounded batch should succeed");

    assert_eq!(summaries, expected_summaries(6));
    assert_eq!(server.max_in_flight(), 2);
    server.assert_handled_all();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn omitted_config_parallelism_defaults_to_four_at_runtime() {
    let server = ConcurrencyProbeServer::start(8, 4);
    let dir = tempdir().expect("tempdir should be created");
    let config_path = dir.path().join("config.json");
    write_config(
        &config_path,
        &format!(
            r#"
            {{
              "provider": {{
                "base_url": "{}",
                "api_key": "{FAKE_API_KEY}",
                "model": "{MODEL}"
              }}
            }}
            "#,
            server.provider_base_url()
        ),
    );
    let config =
        load_config_from_path(&config_path).expect("config without parallelism should load");
    let limit = config.provider.parallelism;
    let summarizer = OpenAiCompatibleSummarizer::new(config.provider);

    let summaries = summarizer
        .summarize_files_bounded(file_requests(8), limit)
        .await
        .expect("default-parallelism bounded batch should succeed");

    assert_eq!(limit.get(), 4);
    assert_eq!(summaries, expected_summaries(8));
    assert_eq!(server.max_in_flight(), 4);
    server.assert_handled_all();
}

#[tokio::test]
async fn provider_error_inside_batch_propagates_with_redacted_diagnostics() {
    let server = MockServer::start().await;
    Mock::given(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .set_body_string(format!("rate limited Authorization: Bearer {FAKE_API_KEY}")),
        )
        .expect(1)
        .mount(&server)
        .await;
    let summarizer = OpenAiCompatibleSummarizer::new(provider_config(
        format!("{}/v1", server.uri()),
        non_zero(2),
    ));

    let error = summarizer
        .summarize_files_bounded(file_requests(1), non_zero(2))
        .await
        .expect_err("one failed provider request should fail the batch");

    match &error {
        KuusiError::ProviderStatus { status, body, .. } => {
            assert_eq!(*status, 429);
            assert!(body.contains(REDACTED_SECRET));
            assert!(!body.contains(FAKE_API_KEY));
        }
        other => panic!("expected ProviderStatus, got {other:?}"),
    }
    let display = error.to_string();
    assert!(display.contains(REDACTED_SECRET));
    assert!(!display.contains(FAKE_API_KEY));
}

struct ConcurrencyProbeServer {
    base_url: String,
    expected_requests: usize,
    max_in_flight: Arc<AtomicUsize>,
    handled: Arc<AtomicUsize>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl ConcurrencyProbeServer {
    fn start(expected_requests: usize, release_at_in_flight: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("probe server should bind");
        listener
            .set_nonblocking(true)
            .expect("probe listener should become nonblocking");
        let address = listener
            .local_addr()
            .expect("probe listener should expose local address");
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let handled = Arc::new(AtomicUsize::new(0));
        let accept_max = Arc::clone(&max_in_flight);
        let accept_handled = Arc::clone(&handled);
        let accept_in_flight = Arc::clone(&in_flight);
        let accept_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut accepted = 0;
            let mut handlers = Vec::new();
            while accepted < expected_requests && Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        accepted += 1;
                        let handler_in_flight = Arc::clone(&accept_in_flight);
                        let handler_max = Arc::clone(&accept_max);
                        let handler_handled = Arc::clone(&accept_handled);
                        handlers.push(thread::spawn(move || {
                            handle_probe_request(
                                stream,
                                handler_in_flight,
                                handler_max,
                                handler_handled,
                                release_at_in_flight,
                            );
                        }));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("probe listener failed: {error}"),
                }
            }

            for handler in handlers {
                handler.join().expect("probe handler should not panic");
            }
        });

        Self {
            base_url: format!("http://{address}/v1"),
            expected_requests,
            max_in_flight,
            handled,
            accept_thread: Some(accept_thread),
        }
    }

    fn provider_base_url(&self) -> String {
        self.base_url.clone()
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }

    fn assert_handled_all(mut self) {
        if let Some(accept_thread) = self.accept_thread.take() {
            accept_thread
                .join()
                .expect("probe accept thread should not panic");
        }
        assert_eq!(
            self.handled.load(Ordering::SeqCst),
            self.expected_requests,
            "probe server should receive exactly the expected batch requests"
        );
    }
}

fn handle_probe_request(
    mut stream: TcpStream,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
    handled: Arc<AtomicUsize>,
    release_at_in_flight: usize,
) {
    let request = read_http_request(&mut stream);
    let request_index = request_index(&request);
    let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    update_max(&max_in_flight, current);
    wait_for_release(&max_in_flight, release_at_in_flight);

    if request_index == 0 {
        thread::sleep(Duration::from_millis(90));
    } else {
        thread::sleep(Duration::from_millis(10));
    }

    let body = json!({
        "choices": [
            {
                "message": {
                    "content": format!("summary-{request_index}")
                }
            }
        ]
    })
    .to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream
        .write_all(response.as_bytes())
        .expect("probe response should be written");
    handled.fetch_add(1, Ordering::SeqCst);
    in_flight.fetch_sub(1, Ordering::SeqCst);
}

fn read_http_request(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("probe stream should accept a read timeout");
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 1024];
    loop {
        let read = stream
            .read(&mut buffer)
            .expect("probe request should be readable");
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if request_is_complete(&bytes) {
            break;
        }
    }

    String::from_utf8_lossy(&bytes).into_owned()
}

fn request_is_complete(bytes: &[u8]) -> bool {
    let Some(header_end) = find_header_end(bytes) else {
        return false;
    };
    let headers = String::from_utf8_lossy(&bytes[..header_end]);
    let content_length = headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(name, value)| {
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);

    bytes.len() >= header_end + 4 + content_length
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn request_index(request: &str) -> usize {
    let marker = "file-";
    let start = request
        .find(marker)
        .expect("request body should include the source path")
        + marker.len();
    let end = request[start..]
        .find(".rs")
        .expect("request source path should end in .rs")
        + start;
    request[start..end]
        .parse()
        .expect("request source path should include a numeric index")
}

fn update_max(max_in_flight: &AtomicUsize, current: usize) {
    let mut observed = max_in_flight.load(Ordering::SeqCst);
    while current > observed {
        match max_in_flight.compare_exchange(observed, current, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => break,
            Err(next_observed) => observed = next_observed,
        }
    }
}

fn wait_for_release(max_in_flight: &AtomicUsize, release_at_in_flight: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while max_in_flight.load(Ordering::SeqCst) < release_at_in_flight && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
}

fn file_requests(count: usize) -> Vec<FileSummaryRequest> {
    (0..count)
        .map(|index| {
            FileSummaryRequest::new(
                format!("file-{index}.rs"),
                format!("pub fn file_{index}() {{}}"),
                "concurrency probe context",
            )
        })
        .collect()
}

fn expected_summaries(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("summary-{index}")).collect()
}

fn provider_config(base_url: String, parallelism: NonZeroUsize) -> ProviderConfig {
    ProviderConfig {
        base_url: Url::parse(&base_url).expect("provider URL should parse"),
        api_key: FAKE_API_KEY.to_owned(),
        model: MODEL.to_owned(),
        parallelism,
        max_tokens: NonZeroUsize::new(120_000).expect("max_tokens should be non-zero"),
        reasoning_effort: "medium".to_owned(),
    }
}

fn non_zero(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("test parallelism should be non-zero")
}

fn write_config(path: &Path, contents: &str) {
    fs::write(path, contents).expect("config fixture should be written");
}
