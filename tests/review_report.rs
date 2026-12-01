//! 確認資料（JSON・HTML）に出す、判定条件ごとの再現度（#258）。Docker・ネットワークは使わない。架空のデータのみ。
mod support;
use mugiurushi::{
    fidelity::{Fidelity, Origin, ServiceFidelity, Summary},
    review_report, stand_in_rank,
    trial::SummaryItem,
    workspace::*,
};
use std::path::PathBuf;

struct Case(PathBuf);
impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn case() -> Case {
    let root = mugiurushi::recording::new_run_directory(
        &std::env::temp_dir().join("mugiurushi-review-fidelity"),
    )
    .unwrap()
    .0;
    let path = root.join("case");
    initialize(&path, support::workspace(), "作成者", "試験").unwrap();
    support::import_pass(&path);
    Case(path)
}

fn item(id: &str, summary: Option<Summary>, label: &str) -> SummaryItem {
    serde_json::from_value(serde_json::json!({
        "id": id, "scope": format!("範囲-{id}"), "source": "x", "expected": "e", "observed": "pass",
        "observed_label": "期待どおり", "detail": "",
        "fidelity": label, "fidelity_summary": summary
    }))
    .unwrap()
}

fn service(name: &str, fidelity: Fidelity, origin: Origin, detail: &str) -> ServiceFidelity {
    ServiceFidelity {
        name: name.into(),
        fidelity,
        origin,
        kind: "other".into(),
        detail: detail.into(),
        aliases: vec![],
    }
}

fn report_with(items: &[SummaryItem], services: Vec<ServiceFidelity>) -> review_report::Report {
    let c = case();
    let mut report = review_report::build(load(&c.0).unwrap()).unwrap();
    let reference = report
        .checks
        .iter_mut()
        .flat_map(|c| c.references.iter_mut())
        .next()
        .expect("取り込んだ根拠がある");
    reference.observations = items
        .iter()
        .map(review_report::ReportObservation::from_item)
        .collect();
    reference.services = services;
    report
}

#[test]
fn json_and_html_distinguish_real_substitute_box_and_unspecified() {
    let items = [
        item("r", Some(Summary::Real), "経路のサービスは本物"),
        item("s", Some(Summary::Substitute), "代用のS3を経て観測した"),
        item("b", Some(Summary::Box), "箱のmailboxを経て観測した"),
        item("u", Some(Summary::Unspecified), "再現度の指定がない"),
        item("n", Some(Summary::NoService), "サービスを経ない"),
    ];
    let report = report_with(
        &items,
        vec![service(
            "store",
            Fidelity::Substitute,
            Origin::Platform,
            "合成の代用",
        )],
    );
    let value = serde_json::to_value(&report).unwrap();
    let reference = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["references"].as_array().unwrap())
        .next()
        .unwrap();
    let summaries: Vec<_> = reference["observations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["fidelity_summary"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        summaries,
        ["real", "substitute", "box", "unspecified", "no_service"]
    );
    assert_eq!(
        reference["observations"][1]["fidelity"],
        "代用のS3を経て観測した"
    );
    assert_eq!(reference["services"].as_array().unwrap().len(), 1);
    assert_eq!(reference["services"][0]["fidelity"], "substitute");

    let html = review_report::html(&report).unwrap();
    for text in [
        "再現度：本物",
        "再現度：代用を経た判定",
        "再現度：箱を経た判定",
        "再現度：指定なし",
        "再現度：サービスを経ない判定",
        "代用のS3を経て観測した",
        "箱のmailboxを経て観測した",
        "サービスの再現度：store（代用）。出所：基盤が置いた。合成の代用",
    ] {
        assert!(html.contains(text), "{text}");
    }
    // サービスの再現度は、観測ごとではなく根拠ごとに1回。
    assert_eq!(html.matches("サービスの再現度：store").count(), 1);
}

#[test]
fn old_records_without_fidelity_are_reported_as_before() {
    let old = serde_json::from_value::<SummaryItem>(serde_json::json!({
        "id": "o", "scope": "範囲-o", "source": "x", "expected": "e", "observed": "pass",
        "observed_label": "期待どおり", "detail": ""
    }))
    .unwrap();
    let report = report_with(&[old], vec![]);
    let value = serde_json::to_value(&report).unwrap();
    let reference = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["references"].as_array().unwrap())
        .next()
        .unwrap();
    assert!(reference["observations"][0].get("fidelity").is_none());
    assert!(
        reference["observations"][0]
            .get("fidelity_summary")
            .is_none()
    );
    assert!(reference.get("services").is_none());
    let html = review_report::html(&report).unwrap();
    assert!(html.contains("範囲-o：期待どおり。観測元"));
    assert!(!html.contains("再現度："));
    // 取り込んだままの記録（再現度の項目なし）も作れる。
    let plain = review_report::build(load(&case().0).unwrap()).unwrap();
    assert!(!review_report::html(&plain).unwrap().contains("再現度："));
}

#[test]
fn html_escapes_service_names_and_details() {
    let report = report_with(
        &[item("s", Some(Summary::Box), "<b>箱</b>を経た")],
        vec![service(
            "<img src=x>",
            Fidelity::Box,
            Origin::Declared,
            "a&b<script>",
        )],
    );
    let html = review_report::html(&report).unwrap();
    assert!(html.contains("&lt;img src=x&gt;（箱）"));
    assert!(html.contains("a&amp;b&lt;script&gt;"));
    assert!(html.contains("&lt;b&gt;箱&lt;/b&gt;を経た"));
    assert!(!html.contains("<img src=x>"));
    assert!(!html.contains("<script>"));
}

/// 保存した根拠（evidence）の実行記録から `build` を通して、箱と代用の並びを確かめる（#260）。
fn stand_in(name: &str, fidelity: &str, aliases: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "name": name, "fidelity": fidelity, "origin": "platform", "kind": "box",
        "detail": "d", "aliases": aliases
    })
}

fn result_json(
    id: &str,
    observed: &str,
    summary: &str,
    causes: &[serde_json::Value],
) -> serde_json::Value {
    serde_json::json!({
        "id": id, "observed": observed, "detail": "x",
        "fidelity": {"summary": summary, "observed": causes, "configuration": [], "label": "箱を経た"}
    })
}

fn trace_with(
    manifest: &mugiurushi::model::Manifest,
    results: Vec<serde_json::Value>,
) -> mugiurushi::execution::ExecutionTrace {
    let checks: Vec<_> = results
        .iter()
        .map(|r| serde_json::json!({"id": r["id"], "scope": "保存", "method": "stdout", "expect": "contains", "text": "synthetic"}))
        .collect();
    serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "correlation": manifest.correlation,
        "recipe": {
            "schema_version": 1, "check_id": manifest.condition.id,
            "source": {"repository": "example/uploads", "commit": "0".repeat(40), "path": "app.py", "line": 1, "end_line": 1},
            "runtime": "node", "entrypoint": "app.py", "input": {},
            "criterion": {"assertion": "eel.trial", "subject": "upload"},
            "timeout_ms": manifest.timeout_ms,
            "trial": {"schema_version": 1, "fault": "normal", "checks": checks}
        },
        "tree": "a".repeat(40),
        "files": [{"path": "app.py", "blob": "b".repeat(40), "mode": "100644", "bytes": 1, "lines": 1}], "runtime_path": "", "runtime_version": "",
        "exit_code": 0, "timed_out": false, "output_limit": false, "snapshot_unchanged": true,
        "observations": [], "diagnostics": [], "mode": "local",
        "stdout_excerpt": "", "stderr_excerpt": "",
        "trial": {
            "test_value": "v", "fault": "normal", "fault_applied": "", "fault_effective": true,
            "readback": null, "state": null, "results": results
        }
    }))
    .unwrap()
}

fn built_from_evidence(results: Vec<serde_json::Value>) -> review_report::Report {
    let c = case();
    let mut w = load(&c.0).unwrap();
    w.evidence[0].manifest.mode = "pinned_execution".into();
    let trace = trace_with(&w.evidence[0].manifest, results);
    w.evidence[0].execution = Some(trace);
    w.evidence[0].reported = None;
    w.evidence[0].rule = Rule::ManualOnly;
    review_report::build(w).unwrap()
}

fn first_reference(value: &serde_json::Value) -> &serde_json::Value {
    value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["references"].as_array().unwrap())
        .next()
        .unwrap()
}

#[test]
fn ranking_reaches_json_and_html_through_build_and_is_escaped() {
    let hostile = stand_in("mailbox", "box", &["<i>mail</i>&co"]);
    let store = stand_in("store", "substitute", &[]);
    let results = vec![
        result_json("a", "pass", "mixed", &[hostile.clone(), store.clone()]),
        result_json("b", "not_observed", "box", std::slice::from_ref(&hostile)),
        result_json("c", "pass", "box", std::slice::from_ref(&hostile)),
    ];
    // 期待する並びは、判定の結果の集計（stand_in_rank::rank）と一致する。
    let parsed: Vec<mugiurushi::trial::CheckResult> =
        serde_json::from_value(serde_json::Value::Array(results.clone())).unwrap();
    let expected = stand_in_rank::rank(&parsed);
    assert_eq!(expected.entries[0].name, "mailbox");

    let report = built_from_evidence(results);
    let value = serde_json::to_value(&report).unwrap();
    let ranking = &first_reference(&value)["stand_in_ranking"];
    assert_eq!(*ranking, serde_json::to_value(&expected).unwrap());
    assert_eq!(ranking["entries"][0]["name"], "mailbox");
    assert_eq!(ranking["entries"][1]["name"], "store");
    assert_eq!(
        ranking["entries"][0]["direct"],
        serde_json::json!(["a", "b", "c"])
    );
    assert_eq!(ranking["entries"][0]["indirect"], serde_json::json!([]));
    assert_eq!(ranking["entries"][1]["direct"], serde_json::json!(["a"]));

    let html = review_report::html(&report).unwrap();
    assert!(html.contains("箱と代用の並び（本物になれば前提が外れる条件の数の順）"));
    assert!(html.contains("&lt;i&gt;mail&lt;/i&gt;&amp;co"));
    assert!(html.contains("観測の経路上で使った条件：3件（a、b、c）。</li>"));
    assert!(!html.contains("構成に含むだけの条件：0件"));
    assert!(!html.contains("。。"));
    assert!(!html.contains("（）"));
    assert!(html.contains("観測の経路上で使った条件：1件（a）"));
    assert!(html.contains(&format!(
        "mailbox（箱）：{}",
        mugiurushi_escape(&expected.entries[0].label)
    )));
    assert!(html.contains("条件の重要さの重みは付けていない"));
    assert!(!html.contains("<i>mail</i>"));
    assert!(html.find("mailbox（箱）").unwrap() < html.find("store（代用）").unwrap());
}

/// 試験用の最小のエスケープ（&, <, >）。本体の `escape` と同じ結果になるかを html の一致で確かめる。
fn mugiurushi_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[test]
fn records_without_fidelity_or_targets_have_no_ranking() {
    let old = serde_json::json!({"id": "o", "observed": "pass", "detail": "x"});
    let none = serde_json::json!({
        "id": "p", "observed": "pass", "detail": "x",
        "fidelity": {"summary": "real", "observed": [], "configuration": [], "label": "本物"}
    });
    for results in [vec![old], vec![none]] {
        let report = built_from_evidence(results);
        let value = serde_json::to_value(&report).unwrap();
        assert!(first_reference(&value).get("stand_in_ranking").is_none());
        assert!(
            !review_report::html(&report)
                .unwrap()
                .contains("箱と代用の並び")
        );
    }
}

#[test]
fn ranking_html_shows_indirect_and_missing_records_outside_the_list() {
    let store = stand_in("store", "substitute", &[]);
    let mut via_config = result_json("i", "pass", "through_configuration", &[]);
    via_config["fidelity"]["configuration"] = serde_json::json!([store.clone()]);
    let results = vec![
        result_json("d", "pass", "substitute", std::slice::from_ref(&store)),
        via_config,
        serde_json::json!({"id": "old", "observed": "pass", "detail": "x"}),
    ];
    let report = built_from_evidence(results);
    let ranking = serde_json::to_value(&report).unwrap();
    assert_eq!(
        first_reference(&ranking)["stand_in_ranking"]["without_record"],
        1
    );
    let html = review_report::html(&report).unwrap();
    assert!(html.contains("再現度の記録がなく数えなかった判定：1件。<ol>"));
    assert!(
        html.contains("観測の経路上で使った条件：1件（d）。構成に含むだけの条件：1件（i）。</li>")
    );
    assert!(!html.contains("<ol>再現度"));
}
