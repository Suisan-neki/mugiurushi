//! 箱と代用の並び（#260）が、判定の結果の集計と一致することを確かめる。Docker は使わない。架空のデータ。
use mugiurushi::{
    boxes::BoxSpec,
    container::*,
    execution::*,
    fidelity::{self, Declared, Fidelity},
    stand_in_rank,
    substitute::{Substitute, SubstituteKind},
    trial::*,
};

const IMAGE: &str =
    "example/app@sha256:0000000000000000000000000000000000000000000000000000000000000000";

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

fn check(id: &str, method: &str, expect: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "scope": "保存", "method": method, "expect": expect, "text": "synthetic"})
}

fn checks() -> Vec<serde_json::Value> {
    vec![
        check("c-store", "object_storage", "nonzero"),
        check("c-box", "box_received", "contains"),
        check("c-text", "browser_text", "contains"),
        check("c-store-2", "object_storage", "nonzero"),
    ]
}

fn phase() -> ContainerPhase {
    let declared = [Declared {
        name: "app",
        role: ServiceRole::App,
        fidelity: Some(Fidelity::Real),
    }];
    let services = fidelity::services(&declared, &[s3()], &[mailbox()]);
    serde_json::from_value(serde_json::json!({
        "engine": "docker", "network": "eel-test", "volumes": [], "services": [], "leftovers": [],
        "database_query": null, "http": null, "detail": "", "fidelity": services
    }))
    .unwrap()
}

fn results(with_fidelity: bool) -> Vec<CheckResult> {
    let spec: TrialSpec = serde_json::from_value(
        serde_json::json!({"schema_version": 1, "fault": "normal", "checks": checks()}),
    )
    .unwrap();
    let p = phase();
    let mut out = evaluate(
        &spec,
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
            containers: Some(&p),
        },
    );
    if with_fidelity {
        let declared = ContainerSpec {
            services: vec![],
            egress: Egress::default(),
            substitutes: vec![s3()],
            boxes: vec![mailbox()],
            relay: None,
        };
        attach_fidelity(&mut out, &spec, &p, &declared);
    }
    out
}

fn trace(results: &[CheckResult]) -> ExecutionTrace {
    let recipe = serde_json::json!({
        "schema_version": 1, "check_id": "upload",
        "source": {"repository": "example/uploads", "commit": "0".repeat(40), "path": "app.py", "line": 1, "end_line": 1},
        "runtime": "http", "entrypoint": "/", "input": {},
        "criterion": {"assertion": "eel.trial", "subject": "upload"},
        "timeout_ms": 30000,
        "trial": {"schema_version": 1, "fault": "normal", "checks": checks()},
        "containers": {"services": [{
            "name": "app", "image": IMAGE, "role": "app", "expose": 8080,
            "ready": {"tcp": null}, "ready_timeout_ms": 20000, "fidelity": "real"
        }], "substitutes": [{"kind": "s3", "service": "s3", "buckets": ["uploads"]}],
            "boxes": [{"name": "mailbox", "aliases": ["mail.example.test"], "protocol": "http"}]},
        "http": {"service": "app", "method": "POST", "path": "/notes"}
    });
    serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "correlation": {"run_id": "r", "record_id": "rec", "attempt_id": "a"},
        "recipe": recipe, "tree": "t", "files": [], "runtime_path": "", "runtime_version": "",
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
fn summary_ranking_matches_the_check_results() {
    let rs = results(true);
    let expected = stand_in_rank::rank(&rs);
    assert!(expected.total >= 2, "{expected:?}");
    let summary = summarize(&trace(&rs), &[]).unwrap();
    let ranking = summary.stand_in_ranking.clone().expect("並びがある");
    assert_eq!(ranking, expected);
    // 経路上で使った条件の数の多い順。
    let counts: Vec<usize> = ranking.entries.iter().map(|e| e.direct.len()).collect();
    assert!(counts.windows(2).all(|w| w[0] >= w[1]), "{counts:?}");
    let s3_entry = ranking
        .entries
        .iter()
        .find(|e| e.name == "s3")
        .expect("代用の s3");
    // どの判定も、経路か構成を通して両方を前提にする。並びは経路上で使った条件の数の順。
    let all = ["c-store", "c-box", "c-text", "c-store-2"];
    let mail = ranking
        .entries
        .iter()
        .find(|e| e.name == "mailbox")
        .unwrap();
    assert_eq!(s3_entry.checks, all);
    assert_eq!(mail.checks, all);
    // 経路上で使った条件と、構成に含むだけの条件は分けて数え、合わせると checks になる。
    for e in &ranking.entries {
        assert_eq!(e.direct.len() + e.indirect.len(), e.checks.len());
    }
    assert_eq!(s3_entry.direct, ["c-store", "c-store-2"]);
    assert_eq!(mail.direct, ["c-box"]);
    let names: Vec<_> = ranking.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["s3", "mailbox"]);
    assert_eq!(ranking.total, 4);
    // JSON に出て、読み直せる。
    let v = serde_json::to_value(&summary).unwrap();
    let back: Summary = serde_json::from_value(v).unwrap();
    assert_eq!(back.stand_in_ranking, Some(expected));
}

#[test]
fn old_records_without_fidelity_have_no_ranking() {
    let rs = results(false);
    assert!(rs.iter().all(|r| r.fidelity.is_none()));
    let summary = summarize(&trace(&rs), &[]).unwrap();
    assert!(summary.stand_in_ranking.is_none());
    let v = serde_json::to_value(&summary).unwrap();
    assert!(v.get("stand_in_ranking").is_none());
    // 項目のない古い要約の JSON も読める。
    let mut old = v;
    old.as_object_mut().unwrap().remove("stand_in_ranking");
    let back: Summary = serde_json::from_value(old).unwrap();
    assert!(back.stand_in_ranking.is_none());
}

#[test]
fn ranking_orders_by_direct_then_indirect_then_name() {
    let rs = results(true);
    let ranking = stand_in_rank::rank(&rs);
    let got: Vec<(&str, usize, usize)> = ranking
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.direct.len(), e.indirect.len()))
        .collect();
    assert_eq!(got, [("s3", 2, 2), ("mailbox", 1, 3)]);
    // c-store-2 の原因を s3 だけにすると、mailbox の構成だけの条件が1件減る。
    let mut rs = rs;
    rs[3].fidelity.as_mut().unwrap().configuration.clear();
    let ranking = summarize(&trace(&rs), &[])
        .unwrap()
        .stand_in_ranking
        .unwrap();
    let got: Vec<(&str, usize, usize)> = ranking
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.direct.len(), e.indirect.len()))
        .collect();
    assert_eq!(got, [("s3", 2, 2), ("mailbox", 1, 2)]);
    assert_eq!(ranking.total, 4);
    assert_eq!(ranking.without_record, 0);
}

#[test]
fn duplicate_ids_use_the_first_result_and_missing_records_are_counted() {
    let mut rs = results(true);
    let first_total = stand_in_rank::rank(&rs).total;
    // 同じ id が重なったら最初の判定だけを使う。後の判定は、記録が無くても数えない。
    let mut dup = rs[0].clone();
    dup.fidelity = None;
    rs.push(dup);
    let r = stand_in_rank::rank(&rs);
    assert_eq!(r.total, first_total);
    assert_eq!(r.without_record, 0);
    // 再現度の記録が無い判定（コンテナを使わない試行を含む）は without_record に数える。
    let none: CheckResult = serde_json::from_value(
        serde_json::json!({"id": "c-old", "observed": "pass", "detail": "x"}),
    )
    .unwrap();
    rs.push(none);
    let r = stand_in_rank::rank(&rs);
    assert_eq!(r.total, first_total);
    assert_eq!(r.without_record, 1);
}
