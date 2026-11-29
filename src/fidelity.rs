//! 判定の再現度。観測の経路上のサービスが本物・代用・箱のどれだったかを、実行の記録から決める（#258）。
//!
//! 外部への入出力はない。代用と箱は基盤が起動したものなので基盤が決める（origin: platform）。
//! レシピに書いた対象は、レシピの指定を記録する（origin: declared）。指定のないものは
//! 「指定なし」として記録し、本物とは断定しない（利用者の判断、2026-11-29）。

use serde::{Deserialize, Serialize};

use crate::boxes::BoxSpec;
use crate::container::ServiceRole;
use crate::substitute::{MOTO_IMAGE, Substitute};
use crate::trial::{CheckMethod, TrialCheck};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fidelity {
    Real,
    Substitute,
    Box,
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Declared,
    Platform,
    Unspecified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceFidelity {
    pub name: String,
    pub fidelity: Fidelity,
    pub origin: Origin,
    /// app・database・other・s3・box。
    pub kind: String,
    pub detail: String,
    /// 箱が受ける依存先の名前。ラベルに依存先を示すために持つ。
    /// 項目を足す前の古い記録にはないので、欠けていれば空として読む。
    #[serde(default)]
    pub aliases: Vec<String>,
}

/// レシピに書いたサービス。`fidelity` はレシピの指定（なければ None）。
pub struct Declared<'a> {
    pub name: &'a str,
    pub role: ServiceRole,
    pub fidelity: Option<Fidelity>,
}

fn role_kind(role: ServiceRole) -> &'static str {
    match role {
        ServiceRole::App => "app",
        ServiceRole::Database => "database",
        ServiceRole::Other => "other",
    }
}

/// 実行の記録に残す、サービスごとの再現度。順序は declared、代用、箱。
/// 同じ名前が基盤の記録にもあるときは、基盤の記録を優先する。
pub fn services(
    declared: &[Declared],
    substitutes: &[Substitute],
    boxes: &[BoxSpec],
) -> Vec<ServiceFidelity> {
    let platform =
        |n: &str| substitutes.iter().any(|s| s.service == n) || boxes.iter().any(|b| b.name == n);
    let mut out = Vec::new();
    for d in declared.iter().filter(|d| !platform(d.name)) {
        let (fidelity, origin, detail) = match d.fidelity {
            Some(Fidelity::Real) => (Fidelity::Real, Origin::Declared, "レシピで本物と指定した"),
            Some(Fidelity::Substitute) => (
                Fidelity::Substitute,
                Origin::Declared,
                "レシピで代用と指定した。基盤が置いた代用ではない",
            ),
            Some(Fidelity::Box) => (
                Fidelity::Box,
                Origin::Declared,
                "レシピで箱と指定した。基盤が置いた箱ではない",
            ),
            Some(Fidelity::Unspecified) => (
                Fidelity::Unspecified,
                Origin::Declared,
                "レシピで再現度を指定なしとした。本物とは断定しない",
            ),
            None => (
                Fidelity::Unspecified,
                Origin::Unspecified,
                "再現度の指定なし。レシピの対象をそのまま動かした",
            ),
        };
        out.push(ServiceFidelity {
            name: d.name.to_string(),
            fidelity,
            origin,
            kind: role_kind(d.role).to_string(),
            detail: detail.to_string(),
            aliases: Vec::new(),
        });
    }
    for s in substitutes {
        out.push(ServiceFidelity {
            name: s.service.clone(),
            fidelity: Fidelity::Substitute,
            origin: Origin::Platform,
            kind: "s3".to_string(),
            detail: format!("S3 を moto（{MOTO_IMAGE}）で代用した。本物の S3 ではない"),
            aliases: Vec::new(),
        });
    }
    for b in boxes {
        out.push(ServiceFidelity {
            name: b.name.clone(),
            fidelity: Fidelity::Box,
            origin: Origin::Platform,
            kind: "box".to_string(),
            detail: format!(
                "依存先 {} を箱で受けた。応答は宣言した応答で、本物の依存先の応答ではない",
                b.aliases.join("、")
            ),
            aliases: b.aliases.clone(),
        });
    }
    out
}

/// 判定条件の観測に使うサービスの名前。services に無い名前は出さない。
pub fn observed(
    check: &TrialCheck,
    services: &[ServiceFidelity],
    substitutes: &[Substitute],
) -> Vec<String> {
    let target = check.target.as_deref();
    let names_of = |pred: &dyn Fn(&ServiceFidelity) -> bool| -> Vec<String> {
        services
            .iter()
            .filter(|s| pred(s))
            .map(|s| s.name.clone())
            .collect()
    };
    match check.method {
        CheckMethod::ExitCode
        | CheckMethod::Stdout
        | CheckMethod::Stderr
        | CheckMethod::StoredFile
        | CheckMethod::ReadbackOutput
        | CheckMethod::ServerOutput => Vec::new(),
        CheckMethod::ContainerLog => match target {
            Some(t) => names_of(&|s| s.name == t),
            None => names_of(&|s| s.origin != Origin::Platform),
        },
        CheckMethod::DatabaseQuery | CheckMethod::DatabaseRows | CheckMethod::DatabaseRelation => {
            names_of(&|s| s.kind == "database")
        }
        CheckMethod::BrowserText
        | CheckMethod::BrowserResponse
        | CheckMethod::BrowserCanvas
        | CheckMethod::BrowserAttribute
        | CheckMethod::BrowserHeader
        | CheckMethod::ServerHttp => {
            let apps = names_of(&|s| s.kind == "app");
            match target {
                Some(t) if apps.iter().any(|n| n == t) => vec![t.to_string()],
                _ => apps,
            }
        }
        CheckMethod::ObjectStorage => {
            let hit: Vec<&str> = substitutes
                .iter()
                .filter(|s| target.is_none_or(|t| s.buckets.iter().any(|b| b == t)))
                .map(|s| s.service.as_str())
                .collect();
            names_of(&|s| s.kind == "s3" && hit.contains(&s.name.as_str()))
        }
        CheckMethod::BoxReceived => {
            names_of(&|s| s.kind == "box" && target.is_none_or(|t| s.name == t))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Summary {
    Real,
    Unspecified,
    Substitute,
    Box,
    Mixed,
    ThroughConfiguration,
    NoService,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFidelity {
    pub summary: Summary,
    /// 観測の経路上のサービス。
    pub observed: Vec<ServiceFidelity>,
    /// 観測の経路の外だが、試行の構成に含まれる代用・箱。
    pub configuration: Vec<ServiceFidelity>,
    pub label: String,
}

fn is_stand_in(s: &ServiceFidelity) -> bool {
    matches!(s.fidelity, Fidelity::Substitute | Fidelity::Box)
}

pub fn for_check(
    check: &TrialCheck,
    services: &[ServiceFidelity],
    substitutes: &[Substitute],
) -> CheckFidelity {
    let names = observed(check, services, substitutes);
    let obs: Vec<ServiceFidelity> = services
        .iter()
        .filter(|s| names.contains(&s.name))
        .cloned()
        .collect();
    let configuration: Vec<ServiceFidelity> = services
        .iter()
        .filter(|s| is_stand_in(s) && !names.contains(&s.name))
        .cloned()
        .collect();
    let has = |f: Fidelity| obs.iter().any(|s| s.fidelity == f);
    let through = !configuration.is_empty();
    let summary = if obs.is_empty() {
        if through {
            Summary::ThroughConfiguration
        } else {
            Summary::NoService
        }
    } else if has(Fidelity::Box) && has(Fidelity::Substitute) {
        Summary::Mixed
    } else if has(Fidelity::Box) {
        Summary::Box
    } else if has(Fidelity::Substitute) {
        Summary::Substitute
    } else if through {
        Summary::ThroughConfiguration
    } else if has(Fidelity::Unspecified) {
        Summary::Unspecified
    } else {
        Summary::Real
    };
    let label = label(summary, &obs, &configuration);
    CheckFidelity {
        summary,
        observed: obs,
        configuration,
        label,
    }
}

fn join_names<'a>(it: impl Iterator<Item = &'a ServiceFidelity>) -> String {
    it.map(|s| s.name.as_str()).collect::<Vec<_>>().join("、")
}

fn join_refs(list: &[&ServiceFidelity]) -> String {
    list.iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join("、")
}

fn substitute_text(list: &[&ServiceFidelity]) -> String {
    let names = list
        .iter()
        .map(|s| s.name.as_str())
        .collect::<Vec<_>>()
        .join("、");
    format!("{names}（S3）を仮想S3（moto）で代用した構成")
}

fn box_text(list: &[&ServiceFidelity]) -> String {
    let parts: Vec<String> = list
        .iter()
        .map(|s| {
            if s.aliases.is_empty() {
                format!("{}（依存先の代わりの箱）", s.name)
            } else {
                format!("{}（依存先 {} の代わりの箱）", s.name, s.aliases.join("、"))
            }
        })
        .collect();
    format!("{}が受けた要求・返した応答を前提にした", parts.join("、"))
}

/// 表示用の文。代用や箱を経た判定を、本物の観測と区別して読めるようにする。
pub fn label(
    summary: Summary,
    observed: &[ServiceFidelity],
    configuration: &[ServiceFidelity],
) -> String {
    let of = |f: Fidelity| -> Vec<&ServiceFidelity> {
        observed.iter().filter(|s| s.fidelity == f).collect()
    };
    match summary {
        Summary::Real => format!(
            "観測に使ったサービス（{}）は、レシピで本物と指定したもの",
            join_names(observed.iter())
        ),
        Summary::Unspecified => {
            let real = of(Fidelity::Real);
            let un = of(Fidelity::Unspecified);
            if real.is_empty() {
                format!(
                    "観測に使ったサービス（{}）の再現度は指定されていない",
                    join_refs(&un)
                )
            } else {
                format!(
                    "本物と指定したサービス（{}）と、再現度の指定のないサービス（{}）を観測に使った",
                    join_refs(&real),
                    join_refs(&un)
                )
            }
        }
        Summary::Substitute | Summary::Box | Summary::Mixed => {
            let placed = |f: Fidelity| -> Vec<&ServiceFidelity> {
                of(f)
                    .into_iter()
                    .filter(|s| s.origin == Origin::Platform)
                    .collect()
            };
            let declared: Vec<&ServiceFidelity> = observed
                .iter()
                .filter(|s| is_stand_in(s) && s.origin != Origin::Platform)
                .collect();
            let (ps, pb) = (placed(Fidelity::Substitute), placed(Fidelity::Box));
            let mut parts = Vec::new();
            match (ps.is_empty(), pb.is_empty()) {
                (false, false) => parts.push(format!(
                    "この判定は、{}での結果であり、{}結果でもある",
                    substitute_text(&ps),
                    box_text(&pb)
                )),
                (false, true) => {
                    parts.push(format!("この判定は、{}での結果", substitute_text(&ps)))
                }
                (true, false) => parts.push(format!("この判定は、{}結果", box_text(&pb))),
                (true, true) => {}
            }
            if !declared.is_empty() {
                let has_sub = declared.iter().any(|s| s.fidelity == Fidelity::Substitute);
                let has_box = declared.iter().any(|s| s.fidelity == Fidelity::Box);
                let what = match (has_sub, has_box) {
                    (true, true) => "代用・箱",
                    (true, false) => "代用",
                    _ => "箱",
                };
                parts.push(format!(
                    "{}はレシピで{what}と宣言したサービス。基盤が置いたものではない",
                    join_refs(&declared)
                ));
            }
            parts.join("。")
        }
        Summary::ThroughConfiguration => {
            let seen = if observed.is_empty() {
                "観測に使ったコンテナのサービスはないが".to_string()
            } else {
                format!("観測に使ったサービスは{}だが", join_names(observed.iter()))
            };
            let subs: Vec<&ServiceFidelity> = configuration
                .iter()
                .filter(|s| s.fidelity == Fidelity::Substitute)
                .collect();
            let boxes: Vec<&ServiceFidelity> = configuration
                .iter()
                .filter(|s| s.fidelity == Fidelity::Box)
                .collect();
            let mut inc = Vec::new();
            if !subs.is_empty() {
                inc.push(format!(
                    "代用（{}）",
                    subs.iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
            if !boxes.is_empty() {
                inc.push(format!(
                    "箱（{}）",
                    boxes
                        .iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join("、")
                ));
            }
            format!(
                "{seen}、試行の構成に{}を含む。対象の応答が代用・箱に依存した可能性がある",
                inc.join("・")
            )
        }
        Summary::NoService => {
            "コンテナのサービスを観測していない（対象プログラムの報告や保存先の読み出し）"
                .to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::substitute::SubstituteKind;

    fn check(method: &str, target: Option<&str>) -> TrialCheck {
        let mut v = serde_json::json!({
            "id": "c1", "scope": "s", "method": method, "expect": "contains"
        });
        if let Some(t) = target {
            v["target"] = serde_json::json!(t);
        }
        serde_json::from_value(v).expect("TrialCheck")
    }

    fn sub(name: &str, bucket: &str) -> Substitute {
        Substitute {
            kind: SubstituteKind::S3,
            service: name.into(),
            buckets: vec![bucket.into()],
        }
    }

    fn bx(name: &str, alias: &str) -> BoxSpec {
        serde_json::from_value(serde_json::json!({
            "name": name, "aliases": [alias], "protocol": "http"
        }))
        .expect("BoxSpec")
    }

    fn decl(name: &str, role: ServiceRole, f: Option<Fidelity>) -> Declared<'_> {
        Declared {
            name,
            role,
            fidelity: f,
        }
    }

    fn all() -> Vec<ServiceFidelity> {
        services(
            &[
                decl("web", ServiceRole::App, Some(Fidelity::Real)),
                decl("db", ServiceRole::Database, None),
            ],
            &[sub("s3mock", "photos")],
            &[bx("pay-box", "pay.example.test")],
        )
    }

    #[test]
    fn services_cover_each_case() {
        let s = all();
        assert_eq!(s.len(), 4);
        assert_eq!(
            (s[0].fidelity, s[0].origin),
            (Fidelity::Real, Origin::Declared)
        );
        assert_eq!(s[0].kind, "app");
        assert_eq!(
            (s[1].fidelity, s[1].origin),
            (Fidelity::Unspecified, Origin::Unspecified)
        );
        assert_eq!(s[1].kind, "database");
        assert_eq!(
            (s[2].fidelity, s[2].origin),
            (Fidelity::Substitute, Origin::Platform)
        );
        assert_eq!(s[2].kind, "s3");
        assert!(s[2].detail.contains("moto"));
        assert_eq!(
            (s[3].fidelity, s[3].origin),
            (Fidelity::Box, Origin::Platform)
        );
        assert_eq!(s[3].aliases, vec!["pay.example.test".to_string()]);
    }

    #[test]
    fn declared_substitute_is_recorded_as_declared() {
        let s = services(
            &[decl("x", ServiceRole::Other, Some(Fidelity::Box))],
            &[],
            &[],
        );
        assert_eq!(
            (s[0].fidelity, s[0].origin),
            (Fidelity::Box, Origin::Declared)
        );
        assert!(s[0].detail.contains("基盤が置いた箱ではない"));
    }

    #[test]
    fn platform_record_wins_on_name_clash() {
        let s = services(
            &[decl("s3mock", ServiceRole::Other, Some(Fidelity::Real))],
            &[sub("s3mock", "photos")],
            &[],
        );
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].origin, Origin::Platform);
    }

    #[test]
    fn observed_per_method() {
        let s = all();
        let subs = [sub("s3mock", "photos")];
        let o = |m, t| observed(&check(m, t), &s, &subs);
        for m in [
            "exit_code",
            "stdout",
            "stderr",
            "stored_file",
            "readback_output",
            "server_output",
        ] {
            assert!(o(m, None).is_empty(), "{m}");
        }
        assert_eq!(o("container_log", None), vec!["web", "db"]);
        assert_eq!(o("container_log", Some("db")), vec!["db"]);
        assert!(o("container_log", Some("nope")).is_empty());
        for m in ["database_query", "database_rows", "database_relation"] {
            assert_eq!(o(m, None), vec!["db"], "{m}");
        }
        for m in [
            "browser_text",
            "browser_response",
            "browser_canvas",
            "browser_attribute",
            "browser_header",
            "server_http",
        ] {
            assert_eq!(o(m, None), vec!["web"], "{m}");
            assert_eq!(o(m, Some("web")), vec!["web"], "{m}");
        }
        assert_eq!(o("object_storage", None), vec!["s3mock"]);
        assert_eq!(o("object_storage", Some("photos")), vec!["s3mock"]);
        assert!(o("object_storage", Some("other")).is_empty());
        assert_eq!(o("box_received", None), vec!["pay-box"]);
        assert_eq!(o("box_received", Some("pay-box")), vec!["pay-box"]);
        assert!(o("box_received", Some("zzz")).is_empty());
    }

    #[test]
    fn summary_cases() {
        let subs = [sub("s3mock", "photos")];
        let f = |m, t, s: &[ServiceFidelity]| for_check(&check(m, t), s, &subs);
        let all = all();
        let real_only = services(
            &[decl("web", ServiceRole::App, Some(Fidelity::Real))],
            &[],
            &[],
        );
        let unspec = services(&[decl("db", ServiceRole::Database, None)], &[], &[]);
        assert_eq!(f("exit_code", None, &real_only).summary, Summary::NoService);
        assert_eq!(
            f("exit_code", None, &all).summary,
            Summary::ThroughConfiguration
        );
        assert_eq!(f("browser_text", None, &real_only).summary, Summary::Real);
        assert_eq!(
            f("database_query", None, &unspec).summary,
            Summary::Unspecified
        );
        assert_eq!(
            f("browser_text", None, &all).summary,
            Summary::ThroughConfiguration
        );
        assert_eq!(f("object_storage", None, &all).summary, Summary::Substitute);
        assert_eq!(f("box_received", None, &all).summary, Summary::Box);
        let r = f("object_storage", None, &all);
        assert_eq!(r.configuration.len(), 1);
        assert_eq!(r.configuration[0].name, "pay-box");
        // 宣言の代用と箱が観測に両方ある場合は Mixed。
        let mixed = services(
            &[
                decl("web", ServiceRole::App, Some(Fidelity::Box)),
                decl("web2", ServiceRole::App, Some(Fidelity::Substitute)),
            ],
            &[],
            &[],
        );
        assert_eq!(f("browser_text", None, &mixed).summary, Summary::Mixed);
    }

    #[test]
    fn labels() {
        let s = all();
        let subs = [sub("s3mock", "photos")];
        let l = |m| for_check(&check(m, None), &s, &subs).label;
        assert_eq!(
            l("object_storage"),
            "この判定は、s3mock（S3）を仮想S3（moto）で代用した構成での結果"
        );
        assert_eq!(
            l("box_received"),
            "この判定は、pay-box（依存先 pay.example.test の代わりの箱）が受けた要求・返した応答を前提にした結果"
        );
        assert_eq!(
            l("exit_code"),
            "観測に使ったコンテナのサービスはないが、試行の構成に代用（s3mock）・箱（pay-box）を含む。対象の応答が代用・箱に依存した可能性がある"
        );
        let real = services(
            &[decl("web", ServiceRole::App, Some(Fidelity::Real))],
            &[],
            &[],
        );
        assert_eq!(
            for_check(&check("browser_text", None), &real, &[]).label,
            "観測に使ったサービス（web）は、レシピで本物と指定したもの"
        );
        let un = services(&[decl("db", ServiceRole::Database, None)], &[], &[]);
        assert_eq!(
            for_check(&check("database_rows", None), &un, &[]).label,
            "観測に使ったサービス（db）の再現度は指定されていない"
        );
        assert_eq!(
            for_check(&check("stdout", None), &real, &[]).label,
            "コンテナのサービスを観測していない（対象プログラムの報告や保存先の読み出し）"
        );
        let mixed = services(
            &[
                decl("a", ServiceRole::App, Some(Fidelity::Box)),
                decl("b", ServiceRole::App, Some(Fidelity::Substitute)),
            ],
            &[],
            &[],
        );
        let m = for_check(&check("browser_text", None), &mixed, &[]).label;
        assert_eq!(
            m,
            "a、bはレシピで代用・箱と宣言したサービス。基盤が置いたものではない"
        );
        let both = for_check(&check("browser_text", None), &mixed2(), &[]).label;
        assert_eq!(
            both,
            "本物と指定したサービス（web）と、再現度の指定のないサービス（web2）を観測に使った"
        );
    }

    #[test]
    fn serde_values_and_old_records() {
        assert_eq!(serde_json::to_string(&Fidelity::Real).unwrap(), "\"real\"");
        assert_eq!(serde_json::to_string(&Fidelity::Box).unwrap(), "\"box\"");
        assert_eq!(
            serde_json::to_string(&Origin::Platform).unwrap(),
            "\"platform\""
        );
        assert_eq!(
            serde_json::to_string(&Summary::ThroughConfiguration).unwrap(),
            "\"through_configuration\""
        );
        assert_eq!(
            serde_json::to_string(&Summary::NoService).unwrap(),
            "\"no_service\""
        );
        let old: ServiceFidelity = serde_json::from_str(
            r#"{"name":"x","fidelity":"box","origin":"platform","kind":"box","detail":"d"}"#,
        )
        .unwrap();
        assert!(old.aliases.is_empty());
    }

    fn mixed2() -> Vec<ServiceFidelity> {
        services(
            &[
                decl("web", ServiceRole::App, Some(Fidelity::Real)),
                decl("web2", ServiceRole::App, None),
            ],
            &[],
            &[],
        )
    }

    #[test]
    fn explicit_unspecified_is_declared() {
        let s = services(
            &[
                decl("a", ServiceRole::App, Some(Fidelity::Unspecified)),
                decl("b", ServiceRole::App, None),
            ],
            &[],
            &[],
        );
        assert_eq!(
            (s[0].fidelity, s[0].origin),
            (Fidelity::Unspecified, Origin::Declared)
        );
        assert_eq!(
            (s[1].fidelity, s[1].origin),
            (Fidelity::Unspecified, Origin::Unspecified)
        );
        assert_ne!(s[0].detail, s[1].detail);
    }

    #[test]
    fn unspecified_with_stand_in_in_configuration() {
        let subs = [sub("s3mock", "photos")];
        let s = services(&[decl("db", ServiceRole::Database, None)], &subs, &[]);
        let r = for_check(&check("database_query", None), &s, &subs);
        assert_eq!(r.summary, Summary::ThroughConfiguration);
        assert_eq!(r.observed.len(), 1);
    }

    #[test]
    fn declared_stand_in_label_differs_from_platform() {
        let d = services(
            &[decl("x", ServiceRole::App, Some(Fidelity::Substitute))],
            &[],
            &[],
        );
        let l = for_check(&check("browser_text", None), &d, &[]).label;
        assert_eq!(
            l,
            "xはレシピで代用と宣言したサービス。基盤が置いたものではない"
        );
        let d = services(
            &[decl("y", ServiceRole::App, Some(Fidelity::Box))],
            &[],
            &[],
        );
        let l = for_check(&check("browser_text", None), &d, &[]).label;
        assert_eq!(
            l,
            "yはレシピで箱と宣言したサービス。基盤が置いたものではない"
        );
    }
}
