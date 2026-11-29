//! 箱の受け口。試験用ネットワークの中で、依存先の名前でHTTPの要求を受けて記録する（#257）。
//!
//! コンテナの中で `box` の副コマンドとして動く。要求ごとに、宣言した応答（なければ既定の応答）を返し、
//! 受け取った内容を標準出力へ1行のJSONで書く（`boxes::request_line`）。記録を書いてから応答を返す。
//! 終了は、コンテナを止めて行う（標準入力やシグナルは扱わない）。

use std::io::{self, Write};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use hyper::body::{Body, Buf, Bytes, Frame, Incoming};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::boxes::{self, BoxResponse, ReceivedRequest};

/// 箱の設定を渡す環境変数。JSONで書く。
pub const CONFIG_VARIABLE: &str = "EEL_BOX_CONFIG";
/// 記録に残す本文の最大バイト数。超えた分は読んで捨てる。
const MAX_RECORDED_BODY: usize = 64 * 1024;
/// 受け付ける本文の最大バイト数。超えたら、それ以上読まずに413を返す。
const MAX_BODY: usize = 16 * 1024 * 1024;

/// accept が失敗したときの待ち時間（倍々で増やす）。
const ACCEPT_WAIT_MIN: std::time::Duration = std::time::Duration::from_millis(100);
const ACCEPT_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(1);
/// accept の失敗を標準エラーへ書く間隔（最初の失敗と、以後この回数ごと）。
const ACCEPT_REPORT_EVERY: u32 = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub port: u16,
    pub responses: Vec<BoxResponse>,
}

/// 要求1件の判定。外部の入出力も時刻の読み取りもしない。
///
/// `body` は受け取った本文の全体。記録の `body` は先頭64KiBまでを、UTF-8として読めればそのまま、
/// 読めなければ置き換え文字（U+FFFD）を含む文字列にする。`body_bytes` と `body_sha256` は全体のもの。
/// 返り値は、記録、状態コード、応答のヘッダー、応答の本文。
pub fn handle(
    responses: &[BoxResponse],
    method: &str,
    path_and_query: &str,
    headers: &[(String, String)],
    body: &[u8],
    at_ms: u64,
) -> (ReceivedRequest, u16, Vec<(String, String)>, Vec<u8>) {
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    let selected = boxes::select(responses, method, path);
    let (status, response_headers, response_body) = match selected.map(|i| &responses[i]) {
        Some(r) => {
            let mut h = Vec::new();
            if let Some(ct) = &r.content_type {
                h.push(("Content-Type".to_string(), ct.clone()));
            }
            (r.status, h, r.body.clone().into_bytes())
        }
        None => (
            boxes::DEFAULT_STATUS,
            vec![(
                boxes::DEFAULT_HEADER.0.to_string(),
                boxes::DEFAULT_HEADER.1.to_string(),
            )],
            Vec::new(),
        ),
    };
    let recorded = &body[..body.len().min(MAX_RECORDED_BODY)];
    let received = ReceivedRequest {
        at_ms,
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers: boxes::mask_headers(headers),
        body: String::from_utf8_lossy(recorded).into_owned(),
        body_bytes: body.len() as u64,
        body_sha256: hex(&Sha256::digest(body)),
        body_truncated: body.len() > MAX_RECORDED_BODY,
        response: selected,
        status,
    };
    (received, status, response_headers, response_body)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 本文の読み取りの結果。
#[derive(Debug, Default)]
struct BodyRead {
    data: Vec<u8>,
    /// 上限を超えたので、それ以上読まなかった。
    over_limit: bool,
    /// 読み取りに失敗した（クライアントの切断など）。読めた分は `data` にある。
    failed: bool,
}

/// 本文を、`limit` バイトを超えるまで読む。超えたら止める。失敗しても、読めた分を返す。
async fn read_body<B>(mut body: B, limit: usize) -> BodyRead
where
    B: Body + Unpin,
    B::Data: Buf,
{
    let mut out = BodyRead::default();
    loop {
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        match frame {
            None => break,
            Some(Err(_)) => {
                out.failed = true;
                break;
            }
            Some(Ok(frame)) => {
                if let Ok(mut data) = frame.into_data() {
                    while data.has_remaining() {
                        let n = data.chunk().len();
                        out.data.extend_from_slice(data.chunk());
                        data.advance(n);
                    }
                    if out.data.len() > limit {
                        out.over_limit = true;
                        break;
                    }
                }
            }
        }
    }
    out
}

/// 読んだ本文から、記録と応答を作る。16MiBを超えた場合の `body_bytes` と `body_sha256` は、読んだ分のもの（全体ではない）。
fn respond(
    responses: &[BoxResponse],
    method: &str,
    path_and_query: &str,
    headers: &[(String, String)],
    read: &BodyRead,
    at_ms: u64,
) -> (ReceivedRequest, u16, Vec<(String, String)>, Vec<u8>) {
    let (mut received, status, response_headers, response_body) = handle(
        responses,
        method,
        path_and_query,
        headers,
        &read.data,
        at_ms,
    );
    if read.over_limit {
        // 上限を超えた本文は読み切っていない。body_bytes と body_sha256 は、受け取った全体ではなく、読んだ分のもの。
        received.body_truncated = true;
        received.response = None;
        received.status = 413;
        return (received, 413, Vec::new(), Vec::new());
    }
    if read.failed {
        // 読み取りの失敗では、宣言の応答は返さず400を返す。記録も実際に返す応答に合わせる。
        received.body_truncated = true;
        received.response = None;
        received.status = 400;
        return (received, 400, Vec::new(), Vec::new());
    }
    (received, status, response_headers, response_body)
}

/// 応答の本文。hyper の `Body` を、依存を足さずに1つのかたまりで返す。
struct Reply(Option<Bytes>);

impl Body for Reply {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(self.0.take().map(|b| Ok(Frame::data(b))))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Shared {
    responses: Vec<BoxResponse>,
    out: Mutex<io::Stdout>,
}

impl Shared {
    /// 標準出力へ1行書く。行が混ざらないよう、ここだけで書く。
    fn emit(&self, line: &str) {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        // 記録を失ったまま動き続けない。基盤は、箱が止まったことを準備・記録の読み出しで知る。
        if let Err(e) = writeln!(out, "{line}").and_then(|()| out.flush()) {
            eprintln!("box: 標準出力へ記録を書けません: {e}");
            std::process::exit(1);
        }
    }
}

/// 応答を作る。状態コードやヘッダーの値が不正なら None。
fn build_response(
    status: u16,
    headers: &[(String, String)],
    body: Vec<u8>,
) -> Option<hyper::Response<Reply>> {
    let mut builder = hyper::Response::builder().status(status);
    for (k, v) in headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    builder.body(Reply(Some(Bytes::from(body)))).ok()
}

async fn serve_request(
    shared: Arc<Shared>,
    request: hyper::Request<Incoming>,
) -> Result<hyper::Response<Reply>, std::convert::Infallible> {
    let (parts, body) = request.into_parts();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| parts.uri.path().to_string());
    let read = read_body(body, MAX_BODY).await;
    let (mut received, status, response_headers, response_body) = respond(
        &shared.responses,
        parts.method.as_str(),
        &path_and_query,
        &headers,
        &read,
        now_ms(),
    );
    // 応答を先に作り、実際に返す状態コードで記録を書いてから返す。
    let response = match build_response(status, &response_headers, response_body) {
        Some(r) => r,
        None => {
            received.status = 500;
            received.response = None;
            build_response(500, &[], Vec::new()).expect("500 response")
        }
    };
    shared.emit(&boxes::request_line(&received));
    Ok(response)
}

/// 箱を起動する。待ち受けを始めたら準備の行を書き、返らない（エラーのときだけ返る）。
pub fn serve(config: Config) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", config.port)).await?;
        let shared = Arc::new(Shared {
            responses: config.responses,
            out: Mutex::new(io::stdout()),
        });
        shared.emit(boxes::READY_LINE);
        let mut failures: u32 = 0;
        let mut wait = ACCEPT_WAIT_MIN;
        loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => {
                    failures = 0;
                    wait = ACCEPT_WAIT_MIN;
                    stream
                }
                Err(e) => {
                    // すぐに繰り返さず、待ってから再試行する。標準出力は記録の行だけなので、理由は標準エラーへ書く。
                    if failures.is_multiple_of(ACCEPT_REPORT_EVERY) {
                        eprintln!("box: 接続を受け付けられません（{}回目）: {e}", failures + 1);
                    }
                    failures = failures.saturating_add(1);
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(ACCEPT_WAIT_MAX);
                    continue;
                }
            };
            let shared = shared.clone();
            tokio::spawn(async move {
                let service = hyper::service::service_fn(move |request| {
                    serve_request(shared.clone(), request)
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                    .await;
            });
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared() -> Vec<BoxResponse> {
        vec![
            BoxResponse {
                method: Some("POST".into()),
                path: "/v1/orders".into(),
                status: 201,
                body: r#"{"id":"A1"}"#.into(),
                content_type: Some("application/json".into()),
            },
            BoxResponse {
                method: None,
                path: "/v1/orders".into(),
                status: 405,
                body: "no".into(),
                content_type: None,
            },
        ]
    }

    fn h(k: &str, v: &str) -> (String, String) {
        (k.to_string(), v.to_string())
    }

    #[test]
    fn declared_response_is_returned_and_recorded() {
        let (rec, status, headers, body) = handle(
            &declared(),
            "POST",
            "/v1/orders",
            &[h("content-type", "text/plain")],
            b"hello",
            42,
        );
        assert_eq!(status, 201);
        assert_eq!(headers, vec![h("Content-Type", "application/json")]);
        assert_eq!(body, br#"{"id":"A1"}"#);
        assert_eq!(rec.response, Some(0));
        assert_eq!(rec.status, 201);
        assert_eq!(rec.at_ms, 42);
        assert_eq!(rec.body, "hello");
        assert_eq!(rec.body_bytes, 5);
        assert!(!rec.body_truncated);
        assert_eq!(
            rec.body_sha256,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn method_decides_which_declaration_matches() {
        let (rec, status, headers, body) = handle(&declared(), "GET", "/v1/orders", &[], b"", 0);
        assert_eq!((status, rec.response), (405, Some(1)));
        assert!(headers.is_empty());
        assert_eq!(body, b"no");
    }

    #[test]
    fn undeclared_request_gets_default_response() {
        let (rec, status, headers, body) = handle(&declared(), "GET", "/other", &[], b"", 0);
        assert_eq!(status, boxes::DEFAULT_STATUS);
        assert_eq!(
            headers,
            vec![h(boxes::DEFAULT_HEADER.0, boxes::DEFAULT_HEADER.1)]
        );
        assert!(body.is_empty());
        assert_eq!(rec.response, None);
        assert_eq!(rec.status, boxes::DEFAULT_STATUS);
    }

    #[test]
    fn query_is_split_from_path() {
        let (rec, status, _, _) = handle(&declared(), "POST", "/v1/orders?a=1&b=2", &[], b"", 0);
        assert_eq!(status, 201);
        assert_eq!(rec.path, "/v1/orders");
        assert_eq!(rec.query, "a=1&b=2");
        let (rec, _, _, _) = handle(&declared(), "GET", "/x", &[], b"", 0);
        assert_eq!(rec.query, "");
    }

    #[test]
    fn secret_headers_are_masked_in_the_record() {
        let (rec, _, _, _) = handle(
            &[],
            "GET",
            "/",
            &[h("Authorization", "Bearer dummy"), h("Accept", "*/*")],
            b"",
            0,
        );
        assert_eq!(rec.headers[1], h("Accept", "*/*"));
        assert!(!rec.headers[0].1.contains("dummy"));
        assert!(rec.headers[0].1.contains("伏せた"));
    }

    #[test]
    fn non_utf8_body_is_recorded_lossily_with_full_size() {
        let (rec, _, _, _) = handle(&[], "POST", "/", &[], &[0x61, 0xff, 0x62], 0);
        assert_eq!(rec.body, "a\u{fffd}b");
        assert_eq!(rec.body_bytes, 3);
        assert_eq!(rec.body_sha256, hex(&Sha256::digest([0x61u8, 0xff, 0x62])));
    }

    #[test]
    fn long_body_is_truncated_but_hash_covers_everything() {
        let body = vec![b'x'; MAX_RECORDED_BODY + 10];
        let (rec, _, _, _) = handle(&[], "POST", "/", &[], &body, 0);
        assert_eq!(rec.body.len(), MAX_RECORDED_BODY);
        assert_eq!(rec.body_bytes, (MAX_RECORDED_BODY + 10) as u64);
        assert!(rec.body_truncated);
        assert_eq!(rec.body_sha256, hex(&Sha256::digest(&body)));
        let exact = vec![b'x'; MAX_RECORDED_BODY];
        let (rec, _, _, _) = handle(&[], "POST", "/", &[], &exact, 0);
        assert!(!rec.body_truncated);
    }

    /// メモリ上の本文。フレームの列を順に返し、最後にエラーを返すこともできる。
    struct Frames(Vec<Result<&'static [u8], ()>>);

    impl Body for Frames {
        type Data = Bytes;
        type Error = ();

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, ()>>> {
            if self.0.is_empty() {
                return Poll::Ready(None);
            }
            Poll::Ready(Some(
                self.0.remove(0).map(|b| Frame::data(Bytes::from_static(b))),
            ))
        }
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    #[test]
    fn read_body_joins_frames() {
        let read = block(read_body(Frames(vec![Ok(b"ab"), Ok(b"cd")]), 16));
        assert_eq!(read.data, b"abcd");
        assert!(!read.over_limit && !read.failed);
    }

    #[test]
    fn read_body_stops_over_the_limit() {
        let read = block(read_body(
            Frames(vec![Ok(b"abc"), Ok(b"def"), Ok(b"ghi")]),
            4,
        ));
        assert!(read.over_limit);
        assert_eq!(read.data, b"abcdef");
        let (rec, status, _, body) = respond(&declared(), "POST", "/v1/orders", &[], &read, 0);
        assert_eq!(status, 413);
        assert!(body.is_empty());
        assert!(rec.body_truncated);
        assert_eq!((rec.status, rec.response), (413, None));
        assert_eq!(rec.body_bytes, 6);
    }

    #[test]
    fn read_failure_keeps_what_was_read() {
        let read = block(read_body(Frames(vec![Ok(b"abc"), Err(())]), 16));
        assert!(read.failed);
        assert_eq!(read.data, b"abc");
        let (rec, _, _, _) = respond(&[], "POST", "/", &[], &read, 0);
        assert_eq!(rec.body, "abc");
        assert!(rec.body_truncated);
        assert_eq!((rec.status, rec.response), (400, None));
        let (_, status, _, _) = respond(&declared(), "POST", "/v1/orders", &[], &read, 0);
        assert_eq!(status, 400);
    }

    #[test]
    fn build_response_rejects_invalid_parts() {
        assert!(build_response(200, &[h("Content-Type", "text/plain")], vec![]).is_some());
        assert!(build_response(200, &[h("Content-Type", "a\nb")], vec![]).is_none());
        assert!(build_response(99, &[], vec![]).is_none());
    }

    #[test]
    fn config_rejects_unknown_fields() {
        assert!(serde_json::from_str::<Config>(r#"{"port":80,"responses":[]}"#).is_ok());
        assert!(serde_json::from_str::<Config>(r#"{"port":80,"responses":[],"x":1}"#).is_err());
    }
}
