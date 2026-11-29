//! 依存先の代わりに要求を受ける箱（#257）の、レシピ・検査・判定・Dockerでの一連を確かめる。
//! 試験のデータは架空のもの。Dockerを使う試験は `#[ignore]` を付け、手動・週次の統合試験で実行する。
use mugiurushi::{
    boxes::Delivery, container::*, coverage::ObservationKind, execution::*, model::*, trial::*,
};
use std::io::{Read, Write};

const APP_IMAGE: &str =
    "example/app@sha256:0000000000000000000000000000000000000000000000000000000000000000";
const PYTHON_IMAGE: &str =
    "python@sha256:5b5fe805d367f8f5a359ded6ab2652b7f9a206453ee6ee789c0045ba6ec15016";

fn recipe_json(containers: serde_json::Value, checks: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "check_id": "order",
        "source": {"repository": "example/orders", "commit": "0".repeat(40), "path": "app.py", "line": 1, "end_line": 1},
        "runtime": "http",
        "entrypoint": "/",
        "input": {},
        "criterion": {"assertion": "eel.trial", "subject": "order"},
        "timeout_ms": 30000,
        "trial": {"schema_version": 1, "fault": "normal", "checks": checks},
        "containers": containers,
        "http": {"service": "app", "method": "POST", "path": "/relay"}
    })
}

fn lab_box() -> serde_json::Value {
    serde_json::json!({
        "name": "lab-api",
        "aliases": ["lab.example.jp"],
        "protocol": "http",
        "port": 80,
        "responses": [{"method": "POST", "path": "/api/orders", "status": 201, "body": "{\"order\":\"FAKE-1\"}", "content_type": "application/json"}]
    })
}

fn containers_json(boxes: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "services": [{
            "name": "app", "image": APP_IMAGE, "role": "app", "expose": 8080,
            "ready": {"tcp": null}, "ready_timeout_ms": 20000
        }],
        "boxes": boxes
    })
}

fn check_json(expect: &str, text: Option<&str>, target: Option<&str>) -> serde_json::Value {
    let mut v = serde_json::json!({"id": "c1", "scope": "送信", "method": "box_received", "expect": expect});
    if let Some(t) = text {
        v["text"] = t.into();
    }
    if let Some(t) = target {
        v["target"] = t.into();
    }
    v
}

fn recipe_from(
    containers: serde_json::Value,
    checks: Vec<serde_json::Value>,
) -> Result<Recipe, serde_json::Error> {
    serde_json::from_value(recipe_json(containers, checks.into()))
}

fn recipe(
    boxes: serde_json::Value,
    checks: Vec<serde_json::Value>,
) -> Result<Recipe, serde_json::Error> {
    recipe_from(containers_json(boxes), checks)
}

fn error_of(r: &Recipe) -> String {
    validate_recipe(r).unwrap_err().to_string()
}

#[test]
fn recipe_with_boxes_is_read_and_accepted() {
    let r = recipe(
        serde_json::json!([lab_box()]),
        vec![check_json(
            "contains",
            Some("synthetic-order"),
            Some("lab-api"),
        )],
    )
    .unwrap();
    assert_eq!(r.containers.as_ref().unwrap().boxes.len(), 1);
    validate_recipe(&r).unwrap();
    // 保存して読み直しても、箱の宣言が残る。
    let again: Recipe = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
    assert_eq!(again.containers.unwrap().boxes, r.containers.unwrap().boxes);
}

#[test]
fn recipe_without_boxes_does_not_write_the_field() {
    let r = recipe(serde_json::json!([]), vec![]).unwrap();
    let value = serde_json::to_value(&r).unwrap();
    assert!(value["containers"].get("boxes").is_none(), "{value}");
}

#[test]
fn unknown_fields_in_boxes_are_rejected() {
    let mut with_extra = lab_box();
    with_extra["extra"] = 1.into();
    assert!(recipe(serde_json::json!([with_extra]), vec![]).is_err());
    let mut unknown_protocol = lab_box();
    unknown_protocol["protocol"] = "grpc".into();
    assert!(recipe(serde_json::json!([unknown_protocol]), vec![]).is_err());
    let mut unknown_response = lab_box();
    unknown_response["responses"][0]["extra"] = 1.into();
    assert!(recipe(serde_json::json!([unknown_response]), vec![]).is_err());
}

#[test]
fn boxes_need_blocked_egress() {
    let mut containers = containers_json(serde_json::json!([lab_box()]));
    containers["egress"] = "allowed".into();
    let r = recipe_from(containers, vec![check_json("contains", Some("x"), None)]).unwrap();
    let error = error_of(&r);
    assert!(error.contains("blocked"), "{error}");
}

#[test]
fn names_must_not_overlap_containers_or_each_other() {
    let check = || vec![check_json("contains", Some("x"), None)];
    // コンテナの名前と重なる。
    let mut same_name = lab_box();
    same_name["name"] = "app".into();
    let r = recipe(serde_json::json!([same_name]), check()).unwrap();
    assert!(validate_recipe(&r).is_err());
    // コンテナの別名と重なる。
    let mut containers = containers_json(serde_json::json!([lab_box()]));
    containers["services"][0]["aliases"] = serde_json::json!(["lab.example.jp"]);
    let r = recipe_from(containers, check()).unwrap();
    assert!(validate_recipe(&r).is_err());
    // 代用のコンテナの名前と重なる。
    let mut containers = containers_json(serde_json::json!([lab_box()]));
    containers["substitutes"] =
        serde_json::json!([{"kind": "s3", "service": "lab-api", "buckets": ["uploads"]}]);
    let r = recipe_from(containers, check()).unwrap();
    assert!(validate_recipe(&r).is_err());
    // 箱どうしで重なる。
    let mut second = lab_box();
    second["name"] = "lab-api-2".into();
    let r = recipe(serde_json::json!([lab_box(), second]), check()).unwrap();
    assert!(validate_recipe(&r).is_err());
    // 重ならなければ受け付ける。
    let mut second = lab_box();
    second["name"] = "lab-api-2".into();
    second["aliases"] = serde_json::json!(["other.example.jp"]);
    let r = recipe(serde_json::json!([lab_box(), second]), check()).unwrap();
    validate_recipe(&r).unwrap();
}

#[test]
fn oversized_responses_are_rejected_before_starting() {
    let mut big = lab_box();
    // 1件の本文は64KiBまで。2件で環境変数の上限を超える。
    big["responses"] = serde_json::json!([
        {"path": "/a", "status": 200, "body": "a".repeat(60 * 1024)},
        {"path": "/b", "status": 200, "body": "b".repeat(60 * 1024)},
        {"path": "/c", "status": 200, "body": "c".repeat(60 * 1024)}
    ]);
    let r = recipe(
        serde_json::json!([big]),
        vec![check_json("contains", Some("x"), None)],
    )
    .unwrap();
    let error = error_of(&r);
    assert!(error.contains("大きすぎ"), "{error}");
}

#[test]
fn box_check_needs_boxes_and_a_declared_target() {
    let r = recipe(
        serde_json::json!([]),
        vec![check_json("contains", Some("x"), None)],
    )
    .unwrap();
    let error = error_of(&r);
    assert!(error.contains("boxes"), "{error}");
    let r = recipe(
        serde_json::json!([lab_box()]),
        vec![check_json("contains", Some("x"), Some("other-box"))],
    )
    .unwrap();
    let error = error_of(&r);
    assert!(error.contains("other-box"), "{error}");
    let ok = recipe(
        serde_json::json!([lab_box()]),
        vec![check_json("not_contains", Some("x"), None)],
    )
    .unwrap();
    validate_recipe(&ok).unwrap();
}

fn trial_spec(checks: Vec<serde_json::Value>) -> TrialSpec {
    serde_json::from_value(
        serde_json::json!({"schema_version": 1, "fault": "normal", "checks": checks}),
    )
    .unwrap()
}

fn relative(_: &str) -> std::io::Result<()> {
    Ok(())
}

#[test]
fn trial_validation_of_box_checks() {
    let valid = |check| validate(&trial_spec(vec![check]), false, false, true, relative);
    valid(check_json("contains", Some("synthetic"), None)).unwrap();
    valid(check_json(
        "not_contains",
        Some("synthetic"),
        Some("lab-api"),
    ))
    .unwrap();
    // 文字列が必要で、1024バイト以内。
    assert!(valid(check_json("contains", None, None)).is_err());
    assert!(valid(check_json("contains", Some(""), None)).is_err());
    assert!(valid(check_json("contains", Some(&"a".repeat(1025)), None)).is_err());
    valid(check_json("contains", Some(&"a".repeat(1024)), None)).unwrap();
    // 含む・含まない以外は使えない。
    for expect in ["zero", "nonzero", "equal", "not_equal"] {
        assert!(
            valid(check_json(expect, Some("x"), None)).is_err(),
            "{expect}"
        );
    }
    // relation は使えない。
    let mut with_relation = check_json("contains", Some("x"), None);
    with_relation["relation"] = serde_json::json!({
        "left": "a", "left_column": 0, "right": "b", "right_column": 0
    });
    assert!(valid(with_relation).is_err());
    // コンテナが必要。
    assert!(
        validate(
            &trial_spec(vec![check_json("contains", Some("x"), None)]),
            false,
            false,
            false,
            relative
        )
        .is_err()
    );
}

const HEADER_VALUE: &str = "Bearer FAKE-TOKEN";

fn request_json(path: &str, body: &str, response: Option<usize>) -> serde_json::Value {
    serde_json::json!({
        "at_ms": 1, "method": "POST", "path": path, "query": "",
        "headers": [["Host", "lab.example.jp"], ["Authorization", format!("(伏せた。{}バイト)", HEADER_VALUE.len())]],
        "body": body, "body_bytes": body.len(), "body_sha256": "0".repeat(64),
        "body_truncated": false, "response": response, "status": 201
    })
}

fn box_record(
    delivery: &str,
    requests: Vec<serde_json::Value>,
    connections: u32,
    failed: u32,
    complete: bool,
) -> serde_json::Value {
    serde_json::json!({
        "name": "lab-api", "aliases": ["lab.example.jp"], "ready": true,
        "log_read": true, "log_complete": complete, "requests": requests,
        "connections": connections, "failed_connections": failed,
        "delivery": delivery, "detail": "合成の記録"
    })
}

fn phase(boxes: Vec<serde_json::Value>) -> ContainerPhase {
    serde_json::from_value(serde_json::json!({
        "engine": "docker", "network": "eel-test", "volumes": [], "services": [], "leftovers": [],
        "database_query": null, "http": null, "detail": "",
        "box_declarations": [{
            "name": "lab-api", "aliases": ["lab.example.jp"], "port": 80, "responses": 1,
            "image": "ubuntu@sha256:fe81560990fae86dc4743202b2cb4d3df98d0bcf949173cecef15ce1127ef852"
        }],
        "boxes": boxes
    }))
    .unwrap()
}

fn outputs(containers: Option<&ContainerPhase>) -> Outputs<'_> {
    Outputs {
        exit_code: Some(0),
        completed: true,
        stdout: "",
        stderr: "",
        readback: None,
        state: None,
        state_text: None,
        server: None,
        containers,
    }
}

fn observed(spec: &TrialSpec, containers: Option<&ContainerPhase>) -> Observed {
    evaluate(spec, "", &outputs(containers))[0].observed
}

#[test]
fn box_checks_are_judged_from_the_records() {
    let contains = trial_spec(vec![check_json(
        "contains",
        Some("synthetic-order-1"),
        Some("lab-api"),
    )]);
    let not_contains = trial_spec(vec![check_json(
        "not_contains",
        Some("synthetic-order-1"),
        None,
    )]);
    let received = phase(vec![box_record(
        "received",
        vec![request_json("/api/orders", "synthetic-order-1", Some(0))],
        1,
        0,
        true,
    )]);
    assert_eq!(observed(&contains, Some(&received)), Observed::Pass);
    assert_eq!(observed(&not_contains, Some(&received)), Observed::Fail);
    // 伏せたヘッダーの値は照合しない。件数は説明に残る。
    let secret = trial_spec(vec![check_json("contains", Some("FAKE-TOKEN"), None)]);
    assert_eq!(observed(&secret, Some(&received)), Observed::Fail);
    let detail = &evaluate(&secret, "", &outputs(Some(&received)))[0].detail;
    assert!(
        detail.contains("伏せたヘッダー1件の値は照合していない"),
        "{detail}"
    );
    // 送らなかったことが記録から分かれば、「含まない」を通せる。
    let silent = phase(vec![box_record("no_connection", vec![], 0, 0, true)]);
    assert_eq!(observed(&not_contains, Some(&silent)), Observed::Pass);
    assert_eq!(observed(&contains, Some(&silent)), Observed::Fail);
    // 送れなかった（接続の失敗）ときは、送った内容が分からないので判定しない。
    let failed = phase(vec![box_record("connection_failed", vec![], 1, 1, true)]);
    assert_eq!(
        observed(&not_contains, Some(&failed)),
        Observed::NotObserved
    );
    // 記録を読み切れていないときも、「含まない」を通さない。
    let partial = phase(vec![box_record(
        "received",
        vec![request_json("/x", "other", None)],
        1,
        0,
        false,
    )]);
    assert_eq!(
        observed(&not_contains, Some(&partial)),
        Observed::NotObserved
    );
    // 操作していない試行は記録が空で、未観測になる。
    assert_eq!(
        observed(&not_contains, Some(&phase(vec![]))),
        Observed::NotObserved
    );
    assert_eq!(observed(&not_contains, None), Observed::NotObserved);
    // 宣言にない箱の記録は選ばれない。
    let other = trial_spec(vec![check_json(
        "contains",
        Some("synthetic-order-1"),
        Some("elsewhere"),
    )]);
    assert_eq!(observed(&other, Some(&received)), Observed::NotObserved);
}

#[test]
fn describe_source_label_and_coverage_name_the_box() {
    let spec = trial_spec(vec![check_json(
        "contains",
        Some("synthetic"),
        Some("lab-api"),
    )]);
    let text = describe(&spec.checks[0], &spec);
    assert!(
        text.contains("lab-api") && text.contains("synthetic"),
        "{text}"
    );
    assert!(CheckMethod::BoxReceived.source_label().contains("箱"));
    assert_eq!(
        ObservationKind::of_method(CheckMethod::BoxReceived),
        ObservationKind::BoxReceived
    );
    assert!(ObservationKind::BoxReceived.note().contains("本物"));
}

fn manifest() -> Manifest {
    serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "correlation": {"run_id": "r", "record_id": "rec", "attempt_id": "a"},
        "previous_run": null, "source_revision": "0", "source_fingerprint": "0",
        "program_version": "0", "os": "linux", "architecture": "x86_64",
        "started_unix_ms": 0, "mode": "pinned_execution", "fault": null, "input": null,
        "condition": {"id": "c", "version": 1, "text": "t", "origin": "o", "kind": "custom"},
        "timeout_ms": 1000, "initial_storage": "", "observation_scope": "", "command": []
    }))
    .unwrap()
}

fn assessed(with_box: bool) -> Vec<String> {
    let spec = trial_spec(vec![check_json(
        "not_contains",
        Some("synthetic-order-1"),
        None,
    )]);
    let mut containers = phase(vec![box_record("no_connection", vec![], 0, 0, true)]);
    if !with_box {
        containers.box_declarations.clear();
    }
    let outcome = TrialOutcome {
        test_value: String::new(),
        fault: TrialFault::Normal,
        fault_applied: String::new(),
        fault_effective: true,
        readback: None,
        state: None,
        results: evaluate(&spec, "", &outputs(Some(&containers))),
        server: None,
        containers: Some(containers),
        recovery: None,
    };
    assess(&manifest(), &spec, &outcome, true).unconfirmed
}

#[test]
fn assessment_lists_what_the_box_did_not_confirm_once() {
    let lines = assessed(true);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("本物の依存先の応答ではない")),
        "{lines:?}"
    );
    let unique: std::collections::BTreeSet<_> = lines.iter().collect();
    assert_eq!(unique.len(), lines.len(), "同じ文を重ねない: {lines:?}");
    // 箱の宣言が無い記録には足さない。
    let none = assessed(false);
    assert!(
        !none
            .iter()
            .any(|l| l.contains("本物の依存先の応答ではない")),
        "{none:?}"
    );
}

#[test]
fn box_records_survive_a_round_trip() {
    let p = phase(vec![box_record(
        "received",
        vec![request_json("/api/orders", "synthetic-order-1", Some(0))],
        1,
        0,
        true,
    )]);
    let again: ContainerPhase = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    assert_eq!(again.boxes.len(), 1);
    assert_eq!(again.boxes[0].delivery, Delivery::Received);
    assert_eq!(again.box_declarations, p.box_declarations);
}

// ここから先は Docker を使う試験。

const APP: &str = r#"import http.server, urllib.request
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        status = 200
        if self.path == "/relay":
            request = urllib.request.Request(
                "http://lab.example.jp/api/orders", data=body, method="POST",
                headers={"Authorization": "Bearer FAKE-TOKEN", "Content-Type": "text/plain"})
            try:
                status = urllib.request.urlopen(request, timeout=10).status
            except Exception:
                status = 502
        self.send_response(status)
        self.send_header("Content-Length", "0")
        self.end_headers()
    def log_message(self, *args):
        pass
http.server.HTTPServer(("0.0.0.0", 8080), H).serve_forever()
"#;

/// 基盤の実行ファイルを箱のコンテナへ入れるため、`EEL_RELAY_BINARY` が無ければ試験対象の実行ファイルを使う。
/// 環境変数の変更は edition 2024 では unsafe で、ほかのスレッドが同時に環境を読み書きすると未定義の動作になる。
/// Docker の試験は `--test-threads=1` で実行する前提で、Session を始める前にだけ設定する。
fn use_test_binary() {
    static SET: std::sync::Once = std::sync::Once::new();
    // 書き込みは1回だけで、`call_once` は完了を待たせる。ほかの Docker の試験は、書き込みの終わった後に読む。
    SET.call_once(|| {
        if std::env::var_os("EEL_RELAY_BINARY").is_none() {
            // SAFETY: 環境変数の書き込みは、この1回だけ。同じ実行ファイルの中の、Docker を使わない試験が
            // 同時に環境を読む可能性は残る（呼び出しの外では防げない）。Docker の試験は `--test-threads=1`
            // で実行することを勧める。
            unsafe { std::env::set_var("EEL_RELAY_BINARY", env!("CARGO_BIN_EXE_mugiurushi")) };
        }
    });
}

fn docker_spec() -> ContainerSpec {
    use_test_binary();
    let mut value = containers_json(serde_json::json!([lab_box()]));
    value["services"][0]["image"] = PYTHON_IMAGE.into();
    value["services"][0]["command"] = serde_json::json!(["python3", "-c", APP]);
    serde_json::from_value(value).unwrap()
}

fn post(port: u16, path: &str, body: &str) -> String {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: app\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn status_of(response: &str) -> Option<&str> {
    response.split_whitespace().nth(1)
}

#[test]
#[ignore = "Dockerと固定イメージを使うため、手動・週次の統合試験で実行"]
fn box_receives_the_request_and_returns_the_declared_response() {
    let spec = docker_spec();
    let mut session = Session::start("box-received", &spec).unwrap();
    assert!(session.all_ready());
    let response = post(
        session.port_of("app").unwrap(),
        "/relay",
        "synthetic-order-1",
    );
    // アプリは、箱の応答の状態（宣言した201）をそのまま返す。
    assert_eq!(status_of(&response), Some("201"), "{response}");
    let records = session.read_boxes();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.name, "lab-api");
    assert!(
        record.ready && record.log_read && record.log_complete,
        "{record:?}"
    );
    assert_eq!(record.delivery, Delivery::Received, "{record:?}");
    assert!(
        record.connections >= 1 && record.failed_connections == 0,
        "{record:?}"
    );
    assert_eq!(record.requests.len(), 1);
    let request = &record.requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/orders");
    assert_eq!(request.body, "synthetic-order-1");
    assert_eq!(request.response, Some(0));
    assert_eq!(request.status, 201);
    let authorization = request
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        .expect("Authorization の記録がある");
    assert!(
        authorization.1.starts_with("(伏せた。"),
        "{authorization:?}"
    );
    assert!(!format!("{record:?}").contains("FAKE-TOKEN"));
    let phase = session.snapshot();
    assert_eq!(phase.box_declarations.len(), 1);
    assert_eq!(phase.box_declarations[0].responses, 1);
    assert!(!phase.leftovers.is_empty());
    assert_eq!(session.cleanup().unwrap(), Vec::<String>::new());
}

#[test]
#[ignore = "Dockerと固定イメージを使うため、手動・週次の統合試験で実行"]
fn box_reports_that_nothing_was_sent_when_the_app_does_not_send() {
    let spec = docker_spec();
    let mut session = Session::start("box-silent", &spec).unwrap();
    assert!(session.all_ready());
    let response = post(
        session.port_of("app").unwrap(),
        "/idle",
        "synthetic-order-2",
    );
    assert_eq!(status_of(&response), Some("200"), "{response}");
    let records = session.read_boxes();
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].delivery,
        Delivery::NoConnection,
        "{:?}",
        records[0]
    );
    assert!(records[0].requests.is_empty());
    assert_eq!(records[0].connections, 0);
    assert_eq!(session.cleanup().unwrap(), Vec::<String>::new());
}

#[test]
fn a_box_that_failed_to_start_is_not_observed() {
    let mut record = box_record("unknown", vec![], 0, 0, false);
    record["ready"] = false.into();
    record["log_read"] = false.into();
    record["detail"] = "要求を受け取ったかを判断できない。箱を起動できなかった: 合成の失敗".into();
    let failed = phase(vec![record]);
    let not_contains = trial_spec(vec![check_json("not_contains", Some("x"), None)]);
    let contains = trial_spec(vec![check_json("contains", Some("x"), None)]);
    assert_eq!(
        observed(&not_contains, Some(&failed)),
        Observed::NotObserved
    );
    assert_eq!(observed(&contains, Some(&failed)), Observed::NotObserved);
    assert!(failed.boxes[0].detail.contains("起動できなかった"));
}

#[test]
fn unreadable_tap_log_never_means_no_connection() {
    // 中継の記録を読めていないときは、`delivery` が NoConnection にならない。
    assert_eq!(
        mugiurushi::boxes::delivery(true, false, 0, 0, 0),
        Delivery::Unknown
    );
    assert_eq!(
        mugiurushi::boxes::delivery(true, true, 0, 0, 0),
        Delivery::NoConnection
    );
}

#[test]
#[ignore = "Dockerと固定イメージを使うため、手動・週次の統合試験で実行"]
fn box_reports_a_connection_failure_when_the_box_is_stopped() {
    let spec = docker_spec();
    let mut session = Session::start("box-stopped", &spec).unwrap();
    assert!(session.all_ready());
    // 箱の本体（tap ではない）を、この試行の名前で絞って止める。ほかの試行の箱は止めない。
    let listed = std::process::Command::new("docker")
        .args([
            "ps",
            "--filter",
            "label=eel.role=box",
            "--format",
            "{{.Names}}",
        ])
        .output()
        .unwrap();
    let names: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|n| n.contains("box-stopped") && !n.ends_with("-tap"))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        names.len(),
        1,
        "この試行の箱のコンテナが1つ見つかる: {names:?}"
    );
    let name = names[0].clone();
    let stopped = std::process::Command::new("docker")
        .args(["stop", "-t", "2", &name])
        .status()
        .unwrap();
    assert!(stopped.success());
    let response = post(
        session.port_of("app").unwrap(),
        "/relay",
        "synthetic-order-3",
    );
    // 接続の失敗（502）か接続後の切断かは固定しない。2xx でなければよい。
    assert!(
        !status_of(&response).is_some_and(|s| s.starts_with('2')),
        "{response}"
    );
    let records = session.read_boxes();
    let record = &records[0];
    assert_eq!(record.delivery, Delivery::ConnectionFailed, "{record:?}");
    assert!(record.failed_connections >= 1, "{record:?}");
    assert!(record.log_read, "{record:?}");
    assert_eq!(session.cleanup().unwrap(), Vec::<String>::new());
}

#[test]
fn a_box_read_without_operating_does_not_pass_not_contains() {
    // 操作していない試行で読んだ、準備できた箱の記録。受け取らなかったことは送らなかったことを示さない。
    let mut record = box_record("unknown", vec![], 0, 0, true);
    record["detail"] =
        "試験の操作を行っていないので、受け取らなかったことは送らなかったことを示さない".into();
    let unoperated = phase(vec![record]);
    let not_contains = trial_spec(vec![check_json("not_contains", Some("x"), None)]);
    assert_eq!(
        observed(&not_contains, Some(&unoperated)),
        Observed::NotObserved
    );
}

#[test]
fn a_name_must_not_equal_another_name_with_tap_appended() {
    let check = || vec![check_json("contains", Some("x"), None)];
    // 箱 `lab-api` と `lab-api-tap`（コンテナ）。
    let mut containers = containers_json(serde_json::json!([lab_box()]));
    let mut second = containers["services"][0].clone();
    second["name"] = "lab-api-tap".into();
    second["role"] = "other".into();
    containers["services"].as_array_mut().unwrap().push(second);
    let r = recipe_from(containers, check()).unwrap();
    let error = error_of(&r);
    assert!(error.contains("-tap"), "{error}");
    // コンテナどうし。
    let mut containers = containers_json(serde_json::json!([]));
    let mut second = containers["services"][0].clone();
    second["name"] = "app-tap".into();
    second["role"] = "other".into();
    containers["services"].as_array_mut().unwrap().push(second);
    let r = recipe_from(containers, vec![]).unwrap();
    assert!(error_of(&r).contains("-tap"));
}

#[test]
fn tap_name_clash_is_allowed_when_no_tap_is_made() {
    // 外部通信を許可した設定では中継を作らないので、`app` と `app-tap` は通る。
    let mut containers = containers_json(serde_json::json!([]));
    let mut second = containers["services"][0].clone();
    second["name"] = "app-tap".into();
    second["role"] = "other".into();
    containers["services"].as_array_mut().unwrap().push(second);
    containers["egress"] = "allowed".into();
    let r = recipe_from(containers, vec![exit_check()]).unwrap();
    validate_recipe(&r).unwrap();
}

fn exit_check() -> serde_json::Value {
    serde_json::json!({"id": "c1", "scope": "ログ", "method": "container_log", "expect": "contains", "text": "ready"})
}
