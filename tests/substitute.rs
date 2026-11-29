//! 依存先の代用（S3を moto で代用する、#256）の、レシピ・検査・判定・Dockerでの一連を確かめる。
//! 試験のデータは架空のもの。Dockerを使う試験は `#[ignore]` を付け、手動・週次の統合試験で実行する。
use mugiurushi::{
    container::*,
    execution::*,
    model::*,
    substitute::{MOTO_IMAGE, Substitute, SubstituteKind},
    trial::*,
};
use std::io::{Read, Write};

const APP_IMAGE: &str =
    "example/app@sha256:0000000000000000000000000000000000000000000000000000000000000000";

fn recipe_json(containers: serde_json::Value, checks: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "check_id": "upload",
        "source": {"repository": "example/uploads", "commit": "0".repeat(40), "path": "app.py", "line": 1, "end_line": 1},
        "runtime": "http",
        "entrypoint": "/",
        "input": {},
        "criterion": {"assertion": "eel.trial", "subject": "upload"},
        "timeout_ms": 30000,
        "trial": {"schema_version": 1, "fault": "normal", "checks": checks},
        "containers": containers,
        "http": {"service": "app", "method": "POST", "path": "/notes"}
    })
}

fn containers_json(substitutes: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "services": [{
            "name": "app", "image": APP_IMAGE, "role": "app", "expose": 8080,
            "ready": {"tcp": null}, "ready_timeout_ms": 20000
        }],
        "substitutes": substitutes
    })
}

fn s3_json(buckets: &[&str]) -> serde_json::Value {
    serde_json::json!([{"kind": "s3", "service": "s3", "buckets": buckets}])
}

fn check_json(
    method: &str,
    expect: &str,
    text: Option<&str>,
    target: Option<&str>,
) -> serde_json::Value {
    let mut v =
        serde_json::json!({"id": "c1", "scope": "保存", "method": method, "expect": expect});
    if let Some(t) = text {
        v["text"] = t.into();
    }
    if let Some(t) = target {
        v["target"] = t.into();
    }
    v
}

fn recipe(
    substitutes: serde_json::Value,
    checks: Vec<serde_json::Value>,
) -> Result<Recipe, serde_json::Error> {
    serde_json::from_value(recipe_json(containers_json(substitutes), checks.into()))
}

fn s3_check(expect: &str, text: Option<&str>, target: Option<&str>) -> serde_json::Value {
    check_json("object_storage", expect, text, target)
}

#[test]
fn recipe_with_substitutes_is_read_and_accepted() {
    let r = recipe(
        s3_json(&["uploads"]),
        vec![s3_check(
            "contains",
            Some("synthetic-note"),
            Some("uploads"),
        )],
    )
    .unwrap();
    assert_eq!(r.containers.as_ref().unwrap().substitutes.len(), 1);
    validate_recipe(&r).unwrap();
    // 保存して読み直しても、代用の宣言が残る。
    let again: Recipe = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
    assert_eq!(
        again.containers.unwrap().substitutes,
        r.containers.unwrap().substitutes
    );
}

#[test]
fn unknown_fields_in_substitutes_are_rejected() {
    let unknown_field =
        serde_json::json!([{"kind": "s3", "service": "s3", "buckets": ["uploads"], "extra": 1}]);
    assert!(recipe(unknown_field, vec![s3_check("nonzero", None, None)]).is_err());
    let unknown_kind =
        serde_json::json!([{"kind": "gcs", "service": "s3", "buckets": ["uploads"]}]);
    assert!(recipe(unknown_kind, vec![s3_check("nonzero", None, None)]).is_err());
}

#[test]
fn object_storage_check_needs_substitutes() {
    let r = recipe(serde_json::json!([]), vec![s3_check("nonzero", None, None)]).unwrap();
    let error = validate_recipe(&r).unwrap_err().to_string();
    assert!(error.contains("substitutes"), "{error}");
}

#[test]
fn target_must_be_a_declared_bucket() {
    let r = recipe(
        s3_json(&["uploads"]),
        vec![s3_check("nonzero", None, Some("other-bucket"))],
    )
    .unwrap();
    let error = validate_recipe(&r).unwrap_err().to_string();
    assert!(error.contains("other-bucket"), "{error}");
    let ok = recipe(s3_json(&["uploads"]), vec![s3_check("nonzero", None, None)]).unwrap();
    validate_recipe(&ok).unwrap();
}

#[test]
fn app_env_clashing_with_the_substitute_is_rejected() {
    let mut containers = containers_json(s3_json(&["uploads"]));
    containers["services"][0]["env"] = serde_json::json!({"AWS_REGION": "ap-northeast-1"});
    let r: Recipe = serde_json::from_value(recipe_json(
        containers,
        vec![s3_check("nonzero", None, None)].into(),
    ))
    .unwrap();
    assert!(validate_recipe(&r).is_err());
}

fn spec(entrypoint: Vec<String>, substitutes: Vec<Substitute>) -> ContainerSpec {
    let mut value = containers_json(serde_json::json!([]));
    value["services"][0]["entrypoint"] = entrypoint.into();
    let mut spec: ContainerSpec = serde_json::from_value(value).unwrap();
    spec.substitutes = substitutes;
    spec
}

fn s3(buckets: &[&str]) -> Substitute {
    Substitute {
        kind: SubstituteKind::S3,
        service: "s3".into(),
        buckets: buckets.iter().map(|b| b.to_string()).collect(),
    }
}

#[test]
fn validate_spec_checks_the_expanded_list_and_the_entrypoint() {
    validate_spec(&spec(vec![], vec![s3(&["uploads"])])).unwrap();
    validate_spec(&spec(vec!["python3".into(), "-u".into()], vec![])).unwrap();
    assert!(validate_spec(&spec(vec!["".into()], vec![])).is_err());
    assert!(validate_spec(&spec(vec!["a".repeat(1025)], vec![])).is_err());
    assert!(validate_spec(&spec(vec!["a\0b".into()], vec![])).is_err());
    assert!(validate_spec(&spec(vec!["x".into(); 17], vec![])).is_err());
    // 代用の名前が、ほかのコンテナの名前と重なる。
    let mut clash = s3(&["uploads"]);
    clash.service = "app".into();
    assert!(validate_spec(&spec(vec![], vec![clash])).is_err());
    // 広げた後の数が上限（8件）を超える。
    let mut many = spec(vec![], vec![s3(&["uploads"])]);
    let extra = many.services[0].clone();
    for i in 0..7 {
        let mut s = extra.clone();
        s.name = format!("worker-{i}");
        s.role = ServiceRole::Other;
        many.services.push(s);
    }
    assert!(validate_spec(&many).is_err());
    many.substitutes.clear();
    assert_eq!(many.services.len(), 8);
    validate_spec(&many).unwrap();
}

#[test]
fn an_alias_clashing_with_the_substitute_name_is_rejected() {
    let mut clash = spec(vec![], vec![s3(&["uploads"])]);
    clash.services[0].aliases = vec!["s3".into()];
    assert!(validate_spec(&clash).is_err());
    clash.services[0].aliases = vec!["s3-real".into()];
    assert!(validate_spec(&clash).is_err());
    clash.services[0].aliases = vec!["files.example.test".into()];
    validate_spec(&clash).unwrap();
}

#[test]
fn entrypoint_and_substitutes_are_omitted_from_json_when_unused() {
    let plain = spec(vec![], vec![]);
    let text = serde_json::to_string(&plain).unwrap();
    assert!(
        !text.contains("entrypoint") && !text.contains("substitutes"),
        "{text}"
    );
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
fn trial_validation_of_object_storage_checks() {
    let valid = |check| validate(&trial_spec(vec![check]), false, false, true, relative);
    valid(s3_check("zero", None, None)).unwrap();
    valid(s3_check("nonzero", None, Some("uploads"))).unwrap();
    valid(s3_check("contains", Some("synthetic"), None)).unwrap();
    valid(s3_check("not_contains", Some("synthetic"), None)).unwrap();
    valid(s3_check("equal", Some("AES256"), None)).unwrap();
    valid(s3_check("not_equal", Some("AES256"), None)).unwrap();
    assert!(valid(s3_check("zero", Some("x"), None)).is_err());
    assert!(valid(s3_check("contains", None, None)).is_err());
    assert!(valid(s3_check("equal", Some(&"a".repeat(1025)), None)).is_err());
    let mut with_relation = s3_check("nonzero", None, None);
    with_relation["relation"] =
        serde_json::json!({"left": "a", "left_column": 0, "right": "b", "right_column": 0});
    assert!(valid(with_relation).is_err());
    // コンテナが無いときは使えない。
    assert!(
        validate(
            &trial_spec(vec![s3_check("nonzero", None, None)]),
            false,
            false,
            false,
            relative
        )
        .is_err()
    );
}

fn phase(object_storage: serde_json::Value) -> ContainerPhase {
    serde_json::from_value(serde_json::json!({
        "engine": "docker", "network": "eel-test", "volumes": [], "services": [], "leftovers": [],
        "database_query": null, "http": null, "detail": "",
        "substitutes": [{
            "kind": "s3", "service": "s3", "image": MOTO_IMAGE, "buckets": ["uploads"],
            "buckets_created": true, "detail": "バケット uploads を作った",
            "unconfirmed": ["S3は moto で代用した結果です。本物のS3での動作は確かめていません。"]
        }],
        "object_storage": object_storage
    }))
    .unwrap()
}

fn read_json(listed: usize, complete: bool) -> serde_json::Value {
    serde_json::json!({
        "service": "s3", "bucket": "uploads", "performed": complete, "complete": complete,
        "objects": [], "listed": listed, "bucket_encryption": null,
        "bucket_encryption_read": complete, "detail": "合成の読み出し"
    })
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
fn counts_are_judged_from_the_reads_and_a_missing_read_is_not_observed() {
    let nonzero = trial_spec(vec![s3_check("nonzero", None, Some("uploads"))]);
    let zero = trial_spec(vec![s3_check("zero", None, None)]);
    let one = phase(serde_json::json!([read_json(1, true)]));
    assert_eq!(observed(&nonzero, Some(&one)), Observed::Pass);
    assert_eq!(observed(&zero, Some(&one)), Observed::Fail);
    let empty = phase(serde_json::json!([read_json(0, true)]));
    assert_eq!(observed(&nonzero, Some(&empty)), Observed::Fail);
    assert_eq!(observed(&zero, Some(&empty)), Observed::Pass);
    // 読み出しに失敗したときは、「オブジェクトが無い」とは扱わない。
    let failed = phase(serde_json::json!([read_json(0, false)]));
    assert_eq!(observed(&zero, Some(&failed)), Observed::NotObserved);
    assert_eq!(observed(&nonzero, Some(&failed)), Observed::NotObserved);
    // 操作していない試行は読み出しの記録が空で、未観測になる。
    let not_read = phase(serde_json::json!([]));
    assert_eq!(observed(&zero, Some(&not_read)), Observed::NotObserved);
    assert_eq!(observed(&zero, None), Observed::NotObserved);
    // 宣言にないバケットの記録は選ばれない。
    let other = trial_spec(vec![s3_check("nonzero", None, Some("elsewhere"))]);
    assert_eq!(observed(&other, Some(&one)), Observed::NotObserved);
}

#[test]
fn describe_and_source_label_name_the_substitute() {
    let spec = trial_spec(vec![
        s3_check("contains", Some("synthetic"), Some("uploads")),
        s3_check("equal", Some("AES256"), None),
        s3_check("nonzero", None, Some("uploads")),
    ]);
    assert!(describe(&spec.checks[0], &spec).contains("uploads"));
    assert!(describe(&spec.checks[0], &spec).contains("中身"));
    assert!(describe(&spec.checks[1], &spec).contains("AES256"));
    assert!(describe(&spec.checks[2], &spec).contains("1件以上"));
    assert!(
        CheckMethod::ObjectStorage
            .source_label()
            .contains("代用のS3")
    );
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

fn assessed(checks: Vec<serde_json::Value>, with_substitute: bool) -> Vec<String> {
    let spec = trial_spec(checks);
    let containers = phase(serde_json::json!([read_json(1, true)]));
    let mut containers = containers;
    if !with_substitute {
        containers.substitutes.clear();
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
fn assessment_lists_what_the_substitute_did_not_confirm() {
    let lines = assessed(vec![s3_check("nonzero", None, None)], true);
    assert!(lines.iter().any(|l| l.contains("moto で代用")), "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("保存の要求で暗号化を指定したか")),
        "{lines:?}"
    );
    let sse = assessed(vec![s3_check("equal", Some("AES256"), None)], true);
    let notes = sse
        .iter()
        .filter(|l| l.contains("保存の要求で暗号化を指定したか"))
        .count();
    assert_eq!(notes, 1, "{sse:?}");
    // 代用が無い記録には足さない。
    let none = assessed(vec![s3_check("nonzero", None, None)], false);
    assert!(!none.iter().any(|l| l.contains("moto")), "{none:?}");
}

const SERVER: &str = r#"import http.server, boto3
c = boto3.client("s3")
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        c.put_object(Bucket="uploads", Key="note-1", Body=body, ServerSideEncryption="AES256")
        self.send_response(201)
        self.send_header("Content-Length", "0")
        self.end_headers()
    def log_message(self, *args):
        pass
http.server.HTTPServer(("0.0.0.0", 8080), H).serve_forever()
"#;

fn docker_spec() -> ContainerSpec {
    // moto のイメージの ENTRYPOINT を python3 に差し替え、同じイメージの boto3 で保存する小さなアプリを動かす。
    let mut value = containers_json(s3_json(&["uploads"]));
    value["services"][0]["image"] = MOTO_IMAGE.into();
    value["services"][0]["entrypoint"] = serde_json::json!(["python3"]);
    value["services"][0]["command"] = serde_json::json!(["-c", SERVER]);
    serde_json::from_value(value).unwrap()
}

fn post(port: u16, body: &str) -> String {
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    write!(
        stream,
        "POST /notes HTTP/1.1\r\nHost: app\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
#[ignore = "Dockerと固定イメージを使うため、手動・週次の統合試験で実行"]
fn moto_substitute_stores_and_the_foundation_reads_the_object() {
    let spec = docker_spec();
    let mut session = Session::start("substitute-s3", &spec).unwrap();
    assert!(session.all_ready());
    let before = session.read_object_storage();
    assert_eq!(before.len(), 1);
    assert!(
        before[0].complete && before[0].objects.is_empty(),
        "{before:?}"
    );
    let response = post(session.port_of("app").unwrap(), "synthetic-note-1");
    // Pythonの既定は HTTP/1.0。状態行の2番目の語が 201 であればよい。
    assert_eq!(
        response.split_whitespace().nth(1),
        Some("201"),
        "{response}"
    );
    let reads = session.read_object_storage();
    assert_eq!(reads.len(), 1);
    let read = &reads[0];
    assert!(read.performed && read.complete, "{read:?}");
    assert_eq!(read.bucket, "uploads");
    assert_eq!(read.objects.len(), 1);
    let object = &read.objects[0];
    assert_eq!(object.content, b"synthetic-note-1");
    assert_eq!(object.server_side_encryption.as_deref(), Some("AES256"));
    let phase = session.snapshot();
    assert_eq!(phase.substitutes.len(), 1);
    assert!(phase.substitutes[0].buckets_created);
    assert!(
        phase.substitutes[0]
            .unconfirmed
            .iter()
            .any(|l| l.contains("暗号化"))
    );
    assert_eq!(session.cleanup().unwrap(), Vec::<String>::new());
}
