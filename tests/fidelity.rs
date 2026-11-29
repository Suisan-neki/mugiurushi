//! 判定の結果に付ける再現度（#258）の、レシピの読み込み・判定の結果・要約・古い記録を確かめる。
//! Docker は使わない。試験のデータは架空のもの。
use mugiurushi::{
    boxes::BoxSpec,
    container::*,
    execution::*,
    fidelity::{self, Declared, Fidelity, Origin},
    substitute::{Substitute, SubstituteKind},
    trial::*,
};

const APP_IMAGE: &str =
    "example/app@sha256:0000000000000000000000000000000000000000000000000000000000000000";

fn service_json(name: &str, role: &str, fidelity: Option<&str>) -> serde_json::Value {
    let mut v = serde_json::json!({
        "name": name, "image": APP_IMAGE, "role": role, "expose": 8080,
        "ready": {"tcp": null}, "ready_timeout_ms": 20000
    });
    if let Some(f) = fidelity {
        v["fidelity"] = f.into();
    }
    v
}

fn check_json(id: &str, method: &str, expect: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "scope": "保存", "method": method, "expect": expect, "text": "synthetic"})
}

fn recipe_json(containers: serde_json::Value, checks: Vec<serde_json::Value>) -> serde_json::Value {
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

fn s3() -> Substitute {
    Substitute {
        kind: SubstituteKind::S3,
        service: "s3".into(),
        buckets: vec!["uploads".into()],
    }
}

fn mailbox() -> BoxSpec {
    serde_json::from_value(serde_json::json!({
        "name": "mailbox", "aliases": ["mail.example.test"], "protocol": "http"
    }))
    .unwrap()
}

fn declared(list: &[(&str, ServiceRole, Option<Fidelity>)]) -> Vec<Declared<'static>> {
    // 'static にするため、名前は呼び出し側の文字列リテラルに限る。
    list.iter()
        .map(|(name, role, f)| Declared {
            name: Box::leak(name.to_string().into_boxed_str()),
            role: *role,
            fidelity: *f,
        })
        .collect()
}

fn phase(services: Vec<fidelity::ServiceFidelity>) -> ContainerPhase {
    serde_json::from_value(serde_json::json!({
        "engine": "docker", "network": "eel-test", "volumes": [], "services": [], "leftovers": [],
        "database_query": null, "http": null, "detail": "",
        "fidelity": services
    }))
    .unwrap()
}

fn spec_of(checks: Vec<serde_json::Value>) -> TrialSpec {
    serde_json::from_value(
        serde_json::json!({"schema_version": 1, "fault": "normal", "checks": checks}),
    )
    .unwrap()
}

fn results(
    spec: &TrialSpec,
    phase: Option<&ContainerPhase>,
    substitutes: &[Substitute],
) -> Vec<CheckResult> {
    let mut out = evaluate(
        spec,
        "",
        &Outputs {
            exit_code: Some(0),
            completed: true,
            stdout: "",
            stderr: "",
            readback: None,
            state: None,
            state_text: None,
            server: None,
            containers: phase,
        },
    );
    if let Some(p) = phase {
        let declared = ContainerSpec {
            services: vec![],
            egress: Egress::default(),
            substitutes: substitutes.to_vec(),
            boxes: vec![],
            relay: None,
        };
        attach_fidelity(&mut out, spec, p, &declared);
    }
    out
}

#[test]
fn recipe_reads_service_fidelity_and_rejects_unknown_values() {
    for (text, want) in [
        ("real", Fidelity::Real),
        ("substitute", Fidelity::Substitute),
        ("box", Fidelity::Box),
        ("unspecified", Fidelity::Unspecified),
    ] {
        let s: Service = serde_json::from_value(service_json("app", "app", Some(text))).unwrap();
        assert_eq!(s.fidelity, Some(want));
        // 書き戻しても同じ値になる。
        let back: Service = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back.fidelity, Some(want));
    }
    let none: Service = serde_json::from_value(service_json("app", "app", None)).unwrap();
    assert_eq!(none.fidelity, None);
    // 指定がなければ、書き出しにも項目を出さない。
    assert!(
        serde_json::to_value(&none)
            .unwrap()
            .get("fidelity")
            .is_none()
    );
    for bad in ["fake", "REAL", ""] {
        assert!(
            serde_json::from_value::<Service>(service_json("app", "app", Some(bad))).is_err(),
            "{bad}"
        );
    }
    let recipe = recipe_json(
        serde_json::json!({"services": [service_json("app", "app", Some("real"))]}),
        vec![check_json("c1", "browser_text", "contains")],
    );
    let r: Recipe = serde_json::from_value(recipe).unwrap();
    assert_eq!(
        r.containers.unwrap().services[0].fidelity,
        Some(Fidelity::Real)
    );
}

#[test]
fn real_services_only() {
    let services = fidelity::services(
        &declared(&[
            ("app", ServiceRole::App, Some(Fidelity::Real)),
            ("db", ServiceRole::Database, Some(Fidelity::Real)),
        ]),
        &[],
        &[],
    );
    let p = phase(services);
    let spec = spec_of(vec![
        check_json("c1", "browser_text", "contains"),
        check_json("c2", "database_query", "contains"),
    ]);
    let out = results(&spec, Some(&p), &[]);
    for r in &out {
        let f = r.fidelity.as_ref().unwrap();
        assert_eq!(f.summary, fidelity::Summary::Real, "{}", r.id);
        assert!(f.configuration.is_empty());
        assert!(f.observed.iter().all(|s| s.origin == Origin::Declared));
    }
    assert_eq!(out[0].fidelity.as_ref().unwrap().observed[0].name, "app");
    assert_eq!(out[1].fidelity.as_ref().unwrap().observed[0].name, "db");
}

#[test]
fn unspecified_is_not_called_real() {
    let services = fidelity::services(&declared(&[("app", ServiceRole::App, None)]), &[], &[]);
    let p = phase(services);
    let spec = spec_of(vec![check_json("c1", "browser_text", "contains")]);
    let f = results(&spec, Some(&p), &[])[0].fidelity.clone().unwrap();
    assert_eq!(f.summary, fidelity::Summary::Unspecified);
    assert_eq!(f.observed[0].fidelity, Fidelity::Unspecified);
    assert_eq!(f.observed[0].origin, Origin::Unspecified);
}

#[test]
fn substitute_and_box_are_distinguished_and_app_goes_through_configuration() {
    let services = fidelity::services(
        &declared(&[
            ("app", ServiceRole::App, Some(Fidelity::Real)),
            ("db", ServiceRole::Database, Some(Fidelity::Real)),
        ]),
        &[s3()],
        &[mailbox()],
    );
    let p = phase(services);
    let spec = spec_of(vec![
        serde_json::json!({"id": "s", "scope": "保存", "method": "object_storage", "expect": "nonzero", "target": "uploads"}),
        check_json("b", "box_received", "contains"),
        check_json("a", "browser_text", "contains"),
        check_json("d", "database_query", "contains"),
    ]);
    let out = results(&spec, Some(&p), &[s3()]);
    let summary = |i: usize| out[i].fidelity.as_ref().unwrap().summary;
    assert_eq!(summary(0), fidelity::Summary::Substitute);
    assert_eq!(summary(1), fidelity::Summary::Box);
    assert_eq!(summary(2), fidelity::Summary::ThroughConfiguration);
    assert_eq!(summary(3), fidelity::Summary::ThroughConfiguration);
    let a = out[2].fidelity.as_ref().unwrap();
    assert!(a.observed.iter().all(|s| s.name == "app"));
    let names: Vec<_> = a.configuration.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["s3", "mailbox"]);
    assert!(out[0].fidelity.as_ref().unwrap().label.contains("s3"));
    assert!(out[1].fidelity.as_ref().unwrap().label.contains("mailbox"));
}

#[test]
fn trials_without_containers_have_no_fidelity() {
    let spec = spec_of(vec![check_json("c1", "stdout", "contains")]);
    let out = results(&spec, None, &[]);
    assert!(out[0].fidelity.is_none());
    assert!(
        serde_json::to_value(&out[0])
            .unwrap()
            .get("fidelity")
            .is_none()
    );
}

fn trace(
    containers: Option<serde_json::Value>,
    checks: Vec<serde_json::Value>,
    results: &[CheckResult],
) -> ExecutionTrace {
    let mut recipe = recipe_json(serde_json::json!({"services": []}), checks.clone());
    if let Some(c) = &containers {
        recipe["containers"] = c.clone();
    } else {
        recipe.as_object_mut().unwrap().remove("containers");
        recipe.as_object_mut().unwrap().remove("http");
        recipe["runtime"] = "node".into();
        recipe["entrypoint"] = "index.js".into();
    }
    serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "correlation": {"run_id": "r", "record_id": "rec", "attempt_id": "a"},
        "recipe": recipe,
        "tree": "t", "files": [], "runtime_path": "", "runtime_version": "",
        "exit_code": 0, "timed_out": false, "output_limit": false, "snapshot_unchanged": true,
        "observations": [], "diagnostics": [], "mode": "pinned_execution",
        "stdout_excerpt": "", "stderr_excerpt": "",
        "trial": {
            "test_value": "v", "fault": "normal", "fault_applied": "", "fault_effective": true,
            "readback": null, "state": null, "results": results
        }
    }))
    .unwrap()
}

#[test]
fn summary_items_carry_the_check_fidelity() {
    let services = fidelity::services(
        &declared(&[("app", ServiceRole::App, Some(Fidelity::Real))]),
        &[s3()],
        &[],
    );
    let p = phase(services);
    let checks = vec![
        serde_json::json!({"id": "s", "scope": "保存", "method": "object_storage", "expect": "nonzero"}),
        check_json("a", "browser_text", "contains"),
    ];
    let spec = spec_of(checks.clone());
    let out = results(&spec, Some(&p), &[s3()]);
    let t = trace(
        Some(serde_json::json!({
            "services": [service_json("app", "app", Some("real"))],
            "substitutes": [{"kind": "s3", "service": "s3", "buckets": ["uploads"]}]
        })),
        checks,
        &out,
    );
    let summary = summarize(&t, &[]).unwrap();
    assert_eq!(
        summary.items[0].fidelity_summary,
        Some(fidelity::Summary::Substitute)
    );
    assert_eq!(
        summary.items[0].fidelity,
        out[0].fidelity.as_ref().unwrap().label
    );
    assert_eq!(
        summary.items[1].fidelity_summary,
        Some(fidelity::Summary::ThroughConfiguration)
    );
    assert_ne!(summary.items[0].fidelity, summary.items[1].fidelity);
}

#[test]
fn old_records_without_fidelity_still_load_and_summarize() {
    // 項目を足す前の execution.json の形。
    let old_phase = serde_json::json!({
        "engine": "docker", "network": "eel-test", "volumes": [], "services": [], "leftovers": [],
        "database_query": null, "http": null, "detail": ""
    });
    let p: ContainerPhase = serde_json::from_value(old_phase).unwrap();
    assert!(p.fidelity.is_empty());
    assert!(serde_json::to_value(&p).unwrap().get("fidelity").is_none());
    let r: CheckResult =
        serde_json::from_value(serde_json::json!({"id": "c1", "observed": "pass", "detail": "x"}))
            .unwrap();
    assert!(r.fidelity.is_none());
    let t = trace(
        Some(serde_json::json!({"services": [service_json("app", "app", None)]})),
        vec![check_json("c1", "browser_text", "contains")],
        &[r],
    );
    let summary = summarize(&t, &[]).unwrap();
    assert_eq!(summary.items[0].observed, Some(Observed::Pass));
    assert_eq!(summary.items[0].fidelity, "");
    assert_eq!(summary.items[0].fidelity_summary, None);
    let v = serde_json::to_value(&summary.items[0]).unwrap();
    assert!(v.get("fidelity").is_none() && v.get("fidelity_summary").is_none());
    // 要約の項目そのものも、項目のない古い形から読める。
    let item: SummaryItem = serde_json::from_value(serde_json::json!({
        "id": "c1", "scope": "s", "source": "x", "expected": "e", "observed": null,
        "observed_label": "記録がない", "detail": ""
    }))
    .unwrap();
    assert!(item.fidelity.is_empty() && item.fidelity_summary.is_none());
}
