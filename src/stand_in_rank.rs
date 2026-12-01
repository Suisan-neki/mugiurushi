//! 判定できない・代用や箱を前提にした判定条件の数で、箱と代用を並べる（#260）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::fidelity::{Fidelity, Origin, ServiceFidelity, Summary};
use crate::trial::{CheckResult, Observed};

/// 箱・代用ごとの集計。並び順は `checks` の数の多い順、同数なら名前の順。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankEntry {
    pub name: String,
    pub fidelity: Fidelity,
    /// この箱・代用が原因に含まれる対象の判定条件の id（判定条件の順）。
    pub checks: Vec<String>,
    /// 何が分かれば、または何をすれば埋まるか。
    pub needed: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ranking {
    /// 対象の判定条件の数。
    pub total: usize,
    pub entries: Vec<RankEntry>,
    pub note: String,
}

fn is_stand_in(s: &ServiceFidelity) -> bool {
    matches!(s.fidelity, Fidelity::Substitute | Fidelity::Box)
}

/// 判定の原因になった箱・代用。観測の経路上を先に、名前で重複を除く。再現度の記録がなければ空。
pub fn causes(result: &CheckResult) -> Vec<ServiceFidelity> {
    let Some(f) = &result.fidelity else {
        return Vec::new();
    };
    let mut out: Vec<ServiceFidelity> = Vec::new();
    for s in f.observed.iter().chain(f.configuration.iter()) {
        if is_stand_in(s) && !out.iter().any(|o| o.name == s.name) {
            out.push(s.clone());
        }
    }
    out
}

fn is_target(result: &CheckResult, causes: &[ServiceFidelity]) -> bool {
    if causes.is_empty() {
        return false;
    }
    let Some(f) = &result.fidelity else {
        return false;
    };
    result.observed == Observed::NotObserved
        || matches!(
            f.summary,
            Summary::Substitute | Summary::Box | Summary::Mixed | Summary::ThroughConfiguration
        )
}

fn needed(s: &ServiceFidelity) -> String {
    match (s.origin, s.fidelity) {
        (Origin::Declared, f) => {
            let kind = if f == Fidelity::Box { "箱" } else { "代用" };
            format!(
                "レシピで{kind}と宣言した {} を、本物のサービスにすること",
                s.name
            )
        }
        (_, Fidelity::Box) => {
            let of = if s.aliases.is_empty() {
                String::new()
            } else {
                format!("（依存先 {} の代わりの箱）", s.aliases.join("・"))
            };
            format!(
                "{}{}の応答の形と、接続先の仕様。または本物の依存先につなげること",
                s.name, of
            )
        }
        _ => format!(
            "{} を本物（たとえば本物の S3）につないで確かめること。代用で確かめられない性質（保存データの暗号化、IAM など）は、本物でしか確かめられない",
            s.name
        ),
    }
}

pub fn rank(results: &[CheckResult]) -> Ranking {
    let note = "判定条件とその観測の経路上の箱・代用の対応（判定の再現度の記録）だけから数えた。条件の重要さの重みは付けていない。本物にしたときに判定できるようになるかは、試し直すまで分からない".to_string();
    // 名前 -> (代表の記録, 条件の id, 原因が自分だけでない条件の数)
    let mut map: BTreeMap<String, (ServiceFidelity, Vec<String>, usize)> = BTreeMap::new();
    let mut total = 0;
    for r in results {
        let cs = causes(r);
        if !is_target(r, &cs) {
            continue;
        }
        total += 1;
        for c in &cs {
            let e = map
                .entry(c.name.clone())
                .or_insert_with(|| (c.clone(), Vec::new(), 0));
            e.1.push(r.id.clone());
            if cs.len() > 1 {
                e.2 += 1;
            }
        }
    }
    let mut entries: Vec<RankEntry> = map
        .into_values()
        .map(|(s, checks, others)| {
            let needed = needed(&s);
            let mut label = format!(
                "{}が本物になれば、判定できない・代用や箱を前提にした条件{}件のうち{}件の、この依存による前提が外れる見込み。",
                s.name,
                total,
                checks.len()
            );
            if others > 0 {
                label.push_str(&format!(
                    "うち{others}件は、ほかの箱・代用も前提に含むので、この依存だけでは前提が残る。"
                ));
            }
            label.push_str(&needed);
            RankEntry {
                name: s.name,
                fidelity: s.fidelity,
                checks,
                needed,
                label,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        b.checks
            .len()
            .cmp(&a.checks.len())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ranking {
        total,
        entries,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn svc(name: &str, f: &str, origin: &str, aliases: &[&str]) -> serde_json::Value {
        json!({"name": name, "fidelity": f, "origin": origin, "kind": "k", "detail": "d", "aliases": aliases})
    }

    fn res(id: &str, obs: &str, summary: &str, observed: Vec<serde_json::Value>) -> CheckResult {
        serde_json::from_value(json!({
            "id": id, "observed": obs, "detail": "",
            "fidelity": {"summary": summary, "observed": observed, "configuration": [], "label": ""}
        }))
        .expect("CheckResult")
    }

    fn lab() -> serde_json::Value {
        svc("lab-api", "box", "platform", &["lab.example"])
    }
    fn bill() -> serde_json::Value {
        svc("billing-api", "box", "platform", &["bill.example"])
    }
    fn s3() -> serde_json::Value {
        svc("s3", "substitute", "platform", &[])
    }

    fn sample() -> Vec<CheckResult> {
        vec![
            res("a1", "not_observed", "box", vec![lab()]),
            res("a2", "pass", "box", vec![lab()]),
            res("a3", "fail", "box", vec![lab()]),
            res("m1", "not_observed", "mixed", vec![lab(), bill()]),
            res("b1", "pass", "box", vec![bill()]),
            res("s1", "pass", "substitute", vec![s3()]),
        ]
    }

    #[test]
    fn ranks_by_count() {
        let r = rank(&sample());
        assert_eq!(r.total, 6);
        let names: Vec<_> = r.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["lab-api", "billing-api", "s3"]);
        assert_eq!(r.entries[0].checks, ["a1", "a2", "a3", "m1"]);
        assert_eq!(r.entries[1].checks, ["m1", "b1"]);
        assert_eq!(r.entries[2].checks, ["s1"]);
        assert!(r.entries[0].label.contains("条件6件のうち4件"));
        assert!(
            r.entries[0]
                .label
                .contains("うち1件は、ほかの箱・代用も前提に含む")
        );
        assert!(!r.entries[2].label.contains("ほかの箱"));
        assert!(r.entries[0].label.contains("見込み"));
        assert!(r.note.contains("重みは付けていない"));
    }

    #[test]
    fn tie_breaks_by_name() {
        let rs = vec![
            res("x", "pass", "box", vec![bill()]),
            res("y", "pass", "box", vec![lab()]),
        ];
        let r = rank(&rs);
        assert_eq!(r.entries[0].name, "billing-api");
        assert_eq!(r.entries[1].name, "lab-api");
    }

    #[test]
    fn ignores_non_causes() {
        let old: CheckResult =
            serde_json::from_value(json!({"id": "o", "observed": "not_observed", "detail": ""}))
                .unwrap();
        assert!(causes(&old).is_empty());
        let rs = vec![
            res("n", "not_observed", "no_service", vec![]),
            old,
            res(
                "r",
                "pass",
                "real",
                vec![svc("db", "real", "platform", &[])],
            ),
            res(
                "u",
                "pass",
                "unspecified",
                vec![svc("x", "unspecified", "unspecified", &[])],
            ),
            res("ns", "not_observed", "no_service", vec![]),
        ];
        let r = rank(&rs);
        assert_eq!(r.total, 0);
        assert!(r.entries.is_empty());
        assert!(!r.note.is_empty());
    }

    #[test]
    fn needed_texts() {
        let rs = vec![
            res("a", "pass", "box", vec![lab()]),
            res("b", "pass", "box", vec![svc("nb", "box", "platform", &[])]),
            res("c", "pass", "box", vec![svc("db", "box", "declared", &[])]),
            res(
                "d",
                "pass",
                "substitute",
                vec![svc("sx", "substitute", "declared", &[])],
            ),
            res("e", "pass", "substitute", vec![s3()]),
        ];
        let r = rank(&rs);
        let get = |n: &str| {
            r.entries
                .iter()
                .find(|e| e.name == n)
                .unwrap()
                .needed
                .clone()
        };
        assert_eq!(
            get("lab-api"),
            "lab-api（依存先 lab.example の代わりの箱）の応答の形と、接続先の仕様。または本物の依存先につなげること"
        );
        assert_eq!(
            get("nb"),
            "nbの応答の形と、接続先の仕様。または本物の依存先につなげること"
        );
        assert_eq!(
            get("db"),
            "レシピで箱と宣言した db を、本物のサービスにすること"
        );
        assert_eq!(
            get("sx"),
            "レシピで代用と宣言した sx を、本物のサービスにすること"
        );
        assert!(get("s3").contains("本物の S3"));
    }

    #[test]
    fn configuration_counts_and_dedups() {
        let mut r = res("t", "pass", "through_configuration", vec![lab()]);
        r.fidelity.as_mut().unwrap().configuration =
            serde_json::from_value(json!([lab(), s3()])).unwrap();
        let c = causes(&r);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "lab-api");
        assert_eq!(rank(&[r]).total, 1);
    }

    #[test]
    fn serde_round_trip() {
        let r = rank(&sample());
        let s = serde_json::to_string(&r).unwrap();
        let back: Ranking = serde_json::from_str(&s).unwrap();
        assert_eq!(r, back);
    }
}
