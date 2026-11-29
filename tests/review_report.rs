//! 確認資料（JSON・HTML）に出す、判定条件ごとの再現度（#258）。Docker・ネットワークは使わない。架空のデータのみ。
mod support;
use mugiurushi::{
    fidelity::{Fidelity, Origin, ServiceFidelity, Summary},
    review_report,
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
