//! 固定した一つの事例版から、確認相手へ見せる資料を作る。原文ログや認証情報は出力しない。
//!
//! 判定条件ごとの再現度（#258、docs/fidelity.md）：観測の経路上のサービスが本物・代用・箱のどれだったかを、
//! 判定の隣に文字で示す（`ReportObservation::fidelity` の文と `fidelity_summary`）。サービスごとの再現度は
//! 根拠ごとに1回（`EvidenceReference::services`）。再現度の無い古い記録からは、JSON に項目を出さず、
//! HTML にも再現度の欄を出さない（「記録なし」とは書かない。記録がないことを本物と読ませないため、欄ごと省く）。
use crate::{
    profile,
    workspace::{self, Check, CheckView, CodeReference, Decision, Workspace},
};
use serde::Serialize;
use std::{collections::BTreeMap, io};

#[derive(Debug, Serialize)]
pub struct ReportObservation {
    pub id: String,
    pub scope: String,
    pub source: String,
    pub expected: String,
    pub observed: Option<crate::trial::Observed>,
    /// 観測の経路上のサービスの再現度を表す文。古い記録にはない。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fidelity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_summary: Option<crate::fidelity::Summary>,
}
impl ReportObservation {
    pub fn from_item(i: &crate::trial::SummaryItem) -> Self {
        Self {
            id: i.id.clone(),
            scope: i.scope.clone(),
            source: i.source.clone(),
            expected: i.expected.clone(),
            observed: i.observed,
            fidelity: i.fidelity.clone(),
            fidelity_summary: i.fidelity_summary,
        }
    }
}
fn summary_tag(s: crate::fidelity::Summary) -> &'static str {
    use crate::fidelity::Summary::*;
    match s {
        Real => "再現度：本物",
        Unspecified => "再現度：指定なし",
        Substitute => "再現度：代用を経た判定",
        Box => "再現度：箱を経た判定",
        Mixed => "再現度：代用と箱を経た判定",
        ThroughConfiguration => "再現度：構成に代用・箱を含む判定",
        NoService => "再現度：サービスを経ない判定",
    }
}
fn fidelity_word(f: crate::fidelity::Fidelity) -> &'static str {
    use crate::fidelity::Fidelity::*;
    match f {
        Real => "本物",
        Substitute => "代用",
        Box => "箱",
        Unspecified => "指定なし",
    }
}
fn origin_word(o: crate::fidelity::Origin) -> &'static str {
    use crate::fidelity::Origin::*;
    match o {
        Declared => "レシピの指定",
        Platform => "基盤が置いた",
        Unspecified => "指定なし",
    }
}
#[derive(Debug, Serialize)]
pub struct EvidenceReference {
    pub id: String,
    pub run_id: String,
    pub check_version: u32,
    pub source: Option<CodeReference>,
    pub review_profile: Option<profile::Selection>,
    pub observations: Vec<ReportObservation>,
    /// サービスごとの再現度（根拠ごとに1回）。古い記録・コンテナを使わない試行にはない。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<crate::fidelity::ServiceFidelity>,
    /// 箱と代用の並び（#260）。対象の条件がない・古い記録にはない。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand_in_ranking: Option<crate::stand_in_rank::Ranking>,
    pub kind: &'static str,
    pub scope: String,
}
fn without_setting_values(view: &mut CheckView) {
    for aspect in &mut view.coverage.aspects {
        for change in aspect.link_changes.iter_mut().flat_map(|c| &mut c.changes) {
            change.before = None;
            change.after = None;
        }
    }
}
#[derive(Debug, Serialize)]
pub struct ReportCheck {
    pub definition: Check,
    pub current: CheckView,
    pub references: Vec<EvidenceReference>,
}
/// 試用先URLと実行環境の内部設定は共有資料へ含めない。
#[derive(Debug, Serialize)]
pub struct ReportTrialVariant {
    pub label: crate::user_trial::Label,
    pub source: CodeReference,
    pub evidence_ids: Vec<String>,
}
#[derive(Debug, Serialize)]
pub struct ReportTrialPlan {
    pub id: String,
    pub concern: String,
    pub task: String,
    pub conditions: String,
    pub variants: [ReportTrialVariant; 2],
    pub created_revision: u64,
    pub recorded_by: String,
    pub check_versions: BTreeMap<String, u32>,
    pub conditions_current: bool,
}

impl ReportTrialPlan {
    fn from_plan(plan: crate::user_trial::Plan, conditions_current: bool) -> Self {
        Self {
            id: plan.id,
            concern: plan.concern,
            task: plan.task,
            conditions: plan.conditions,
            variants: plan.variants.map(|variant| ReportTrialVariant {
                label: variant.label,
                source: variant.source,
                evidence_ids: variant.evidence_ids,
            }),
            created_revision: plan.created_revision,
            recorded_by: plan.recorded_by,
            check_versions: plan.check_versions,
            conditions_current,
        }
    }
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub case_id: String,
    pub title: String,
    pub revision: u64,
    pub verification_passed: bool,
    pub domain: profile::Domain,
    pub selection_version: u32,
    pub catalog_version: &'static str,
    pub profile_history: Vec<profile::Selection>,
    pub checks: Vec<ReportCheck>,
    pub decisions: Vec<Decision>,
    pub statements: Vec<crate::workspace::Statement>,
    pub architecture_models: Vec<crate::architecture::Model>,
    pub architecture_links: Vec<crate::architecture::Link>,
    pub user_trial_plans: Vec<ReportTrialPlan>,
    pub user_trial_sessions: Vec<crate::user_trial::Session>,
    pub limits: Vec<&'static str>,
}
pub fn build(workspace: Workspace) -> io::Result<Report> {
    workspace::validate(&workspace)?;
    let check_versions: BTreeMap<_, _> = workspace
        .checks
        .iter()
        .map(|check| (check.id.clone(), check.version))
        .collect();
    let current_trial_conditions: BTreeMap<_, _> = workspace
        .user_trial_plans
        .iter()
        .map(|plan| {
            (
                plan.id.clone(),
                plan.check_versions == check_versions && plan.context == workspace.context,
            )
        })
        .collect();
    let (domain, selection_version) = profile::current(&workspace);
    let mut view = workspace::view(workspace);
    let checks = view
        .checks
        .into_iter()
        .map(|mut current| {
            let mut definition = view
                .workspace
                .checks
                .iter()
                .find(|c| c.id == current.check_id)
                .ok_or_else(|| io::Error::other("確認資料の条件がありません"))?
                .clone();
            let references = view
                .workspace
                .evidence
                .iter()
                .filter(|e| e.check_id == current.check_id)
                .map(|e| EvidenceReference {
                    id: e.id.clone(),
                    run_id: e.manifest.correlation.run_id.clone(),
                    check_version: e.check_version,
                    source: e.source.clone(),
                    review_profile: e.review_profile.clone(),
                    observations: current
                        .evidence
                        .iter()
                        .find(|v| v.id == e.id)
                        .and_then(|v| v.summary.as_ref())
                        .map_or_else(Vec::new, |s| {
                            s.items.iter().map(ReportObservation::from_item).collect()
                        }),
                    services: current
                        .evidence
                        .iter()
                        .find(|v| v.id == e.id)
                        .and_then(|v| v.summary.as_ref())
                        .and_then(|s| s.containers.as_ref())
                        .map_or_else(Vec::new, |c| c.fidelity.clone()),
                    stand_in_ranking: current
                        .evidence
                        .iter()
                        .find(|v| v.id == e.id)
                        .and_then(|v| v.summary.as_ref())
                        .and_then(|s| s.stand_in_ranking.clone()),
                    kind: if e.reported.is_some() {
                        "外部からの報告。基盤による実行・独立検証ではない"
                    } else if e.execution.is_some() {
                        "固定版の実行記録。観測方法ごとの確認範囲に限る"
                    } else {
                        "既存の試行記録。対象と確認範囲は記録を参照"
                    },
                    scope: e.manifest.observation_scope.clone(),
                })
                .collect();
            for evidence in &mut current.evidence {
                evidence.summary = None;
            }
            // 対応づけた時点の設定と、変わった設定の値は載せない（入力・操作の詳細を含みうる）。区分と場所は残す。
            definition.link_settings.clear();
            for link in definition
                .aspects
                .iter_mut()
                .flat_map(|a| &mut a.trial_checks)
            {
                link.basis = None;
            }
            without_setting_values(&mut current);
            Ok(ReportCheck {
                definition,
                current,
                references,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    for decision in &mut view.workspace.decisions {
        for check in &mut decision.basis {
            without_setting_values(check);
            for evidence in &mut check.evidence {
                evidence.summary = None;
            }
        }
    }
    Ok(Report {
        verification_passed: view.verification_passed,
        schema_version: 1,
        case_id: view.workspace.id,
        title: view.workspace.title,
        revision: view.workspace.revision,
        domain,
        selection_version,
        catalog_version: profile::CATALOG_VERSION,
        profile_history: view.workspace.profile_history,
        checks,
        decisions: view.workspace.decisions,
        statements: view.workspace.statements,
        architecture_models: view.workspace.architecture_models,
        architecture_links: view.workspace.architecture_links,
        user_trial_plans: view
            .workspace
            .user_trial_plans
            .into_iter()
            .map(|plan| {
                let conditions_current = current_trial_conditions[&plan.id];
                ReportTrialPlan::from_plan(plan, conditions_current)
            })
            .collect(),
        user_trial_sessions: view.workspace.user_trial_sessions,
        limits: vec![
            "この資料は記載した事例版の確認結果です。システム全体の安全性や医療業務への適合を保証するものではありません。",
            "確認できていない範囲と、観測していないことによる判定不能を残しています。",
            "判定は麦漆が選んだ試験条件を照合した結果です。確認項目のどの部分を確かめたかは、人が登録した対応づけの範囲に限ります。",
            "原文ログ・入力データ・認証情報・画面写真は含めません。条件文・構成の説明・質問・判断理由に記入された情報は含まれるため、共有前に内容を確認してください。",
            "元の事例は更新される可能性があります。根拠IDと試行IDを使い、同じ事例版の記録で照合してください。",
            "人による試用の感想は自己申告です。自動試験の判定や合意とは区別します。試用先URLと内部の実行条件は省き、手順として記入した条件を含めます。共有前に試用者番号・操作・感想も確認してください。",
        ],
    })
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn verdict(v: crate::model::Verdict) -> &'static str {
    match v {
        crate::model::Verdict::Satisfied => "条件を満たす",
        crate::model::Verdict::NotSatisfied => "条件を満たさない",
        crate::model::Verdict::Unknown => "検証未通過（証拠不足・判定不能）",
    }
}

fn trial_label(label: crate::user_trial::Label) -> &'static str {
    match label {
        crate::user_trial::Label::A => "A",
        crate::user_trial::Label::B => "B",
    }
}

fn user_trials(out: &mut String, report: &Report) {
    if report.user_trial_plans.is_empty() {
        return;
    }
    out.push_str("<h2>人によるWebアプリの試用</h2><p>操作と感想は自己申告です。自動試験の判定、保存状態の独立した確認、利用への合意とは区別します。</p>");
    for plan in &report.user_trial_plans {
        out.push_str(&format!(
            "<section><h3>試用計画 {}</h3><p>相談：{}</p><p>試す操作：{}</p><p>試用条件・手順：{}</p><p>作成時の事例版{}／記入者：{}</p><p>{}</p><ul>",
            escape(&plan.id), escape(&plan.concern), escape(&plan.task),
            escape(&plan.conditions), plan.created_revision, escape(&plan.recorded_by),
            if plan.conditions_current {
                "計画作成時の確認条件・環境設定は、この資料の事例版と一致しています。"
            } else {
                "計画作成後に確認条件または環境設定が変わっています。以前の試用記録を現在の条件での試用とみなしません。"
            }
        ));
        for variant in &plan.variants {
            out.push_str(&format!(
                "<li>{}：{}／{}／{} {}〜{}行目。検証結果の参照：{}</li>",
                trial_label(variant.label),
                escape(&variant.source.repository),
                escape(&variant.source.commit),
                escape(&variant.source.path),
                variant.source.line,
                variant.source.end_line,
                if variant.evidence_ids.is_empty() {
                    "記録なし".into()
                } else {
                    escape(&variant.evidence_ids.join("、"))
                }
            ));
        }
        out.push_str("</ul>");
        let sessions: Vec<_> = report
            .user_trial_sessions
            .iter()
            .filter(|session| session.plan_id == plan.id)
            .collect();
        if sessions.is_empty() {
            out.push_str("<p>この計画で試用を開始した記録はありません。</p>");
        }
        for session in sessions {
            out.push_str(&format!(
                "<h4>試用 {}／試用者 {}</h4><p>開始時の事例版{}／操作順 {}→{}。感想の記録：{}件／2件</p>",
                escape(&session.id), escape(&session.participant), session.started_revision,
                trial_label(session.order[0]), trial_label(session.order[1]), session.feedback.len()
            ));
            for feedback in &session.feedback {
                let outcome = match feedback.outcome {
                    crate::user_trial::Outcome::Completed => "操作を完了したと申告",
                    crate::user_trial::Outcome::Blocked => "途中で進めなくなったと申告",
                    crate::user_trial::Outcome::NotTried => "試していないと申告",
                };
                out.push_str(&format!(
                    "<p>{}：{outcome}</p><p>行った操作：{}</p><p>感想・残る困りごと：{}</p><p>記録時の事例版{}／記入者：{}／時刻 {} Unixミリ秒</p>",
                    trial_label(feedback.variant), escape(&feedback.operation), escape(&feedback.feedback),
                    feedback.recorded_revision, escape(&feedback.recorded_by), feedback.unix_ms
                ));
            }
        }
        out.push_str("</section>");
    }
}
pub fn html(report: &Report) -> io::Result<String> {
    let mut out = format!(
        "<!doctype html><html lang=\"ja\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title><style>{}\n{}\nbody{{margin:0 auto;padding:24px;max-width:960px;overflow-wrap:anywhere}}section{{border-top:1px solid #bbb;margin-top:24px;padding-top:16px}}pre{{white-space:pre-wrap}}summary{{cursor:pointer}}li{{margin:8px 0}}</style><main><h1>{}</h1><p>事例 {}／版{}／{}モード／選択版{}</p><h2>この資料で確認できること</h2><ul>",
        escape(&report.title),
        include_str!("../ui/dads/tokens.css"),
        include_str!("../ui/dads/components.css"),
        escape(&report.title),
        escape(&report.case_id),
        report.revision,
        report.domain.label(),
        report.selection_version
    );
    for limit in &report.limits {
        out.push_str(&format!("<li>{}</li>", escape(limit)));
    }
    out.push_str(if report.verification_passed {
        "</ul><p>記録した全条件の検証を通過。実運用の許可やシステム全体の安全性を示すものではありません。</p><h2>確認事項と結果</h2>"
    } else {
        "</ul><p>検証未通過。未確認または未達の条件があり、「採用する」という判断は記録できません。</p><h2>確認事項と結果</h2>"
    });
    if report.checks.is_empty() {
        out.push_str("<p>確認事項はまだありません。</p>");
    }
    for check in &report.checks {
        out.push_str(&format!(
            "<section><h3>{}</h3><p>{}</p><p>{}</p><p>条件 {}／版{}。出所：{}</p>",
            escape(&check.definition.text),
            verdict(check.current.verdict.clone()),
            escape(&check.current.reason),
            escape(&check.definition.id),
            check.definition.version,
            escape(&check.definition.origin)
        ));
        out.push_str(&format!(
            "<h4>確認項目のどの部分を確かめたか</h4><p>{}</p>",
            escape(&check.current.coverage.summary)
        ));
        if !check.current.coverage.aspects.is_empty() {
            out.push_str("<ul>");
            for aspect in &check.current.coverage.aspects {
                // 変わった設定は区分の名前だけを示す。値には入力データや操作の詳細が含まれうるため載せない。
                let sections: std::collections::BTreeSet<&str> = aspect
                    .link_changes
                    .iter()
                    .flat_map(|c| c.changes.iter().map(|x| x.section.as_str()))
                    .collect();
                let uncomparable = aspect
                    .link_changes
                    .iter()
                    .any(|c| !c.uncomparable.is_empty());
                let changed = if sections.is_empty() && !uncomparable {
                    String::new()
                } else {
                    format!(
                        "。対応づけた時点から変わった設定：{}{}",
                        if sections.is_empty() {
                            "（示せない）".to_owned()
                        } else {
                            sections.into_iter().collect::<Vec<_>>().join("、")
                        },
                        if uncomparable {
                            "。比較できない値がある"
                        } else {
                            ""
                        }
                    )
                };
                out.push_str(&format!(
                    "<li>{}：{}（観測の種類：{}。{}{}）</li>",
                    escape(&aspect.text),
                    escape(&aspect.status_label),
                    escape(&aspect.observation_label),
                    escape(&aspect.detail),
                    escape(&changed)
                ));
            }
            out.push_str("</ul>");
        }
        out.push_str("<h4>追加で確かめること</h4>");
        out.push_str(&format!(
            "<p>{}</p><p>{}</p>",
            escape(&check.current.next.text),
            escape(&check.current.next.reason)
        ));
        for question in &check.current.unanswered {
            out.push_str(&format!("<p>未回答：{}</p>", escape(&question.text)));
        }
        for evidence in &check.current.evidence {
            out.push_str(&format!(
                "<details><summary>根拠 {}／試行 {}：{}。{}</summary><p>{}</p><ul>",
                escape(&evidence.id),
                escape(&evidence.run_id),
                verdict(evidence.observed.verdict.clone()),
                if evidence.applicable {
                    "現在の条件に適用できる"
                } else {
                    "現在の条件には再確認が必要"
                },
                escape(&evidence.observed.reason)
            ));
            for item in &evidence.observed.unconfirmed {
                out.push_str(&format!("<li>未確認：{}</li>", escape(item)));
            }
            for item in &evidence.invalidated_by {
                out.push_str(&format!("<li>再確認の理由：{}</li>", escape(item)));
            }
            if let Some(reference) = check.references.iter().find(|r| r.id == evidence.id) {
                out.push_str(&format!(
                    "<li>{}</li><li>観測範囲：{}</li>",
                    escape(reference.kind),
                    escape(&reference.scope)
                ));
                for item in &reference.observations {
                    // 再現度は文字で示す（色に頼らない）。記録のない古い項目は欄ごと省く。
                    let fidelity = item.fidelity_summary.map_or_else(String::new, |s| {
                        format!(
                            "。<strong>{}</strong>：{}",
                            summary_tag(s),
                            escape(&item.fidelity)
                        )
                    });
                    out.push_str(&format!(
                        "<li>{}：{}{}。観測元：{}。確認条件：{}</li>",
                        escape(&item.scope),
                        item.observed
                            .map_or("観測なし", crate::trial::observed_label),
                        fidelity,
                        escape(&item.source),
                        escape(&item.expected)
                    ));
                }
                for service in &reference.services {
                    out.push_str(&format!(
                        "<li>サービスの再現度：{}（{}）。出所：{}。{}</li>",
                        escape(&service.name),
                        fidelity_word(service.fidelity),
                        origin_word(service.origin),
                        escape(&service.detail)
                    ));
                }
                if let Some(ranking) = &reference.stand_in_ranking {
                    out.push_str(&format!(
                        "<li><strong>箱と代用の並び（本物になれば前提が外れる条件の数の順）</strong>：対象の条件{}件。{}",
                        ranking.total,
                        escape(&ranking.note)
                    ));
                    if ranking.without_record > 0 {
                        out.push_str(&format!(
                            "再現度の記録がなく数えなかった判定：{}件。",
                            ranking.without_record
                        ));
                    }
                    out.push_str("<ol>");
                    for entry in &ranking.entries {
                        // label は「。」で終わる。0件の項目は出さない。
                        let mut counts = String::new();
                        if !entry.direct.is_empty() {
                            counts.push_str(&format!(
                                "観測の経路上で使った条件：{}件（{}）。",
                                entry.direct.len(),
                                escape(&entry.direct.join("、"))
                            ));
                        }
                        if !entry.indirect.is_empty() {
                            counts.push_str(&format!(
                                "構成に含むだけの条件：{}件（{}）。",
                                entry.indirect.len(),
                                escape(&entry.indirect.join("、"))
                            ));
                        }
                        out.push_str(&format!(
                            "<li>{}（{}）：{}{}</li>",
                            escape(&entry.name),
                            fidelity_word(entry.fidelity),
                            escape(&entry.label),
                            counts
                        ));
                    }
                    out.push_str("</ol></li>");
                }
                if let Some(source) = &reference.source {
                    out.push_str(&format!(
                        "<li>固定版：{}／{}／{} {}〜{}行目</li>",
                        escape(&source.repository),
                        escape(&source.commit),
                        escape(&source.path),
                        source.line,
                        source.end_line
                    ));
                }
                out.push_str(&format!(
                    "<li>取り込み時のモード：{}</li>",
                    reference.review_profile.as_ref().map_or(
                        "記録なし（旧形式または未選択）".into(),
                        |s| format!(
                            "{}／選択版{}／カタログ{}",
                            s.domain.label(),
                            s.version,
                            escape(&s.catalog_version)
                        )
                    )
                ));
            }
            out.push_str("</ul></details>");
        }
        out.push_str("</section>");
    }
    user_trials(&mut out, report);
    if !report.architecture_models.is_empty() {
        out.push_str("<h2>構成と確認範囲</h2>");
        for model in &report.architecture_models {
            out.push_str(&format!(
                "<details><summary>{}／構成版{}</summary><ul>",
                escape(&model.title),
                model.version
            ));
            for element in &model.elements {
                out.push_str(&format!(
                    "<li>{}：{}</li>",
                    escape(&element.title),
                    escape(&element.description)
                ));
            }
            for relation in &model.relations {
                out.push_str(&format!(
                    "<li>接続 {} → {}：{}</li>",
                    escape(&relation.from),
                    escape(&relation.to),
                    escape(&relation.description)
                ));
            }
            for limit in &model.limits {
                out.push_str(&format!("<li>未確認の範囲：{}</li>", escape(limit)));
            }
            out.push_str("</ul></details>");
        }
    }
    out.push_str("<h2>質問と説明</h2>");
    if report.statements.is_empty() {
        out.push_str("<p>質問や説明はまだ記録されていません。</p>");
    }
    for statement in &report.statements {
        out.push_str(&format!(
            "<p>{}</p><p>出所：{}</p>",
            escape(&statement.text),
            escape(&statement.origin)
        ));
    }
    out.push_str("<h2>判断の履歴</h2>");
    if report.decisions.is_empty() {
        out.push_str("<p>人による判断はまだ記録されていません。</p>");
    }
    for decision in &report.decisions {
        let action = match decision.action {
            crate::workspace::DecisionKind::Release => "採用する",
            crate::workspace::DecisionKind::Hold => "保留する",
            crate::workspace::DecisionKind::Modify => "修正する",
            crate::workspace::DecisionKind::Verify => "追加で確かめる",
            crate::workspace::DecisionKind::Ask => "質問する",
        };
        out.push_str(&format!("<p>判断：{action}</p>"));
        out.push_str(&format!(
            "<p>事例版{}での判断／{}：{}</p>",
            decision.based_on_revision,
            escape(&decision.actor),
            escape(&decision.reason)
        ));
    }
    // JSONはHTMLとして挿入せず、すべての文字をエスケープした技術資料として残す。
    out.push_str(&format!("<details><summary>条件・規則・根拠参照・判断当時の結果を詳しく読む</summary><pre>{}</pre></details></main></html>", escape(&serde_json::to_string_pretty(report).map_err(io::Error::other)?)));
    Ok(out)
}
