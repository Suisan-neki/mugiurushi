//! 判定できない・代用や箱を前提にした判定条件の数で、箱と代用を並べる（#260）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::fidelity::{Fidelity, Origin, ServiceFidelity, Summary};
use crate::trial::{CheckResult, Observed};

/// 箱・代用ごとの集計。並び順は `direct` の数、`indirect` の数の多い順、同数なら名前の順。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankEntry {
    pub name: String,
    pub fidelity: Fidelity,
    /// この箱・代用が原因に含まれる対象の判定条件の id（判定条件の順）。`direct` と `indirect` を合わせたもの。
    pub checks: Vec<String>,
    /// 何が分かれば、または何をすれば埋まるか。
    pub needed: String,
    pub label: String,
    /// この箱・代用を観測の経路上で使った（`observed` にある）条件の id。
    /// 経路の外の構成に含まれるだけの条件と区別するために足した。古い保存データにはないので既定は空。
    #[serde(default)]
    pub direct: Vec<String>,
    /// 観測の経路にはなく、試行の構成（`configuration`）にだけある条件の id。
    /// `for_check` は観測していない箱・代用をすべて構成に入れるので、`direct` と分けて数える。
    #[serde(default)]
    pub indirect: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ranking {
    /// 対象の判定条件の数。
    pub total: usize,
    pub entries: Vec<RankEntry>,
    pub note: String,
    /// 再現度の記録がなく、数えなかった判定の数。古い記録のほか、コンテナを使わない試行の判定も含む
    /// （再現度の記録はコンテナを使う試行にしかない）。古い記録だけのときに「対象がない」と区別するために足した。
    /// 古い保存データにはないので既定は 0。
    #[serde(default)]
    pub without_record: usize,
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
            if s.aliases.is_empty() {
                format!(
                    "{} の応答の形と、接続先の仕様。または本物の依存先につなげること",
                    s.name
                )
            } else {
                format!(
                    "{}（依存先 {} の代わりの箱）の応答の形と、接続先の仕様。または本物の依存先につなげること",
                    s.name,
                    s.aliases.join("、")
                )
            }
        }
        _ => format!(
            "{} を本物（たとえば本物の S3）につないで確かめること。保存データの暗号化や IAM などは、代用での判定には含まれていない",
            s.name
        ),
    }
}

#[derive(Default)]
struct Acc {
    service: Option<ServiceFidelity>,
    direct: Vec<String>,
    indirect: Vec<String>,
    /// direct のうち、観測の経路上（observed）にほかの箱・代用もある条件の数。configuration にだけある分は数えない。
    direct_shared: usize,
}

fn label(name: &str, total: usize, a: &Acc, needed: &str) -> String {
    let d = a.direct.len();
    let i = a.indirect.len();
    let mut out = String::new();
    if d > 0 {
        out.push_str(&format!(
            "{name}が本物になれば、判定できない、または代用・箱を前提にした条件{total}件のうち、{name}を観測に使った{d}件から、{name}による前提が外れる"
        ));
        if a.direct_shared > 0 {
            out.push_str(&format!(
                "（うち{}件はほかの箱・代用も前提に含むので、前提が残る）",
                a.direct_shared
            ));
        }
        out.push_str("。それで判定できるようになるかは、試し直すまで分からない。");
    } else {
        out.push_str(&format!(
            "判定できない、または代用・箱を前提にした条件{total}件のうち、{name}を観測に使った条件はない。"
        ));
    }
    if i > 0 {
        out.push_str(&format!(
            "ほかに、{name}を試行の構成に含むだけの条件が{i}件あり、これらは{name}に依存した可能性があるだけである。"
        ));
    }
    out.push_str(needed);
    out.push('。');
    out
}

/// 1つの試行の判定の結果を渡す。複数の試行を混ぜると、箱・代用の対応が試行ごとに違うので数えられない。
/// 同じ id の判定が重ねて来たときは、最初に現れた1回だけを使い、順序も最初の位置にする。
/// 最初の判定に再現度の記録がなく後の判定にある場合も、最初の判定を使う（`without_record` に数える）。
/// 同じ名前の箱・代用の記録が食い違うときは、最初に現れた記録を使う。
/// 再現度の記録がない判定は数えず、`without_record` に数える（古い記録と、コンテナを使わない試行の判定）。
pub fn rank(results: &[CheckResult]) -> Ranking {
    let note = "判定条件とその観測の経路上の箱・代用の対応（判定の再現度の記録）だけから数えた。条件の重要さの重みは付けていない。再現度の記録がない判定（古い記録、コンテナを使わない試行）は数えていない。本物にしたときに判定できるようになるかは、試し直すまで分からない。".to_string();
    let mut order: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, r) in results.iter().enumerate() {
        order.entry(r.id.as_str()).or_insert(i);
    }
    let mut map: BTreeMap<String, Acc> = BTreeMap::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut total = 0;
    let mut without_record = 0;
    for r in results {
        if !seen.insert(r.id.as_str()) {
            continue;
        }
        let Some(f) = &r.fidelity else {
            without_record += 1;
            continue;
        };
        let cs = causes(r);
        let mut observed_names: Vec<&str> = f
            .observed
            .iter()
            .filter(|s| is_stand_in(s))
            .map(|s| s.name.as_str())
            .collect();
        observed_names.sort_unstable();
        observed_names.dedup();
        let observed_stand_ins = observed_names.len();
        if !is_target(r, &cs) {
            continue;
        }
        total += 1;
        for c in &cs {
            let a = map.entry(c.name.clone()).or_default();
            if a.service.is_none() {
                a.service = Some(c.clone());
            }
            if f.observed.iter().any(|o| o.name == c.name) {
                a.direct.push(r.id.clone());
                if observed_stand_ins > 1 {
                    a.direct_shared += 1;
                }
            } else {
                a.indirect.push(r.id.clone());
            }
        }
    }
    let mut entries: Vec<RankEntry> = map
        .into_iter()
        .filter_map(|(name, a)| {
            let s = a.service.clone()?;
            let needed = needed(&s);
            let label = label(&name, total, &a, &needed);
            let mut checks: Vec<String> =
                a.direct.iter().chain(a.indirect.iter()).cloned().collect();
            checks.sort_by_key(|id| order.get(id.as_str()).copied().unwrap_or(usize::MAX));
            Some(RankEntry {
                name,
                fidelity: s.fidelity,
                checks,
                needed,
                label,
                direct: a.direct,
                indirect: a.indirect,
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.direct
            .len()
            .cmp(&a.direct.len())
            .then_with(|| b.indirect.len().cmp(&a.indirect.len()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ranking {
        total,
        entries,
        note,
        without_record,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn svc(name: &str, f: &str, origin: &str, aliases: &[&str]) -> serde_json::Value {
        json!({"name": name, "fidelity": f, "origin": origin, "kind": "k", "detail": "d", "aliases": aliases})
    }

    fn res_cfg(
        id: &str,
        obs: &str,
        summary: &str,
        observed: Vec<serde_json::Value>,
        configuration: Vec<serde_json::Value>,
    ) -> CheckResult {
        serde_json::from_value(json!({
            "id": id, "observed": obs, "detail": "",
            "fidelity": {"summary": summary, "observed": observed, "configuration": configuration, "label": ""}
        }))
        .expect("CheckResult")
    }

    fn res(id: &str, obs: &str, summary: &str, observed: Vec<serde_json::Value>) -> CheckResult {
        res_cfg(id, obs, summary, observed, vec![])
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

    /// `for_check` が出す形：観測していない箱・代用はすべて configuration に入る。
    fn realistic() -> Vec<CheckResult> {
        let others = |obs: &serde_json::Value| -> Vec<serde_json::Value> {
            [lab(), bill(), s3()]
                .into_iter()
                .filter(|s| s["name"] != obs["name"])
                .collect()
        };
        vec![
            res_cfg(
                "a1",
                "pass",
                "through_configuration",
                vec![],
                vec![lab(), bill(), s3()],
            ),
            res_cfg("a2", "pass", "box", vec![lab()], others(&lab())),
            res_cfg("a3", "fail", "box", vec![lab()], others(&lab())),
            res_cfg("a4", "not_observed", "box", vec![lab()], others(&lab())),
            res_cfg("b1", "pass", "box", vec![bill()], others(&bill())),
        ]
    }

    #[test]
    fn ranks_direct_before_indirect() {
        let r = rank(&realistic());
        assert_eq!(r.total, 5);
        let names: Vec<_> = r.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["lab-api", "billing-api", "s3"]);
        assert_eq!(r.entries[0].direct, ["a2", "a3", "a4"]);
        assert_eq!(r.entries[0].indirect, ["a1", "b1"]);
        assert_eq!(r.entries[0].checks, ["a1", "a2", "a3", "a4", "b1"]);
        assert_eq!(r.entries[1].direct, ["b1"]);
        assert_eq!(r.entries[1].indirect, ["a1", "a2", "a3", "a4"]);
        assert!(r.entries[2].direct.is_empty());
        assert_eq!(r.entries[2].indirect.len(), 5);
        let l = &r.entries[0].label;
        assert!(l.contains("条件5件のうち、lab-apiを観測に使った3件から"));
        assert!(!l.contains("前提が残る"));
        assert!(l.contains("構成に含むだけの条件が2件あり"));
        assert!(l.ends_with("。"));
        assert!(!l.contains("見込み"));
        assert!(r.entries[2].label.contains("観測に使った条件はない"));
        assert!(r.note.contains("重みは付けていない"));
        assert!(
            r.note
                .contains("記録がない判定（古い記録、コンテナを使わない試行）は数えていない")
        );
    }

    #[test]
    fn shared_count_uses_observed_only() {
        let r = rank(&[
            res_cfg("p", "pass", "mixed", vec![lab(), bill()], vec![]),
            res_cfg("q", "pass", "box", vec![lab()], vec![bill()]),
        ]);
        let e = &r.entries[0];
        assert_eq!(e.name, "lab-api");
        assert!(e.label.contains("観測に使った2件から"));
        assert!(
            e.label
                .contains("うち1件はほかの箱・代用も前提に含むので、前提が残る")
        );
    }

    #[test]
    fn single_cause_has_no_shared_note() {
        let r = rank(&[res("x", "pass", "box", vec![lab()])]);
        assert_eq!(r.entries[0].direct, ["x"]);
        assert!(!r.entries[0].label.contains("前提が残る"));
        assert!(!r.entries[0].label.contains("構成に含むだけ"));
    }

    #[test]
    fn order_is_deterministic_for_ties() {
        // direct・indirect とも同数。名前の昇順（billing-api が先）を決め手にする。
        let rs = vec![
            res("x", "pass", "box", vec![lab()]),
            res("y", "pass", "box", vec![bill()]),
        ];
        let r = rank(&rs);
        assert_eq!(r.entries[0].name, "billing-api");
        // 逆順の入力でも同じ。
        let rs2 = vec![
            res("y", "pass", "box", vec![bill()]),
            res("x", "pass", "box", vec![lab()]),
        ];
        assert_eq!(rank(&rs2).entries[0].name, "billing-api");
        // 集計の BTreeMap が名前の昇順なので、名前での比較を外しても結果は変わらない。
        // この試験は、同数のときの順序が入力の順に左右されないことを確かめる。
        let z = svc("zeta", "box", "platform", &[]);
        let a = svc("alpha", "box", "platform", &[]);
        let r = rank(&[
            res("p", "pass", "box", vec![z]),
            res("q", "pass", "box", vec![a]),
        ]);
        assert_eq!(r.entries[0].name, "alpha");
        // direct が少なくても indirect が多ければ後ろにはならない（direct が先）。
        let r = rank(&[
            res_cfg("m", "pass", "box", vec![lab()], vec![s3()]),
            res_cfg("n", "pass", "box", vec![bill()], vec![s3()]),
            res_cfg("o", "pass", "box", vec![bill()], vec![s3()]),
        ]);
        assert_eq!(r.entries[0].name, "billing-api");
    }

    #[test]
    fn indirect_count_breaks_direct_tie() {
        // direct は 0 件ずつ。indirect の多い方（s3）が、名前順で先の billing-api より前に来る。
        let r = rank(&[
            res_cfg("k1", "pass", "through_configuration", vec![], vec![s3()]),
            res_cfg(
                "k2",
                "pass",
                "through_configuration",
                vec![],
                vec![s3(), bill()],
            ),
        ]);
        let names: Vec<_> = r.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["s3", "billing-api"]);
    }

    #[test]
    fn ignores_non_causes_and_counts_without_record() {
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
        ];
        let r = rank(&rs);
        assert_eq!(r.total, 0);
        assert!(r.entries.is_empty());
        assert_eq!(r.without_record, 1);
        assert!(!r.note.is_empty());
    }

    #[test]
    fn not_observed_alone_makes_target() {
        // summary が real でも、原因があり not_observed なら対象になる。
        let mut r = res("z", "not_observed", "real", vec![lab()]);
        r.fidelity.as_mut().unwrap().summary = Summary::Real;
        assert_eq!(rank(&[r.clone()]).total, 1);
        r.observed = Observed::Pass;
        assert_eq!(rank(&[r]).total, 0);
    }

    #[test]
    fn duplicate_ids_counted_once() {
        let r = rank(&[
            res("d", "pass", "box", vec![lab()]),
            res("d", "pass", "box", vec![lab()]),
        ]);
        assert_eq!(r.total, 1);
        assert_eq!(r.entries[0].checks, ["d"]);
    }

    #[test]
    fn duplicate_ids_keep_first_position() {
        let r = rank(&[
            res("d", "pass", "box", vec![lab()]),
            res("e", "pass", "box", vec![lab()]),
            res("d", "pass", "box", vec![lab()]),
        ]);
        assert_eq!(r.entries[0].checks, ["d", "e"]);
        assert_eq!(r.total, 2);
    }

    #[test]
    fn needed_texts() {
        let rs = vec![
            res("a", "pass", "box", vec![lab()]),
            res(
                "b",
                "pass",
                "box",
                vec![svc("nb", "box", "platform", &["x.example", "y.example"])],
            ),
            res("b2", "pass", "box", vec![svc("nc", "box", "platform", &[])]),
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
        assert!(get("nb").contains("依存先 x.example、y.example の代わりの箱"));
        assert_eq!(
            get("nc"),
            "nc の応答の形と、接続先の仕様。または本物の依存先につなげること"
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
        assert!(get("s3").contains("代用での判定には含まれていない"));
        assert!(!get("s3").contains("本物でしか"));
    }

    #[test]
    fn observed_comes_before_configuration_in_causes() {
        let r = res_cfg("t", "pass", "box", vec![bill()], vec![lab(), bill(), s3()]);
        let names: Vec<_> = causes(&r).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["billing-api", "lab-api", "s3"]);
    }

    #[test]
    fn serde_round_trip_and_old_data() {
        let r = rank(&realistic());
        let s = serde_json::to_string(&r).unwrap();
        let back: Ranking = serde_json::from_str(&s).unwrap();
        assert_eq!(r, back);
        let mut v: serde_json::Value = serde_json::from_str(&s).unwrap();
        v.as_object_mut().unwrap().remove("without_record");
        for e in v["entries"].as_array_mut().unwrap() {
            e.as_object_mut().unwrap().remove("direct");
            e.as_object_mut().unwrap().remove("indirect");
        }
        let old: Ranking = serde_json::from_value(v).unwrap();
        assert_eq!(old.without_record, 0);
        assert!(old.entries[0].direct.is_empty());
    }
}
