//! 試験案の判定条件・故障・状態の読み出し。
//! 対象プログラムの報告（終了コード・出力）と、基盤が保存先を読み出した結果を分けて記録する。
use crate::error::invalid;
use crate::model::{Assessment, Manifest, Verdict};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

pub const TEST_VALUE: &str = "{{test_value}}";
/// 引数の中で、固定版（読み取り専用の複製）の最上位の場所に置き換える文字列。
pub const SOURCE_ROOT: &str = "{{source}}";
const MAX_STATE: u64 = 1024 * 1024;
/// 故障を解除した後に、各コンテナの準備を待つ上限。初回の起動を待つ上限
/// （`container::MAX_READY_MS`）とは分ける。復旧では、初期化の済んだコンテナを待つ。
pub const MAX_RECOVERY_MS: u64 = 300_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialFault {
    Normal,
    StorageReadOnly,
    StorageIsDirectory,
    SkipStateRead,
    NetworkUnavailable,
    StorageDirectoryReadOnly,
    ServerNotStarted,
    DatabaseStopped,
    DatabaseUnreachable,
    VolumeReadOnly,
    HttpRejected,
    /// 対象とDBの間の中継が、指定した文の決まった時点で接続を切る。
    RelayCut,
}
impl TrialFault {
    pub fn label(self) -> &'static str {
        match self {
            Self::HttpRejected => "宣言したHTTP要求を試験用サーバーで拒否する",
            Self::RelayCut => "対象とDBの間の接続を、指定した文の途中で切る",
            Self::Normal => "故障なし（通常時）",
            Self::StorageReadOnly => "保存先を書き込み不可にする",
            Self::StorageIsDirectory => "保存先に同名のディレクトリを置く",
            Self::SkipStateRead => "基盤による保存先の読み出しを止める（観測の欠落）",
            Self::NetworkUnavailable => "外部への通信を遮断する",
            Self::StorageDirectoryReadOnly => "保存先のディレクトリを書き込み不可にする",
            Self::ServerNotStarted => "待つプロセス（受信側など）を起動しない",
            Self::DatabaseStopped => "データベースのコンテナを止める",
            Self::DatabaseUnreachable => "対象とデータベースの間の通信を切る",
            Self::VolumeReadOnly => "保存先のボリュームを読み取り専用にする",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Readback {
    #[serde(default, skip_serializing_if = "crate::python_env::Launch::is_file")]
    pub launch: crate::python_env::Launch,
    pub entrypoint: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckMethod {
    ExitCode,
    Stdout,
    Stderr,
    StoredFile,
    ReadbackOutput,
    ServerOutput,
    ContainerLog,
    DatabaseQuery,
    BrowserText,
    BrowserResponse,
    BrowserCanvas,
    ServerHttp,
    DatabaseRows,
    DatabaseRelation,
    BrowserAttribute,
    BrowserHeader,
    ObjectStorage,
    /// 基盤が置いた箱（依存先の代わり）が受け取った要求の記録。
    BoxReceived,
}
impl CheckMethod {
    /// 誰の観測かを示す。対象の報告と基盤の読み出しを同じ扱いにしない。
    pub fn source_label(self) -> &'static str {
        match self {
            Self::ExitCode | Self::Stdout | Self::Stderr => {
                "対象プログラムの報告（終了コード・出力）"
            }
            Self::StoredFile => "基盤が保存先を直接読み出した結果",
            Self::ReadbackOutput => "別のプロセスで対象の読み出し機能を動かした結果",
            Self::ServerOutput => "待つプロセス（受信側など）の出力",
            Self::ContainerLog => "コンテナのログ（対象の応答とは別）",
            Self::BrowserCanvas => "canvasの画面写真から読み出した画素",
            Self::BrowserAttribute => "試験用ブラウザで読み出した要素の属性",
            Self::BrowserHeader => "試験操作中にブラウザが受け取ったHTTP応答のヘッダー",
            Self::ServerHttp => "基盤が試験用サーバーへ直接要求して読み出した応答",
            Self::BrowserText => "試験用ブラウザで読み出した表示の文字列",
            Self::BrowserResponse => "試験操作中にブラウザが受け取ったHTTP応答",
            Self::DatabaseRows => "基盤が試験値に一致するDBの行を直接読み出した結果",
            Self::DatabaseRelation => "基盤が読み出したDBの行どうしの対応",
            Self::DatabaseQuery => "基盤がデータベースを直接読み出した結果",
            Self::ObjectStorage => "基盤が代用のS3（moto）からオブジェクトを直接読み出した結果",
            Self::BoxReceived => "基盤が置いた箱が受け取った要求の記録",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expectation {
    Zero,
    Nonzero,
    Contains,
    NotContains,
    Equal,
    NotEqual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseRelation {
    pub left: String,
    pub left_column: usize,
    pub right: String,
    pub right_column: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub left_before: bool,
}
fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialCheck {
    pub id: String,
    /// 確認する範囲。例: 受付、書き込み、後からの読み出し、失敗の通知。
    pub scope: String,
    pub method: CheckMethod,
    pub expect: Expectation,
    #[serde(default)]
    pub text: Option<String>,
    /// コンテナのログを見るときに、対象のコンテナ名。省略時は全てのログ。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<DatabaseRelation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialSpec {
    pub schema_version: u32,
    pub fault: TrialFault,
    #[serde(default)]
    pub storage: Option<String>,
    #[serde(default)]
    pub readback: Option<Readback>,
    pub checks: Vec<TrialCheck>,
    /// 故障を解除して、復旧後の状態を読み直す。DB・ボリューム・ネットワークの故障だけに使える。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<Recovery>,
}

/// 故障の解除と、復旧後の読み直し。判定（採用の可否）には使わず、故障中との違いを記録する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    /// 解除した後、各コンテナが準備できるまで待つ上限（ミリ秒）。
    pub ready_timeout_ms: u64,
}

/// 復旧後に各コンテナが準備できたか。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveredService {
    pub name: String,
    pub ready: bool,
    pub ready_after_ms: Option<u64>,
    pub detail: String,
}

/// 故障中と復旧後に、同じ読み出しを行った結果の違い。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateChange {
    pub id: String,
    /// database_rows か http_read。
    pub source: String,
    pub during_fault: String,
    pub after_recovery: String,
    pub rows_during_fault: Option<usize>,
    pub rows_after_recovery: Option<usize>,
    /// not_observed・readable_after_recovery・unreadable_after_recovery・unchanged・rows_added・rows_removed・changed。
    pub change: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryOutcome {
    pub attempted: bool,
    /// 解除を実行し、解除後の状態を基盤が確かめられたか。
    pub effective: bool,
    pub applied: String,
    pub services: Vec<RecoveredService>,
    /// 復旧後に基盤がDBへ送った`SELECT 1`の結果。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_query: Option<String>,
    pub changes: Vec<StateChange>,
    /// この比較で分かることと、分からないこと。
    pub limits: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Observed {
    Pass,
    Fail,
    NotObserved,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub id: String,
    pub observed: Observed,
    pub detail: String,
    /// 観測の経路上のサービスの再現度。コンテナを使わない試行と古い記録にはない（docs/fidelity.md）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity: Option<crate::fidelity::CheckFidelity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Phase {
    pub command: Vec<String>,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub output_limit: bool,
    pub stdout_excerpt: String,
    pub stderr_excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateRead {
    pub performed: bool,
    pub path: String,
    /// file・missing・directory・unreadable・skipped のいずれか。
    pub status: String,
    pub bytes: Option<u64>,
    pub contains_test_value: Option<bool>,
    pub excerpt: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrialOutcome {
    pub test_value: String,
    pub fault: TrialFault,
    pub fault_applied: String,
    pub fault_effective: bool,
    pub readback: Option<Phase>,
    pub state: Option<StateRead>,
    pub results: Vec<CheckResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<crate::server::ServerPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub containers: Option<crate::container::ContainerPhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoveryOutcome>,
}

fn row_count(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

/// 故障中と復旧後のDB行・HTTP読取を、同じ識別子どうしで比べる。読めなかった状態を「行がない」とは扱わない。
pub fn compare_state(
    database_before: &[crate::browser::DatabaseRead],
    database_after: &[crate::browser::DatabaseRead],
    http_before: &[crate::http_probe::HttpRead],
    http_after: &[crate::http_probe::HttpRead],
) -> Vec<StateChange> {
    let mut changes = vec![];
    for before in database_before {
        let after = database_after.iter().find(|a| a.id == before.id);
        let (during, now) = (
            before.performed && before.exit_code == Some(0),
            after.is_some_and(|a| a.performed && a.exit_code == Some(0)),
        );
        let rows_during = during.then(|| row_count(&before.text));
        let rows_after = after.filter(|_| now).map(|a| row_count(&a.text));
        let change = match (during, now) {
            (false, false) => "not_observed",
            (false, true) => "readable_after_recovery",
            (true, false) => "unreadable_after_recovery",
            (true, true) => {
                let after_text = after.map_or("", |a| a.text.as_str());
                if before.text == after_text {
                    "unchanged"
                } else if rows_after > rows_during {
                    "rows_added"
                } else if rows_after < rows_during {
                    "rows_removed"
                } else {
                    "changed"
                }
            }
        };
        changes.push(StateChange {
            id: before.id.clone(),
            source: "database_rows".into(),
            during_fault: before.detail.clone(),
            after_recovery: after.map_or("復旧後の読み出しがない".into(), |a| {
                a.detail.clone()
            }),
            rows_during_fault: rows_during,
            rows_after_recovery: rows_after,
            change: change.into(),
        });
    }
    for before in http_before {
        let after = http_after.iter().find(|a| a.id == before.id);
        let during = before.performed && before.status.is_some();
        let now = after.is_some_and(|a| a.performed && a.status.is_some());
        let change = match (during, now) {
            (false, false) => "not_observed",
            (false, true) => "readable_after_recovery",
            (true, false) => "unreadable_after_recovery",
            (true, true) => {
                let a = after.expect("復旧後の読み出し");
                if (before.status, &before.sha256) == (a.status, &a.sha256) {
                    "unchanged"
                } else {
                    "changed"
                }
            }
        };
        changes.push(StateChange {
            id: before.id.clone(),
            source: "http_read".into(),
            during_fault: format!("状態{:?}。{}", before.status, before.detail),
            after_recovery: after.map_or("復旧後の読み出しがない".into(), |a| {
                format!("状態{:?}。{}", a.status, a.detail)
            }),
            rows_during_fault: None,
            rows_after_recovery: None,
            change: change.into(),
        });
    }
    changes
}

pub fn validate(
    spec: &TrialSpec,
    has_server: bool,
    python: bool,
    has_containers: bool,
    relative: impl Fn(&str) -> io::Result<()>,
) -> io::Result<()> {
    if spec.schema_version != 1 || spec.checks.is_empty() || spec.checks.len() > 32 {
        return Err(invalid("判定条件は1〜32件で指定してください"));
    }
    if let Some(storage) = &spec.storage {
        relative(storage)?;
    }
    if let Some(readback) = &spec.readback {
        crate::python_env::validate_launch(
            readback.launch,
            &readback.entrypoint,
            python,
            &relative,
        )?;
        if readback.args.len() > 64
            || readback
                .args
                .iter()
                .any(|a| a.len() > 16384 || a.contains('\0'))
        {
            return Err(invalid("読み出しの引数を確認してください"));
        }
    }
    let mut ids = BTreeSet::new();
    for check in &spec.checks {
        if check.id.is_empty()
            || check.id.len() > 64
            || !check
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || !ids.insert(check.id.as_str())
        {
            return Err(invalid(
                "判定条件の識別子は重複しない英数字・ハイフン・下線です",
            ));
        }
        if check.scope.trim().is_empty() || check.scope.len() > 200 {
            return Err(invalid("判定条件ごとに確認する範囲を記入してください"));
        }
        let text_ok = check
            .text
            .as_ref()
            .is_some_and(|t| !t.is_empty() && t.len() <= 1024);
        match (check.method, check.expect) {
            (CheckMethod::DatabaseRelation, Expectation::Equal | Expectation::NotEqual)
                if check.text.is_none() && check.target.is_none() && check.relation.is_some() => {}
            (CheckMethod::BrowserAttribute, Expectation::Equal | Expectation::NotEqual)
                if text_ok && check.relation.is_none() => {}
            (CheckMethod::ExitCode, Expectation::Zero | Expectation::Nonzero)
                if check.text.is_none() => {}
            // DBの行の条件は、読み出した行が無い（0行）か、ある（1行以上）かも選べる。
            (CheckMethod::DatabaseRows, Expectation::Zero | Expectation::Nonzero)
                if check.text.is_none() && check.relation.is_none() => {}
            // 代用のS3の条件は、オブジェクトの有無（0件・1件以上）か、中身・暗号化の指定の照合を選べる。
            (CheckMethod::ObjectStorage, Expectation::Zero | Expectation::Nonzero)
                if check.text.is_none() && check.relation.is_none() => {}
            (
                CheckMethod::ObjectStorage,
                Expectation::Equal
                | Expectation::NotEqual
                | Expectation::Contains
                | Expectation::NotContains,
            ) if text_ok && check.relation.is_none() => {}
            (CheckMethod::ExitCode, _) => {
                return Err(invalid(
                    "終了コードの条件は0か0以外を選び、文字列は指定しません",
                ));
            }
            (method, Expectation::Contains | Expectation::NotContains)
                if method != CheckMethod::DatabaseRelation
                    && text_ok
                    && check.relation.is_none() => {}
            _ => {
                return Err(invalid(
                    "出力・保存先・読み出しの条件には、含む・含まないと1024バイト以内の文字列が必要です",
                ));
            }
        }
        if check.method == CheckMethod::StoredFile && spec.storage.is_none() {
            return Err(invalid("保存先を読み出す条件には保存先のパスが必要です"));
        }
        if check.method == CheckMethod::ReadbackOutput && spec.readback.is_none() {
            return Err(invalid("読み出しの条件には読み出しのコマンドが必要です"));
        }
        if check.method == CheckMethod::ServerOutput && !has_server {
            return Err(invalid(
                "待つプロセスの出力の条件には、待つプロセスが必要です",
            ));
        }
        if matches!(
            check.method,
            CheckMethod::ContainerLog
                | CheckMethod::DatabaseQuery
                | CheckMethod::BrowserCanvas
                | CheckMethod::ServerHttp
                | CheckMethod::BrowserText
                | CheckMethod::BrowserResponse
                | CheckMethod::BrowserAttribute
                | CheckMethod::BrowserHeader
                | CheckMethod::DatabaseRows
                | CheckMethod::DatabaseRelation
                | CheckMethod::ObjectStorage
                | CheckMethod::BoxReceived
        ) && !has_containers
        {
            return Err(invalid(
                "コンテナのログとデータベースの直接読み出しには、コンテナが必要です",
            ));
        }
    }
    if let Some(recovery) = &spec.recovery {
        if !matches!(
            spec.fault,
            TrialFault::DatabaseStopped
                | TrialFault::DatabaseUnreachable
                | TrialFault::VolumeReadOnly
        ) {
            return Err(invalid(
                "復旧後の読み直しは、データベースの停止・切断・読み取り専用の故障だけに使えます",
            ));
        }
        if !(1..=MAX_RECOVERY_MS).contains(&recovery.ready_timeout_ms) {
            return Err(invalid(format!(
                "復旧後の待機上限は1〜{MAX_RECOVERY_MS}ミリ秒です"
            )));
        }
    }
    if spec.fault == TrialFault::ServerNotStarted && !has_server {
        return Err(invalid("この故障には待つプロセスが必要です"));
    }
    if matches!(
        spec.fault,
        TrialFault::DatabaseStopped | TrialFault::DatabaseUnreachable | TrialFault::VolumeReadOnly
    ) && !has_containers
    {
        return Err(invalid("この故障にはコンテナが必要です"));
    }
    if spec.fault == TrialFault::StorageDirectoryReadOnly
        && !spec.storage.as_ref().is_some_and(|s| s.contains('/'))
    {
        return Err(invalid(
            "この故障には、ディレクトリを含む保存先のパス（例: received/file）が必要です",
        ));
    }
    if spec
        .checks
        .iter()
        .all(|c| c.method == CheckMethod::ExitCode)
    {
        return Err(invalid(
            "終了コードだけでは動作を判定できません。出力・保存先・読み出しの条件を一つ以上加えてください",
        ));
    }
    if matches!(
        spec.fault,
        TrialFault::StorageReadOnly | TrialFault::StorageIsDirectory | TrialFault::SkipStateRead
    ) && spec.storage.is_none()
    {
        return Err(invalid("この故障には保存先のパスが必要です"));
    }
    Ok(())
}

pub fn substitute(value: &str, test_value: &str) -> String {
    value.replace(TEST_VALUE, test_value)
}
pub fn substitute_json(value: &serde_json::Value, test_value: &str) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) => serde_json::Value::String(substitute(s, test_value)),
        serde_json::Value::Array(a) => a.iter().map(|v| substitute_json(v, test_value)).collect(),
        serde_json::Value::Object(o) => o
            .iter()
            .map(|(k, v)| (k.clone(), substitute_json(v, test_value)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}

/// 対象を起動する前に、作業領域へ故障を適用する。適用できたかを返す。
pub fn apply_fault(spec: &TrialSpec, work: &Path) -> io::Result<(String, bool)> {
    let target = spec.storage.as_ref().map(|s| work.join(s));
    match (spec.fault, target) {
        (TrialFault::HttpRejected, _) => Ok((
            "レシピの試験用サーバー設定で要求を拒否する。実際のHTTP応答で効いたか確認する".into(),
            false,
        )),
        (TrialFault::Normal, _) => Ok(("故障は加えていない".into(), true)),
        // 切ったかどうかは、試行の後に中継の記録で確かめる。記録がなければ、故障を適用できなかった試行になる。
        (TrialFault::RelayCut, _) => Ok((
            "対象とDBの間の中継に、指定した文の時点で接続を切るよう設定した".into(),
            false,
        )),
        (TrialFault::SkipStateRead, _) => Ok((
            "対象は通常どおり動かし、基盤による保存先の読み出しだけを行わない".into(),
            true,
        )),
        (TrialFault::NetworkUnavailable, _) => Ok((
            "bubblewrapで外部ネットワークを共有せずに起動する".into(),
            true,
        )),
        // 効いたかどうかは、操作の直前にポートが応答しないことで確かめる。
        (TrialFault::ServerNotStarted, _) => Ok((
            "待つプロセスを起動せずに、操作するプロセスだけを動かす".into(),
            true,
        )),
        (TrialFault::DatabaseStopped, _) => Ok((
            "コンテナが準備できたあと、データベースのコンテナを止めてから操作する".into(),
            true,
        )),
        (TrialFault::DatabaseUnreachable, _) => Ok((
            "コンテナが準備できたあと、データベースを試験用ネットワークから外してから操作する"
                .into(),
            true,
        )),
        (TrialFault::VolumeReadOnly, _) => Ok((
            "コンテナが準備できたあと、データベースの保存先ボリュームを読み取り専用で載せ直す"
                .into(),
            true,
        )),
        (TrialFault::StorageDirectoryReadOnly, Some(path)) => {
            let parent = path
                .parent()
                .filter(|p| *p != work)
                .ok_or_else(|| invalid("保存先のディレクトリが必要です"))?;
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(parent, fs::Permissions::from_mode(0o555))?;
            }
            let probe = parent.join(".eel-write-probe");
            let effective = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)
                .is_err();
            if !effective {
                let _ = fs::remove_file(&probe);
            }
            Ok((
                format!(
                    "試行用の作業領域に、保存先のディレクトリ {} を空の読み取り専用ディレクトリとして先に作った{}",
                    parent.strip_prefix(work).unwrap_or(parent).display(),
                    if effective {
                        ""
                    } else {
                        "。ただしこの権限では書き込めてしまい、故障を再現できなかった"
                    }
                ),
                effective,
            ))
        }
        (TrialFault::StorageReadOnly, Some(path)) => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::File::create(&path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o444))?;
            }
            // 管理者権限などで書き込めてしまう場合は、故障を適用できなかったと記録する。
            let effective = fs::OpenOptions::new().write(true).open(&path).is_err();
            Ok((
                format!(
                    "試行用の作業領域に、保存先 {} を空の読み取り専用ファイルとして先に作った{}",
                    spec.storage.as_deref().unwrap_or(""),
                    if effective {
                        ""
                    } else {
                        "。ただしこの権限では書き込めてしまい、故障を再現できなかった"
                    }
                ),
                effective,
            ))
        }
        (TrialFault::StorageIsDirectory, Some(path)) => {
            fs::create_dir_all(&path)?;
            Ok((
                format!(
                    "試行用の作業領域に、保存先 {} と同じ名前のディレクトリを先に作った",
                    spec.storage.as_deref().unwrap_or("")
                ),
                true,
            ))
        }
        _ => Err(invalid("この故障には保存先のパスが必要です")),
    }
}

/// 対象の報告とは別に、基盤が保存先を読み出す。判定用の全文と、記録用の抜粋を返す。
pub fn read_state(
    spec: &TrialSpec,
    work: &Path,
    test_value: &str,
) -> (Option<StateRead>, Option<String>) {
    let Some(storage) = spec.storage.as_ref() else {
        return (None, None);
    };
    let mut full = None;
    let mut state = StateRead {
        performed: false,
        path: storage.clone(),
        status: "skipped".into(),
        bytes: None,
        contains_test_value: None,
        excerpt: String::new(),
        detail: String::new(),
    };
    if spec.fault == TrialFault::SkipStateRead {
        state.detail = "観測の欠落を起こすため、基盤は保存先を読み出していない".into();
        return (Some(state), None);
    }
    state.performed = true;
    let path = work.join(storage);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            state.status = "missing".into();
            state.detail = "試行後の作業領域に保存先のファイルがない".into();
        }
        Err(e) => {
            state.status = "unreadable".into();
            state.detail = format!("保存先の情報を読めない: {e}");
        }
        Ok(m) if m.is_dir() => {
            state.status = "directory".into();
            state.detail = "保存先はディレクトリで、ファイルとして読めない".into();
        }
        Ok(m) if !m.is_file() => {
            state.status = "unreadable".into();
            state.detail = "保存先が通常のファイルではない".into();
        }
        Ok(m) if m.len() > MAX_STATE => {
            state.status = "unreadable".into();
            state.bytes = Some(m.len());
            state.detail = "保存先が1MiBを超えるため読み出していない".into();
        }
        Ok(m) => match fs::read(&path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                state.status = "file".into();
                state.bytes = Some(m.len());
                state.contains_test_value = Some(text.contains(test_value));
                state.excerpt = text.chars().take(2000).collect();
                state.detail = format!(
                    "基盤が試行後の保存先 {storage} を読み出した（{}バイト）",
                    m.len()
                );
                full = Some(text.into_owned());
            }
            Err(e) => {
                state.status = "unreadable".into();
                state.detail = format!("保存先を読めない: {e}");
            }
        },
    }
    (Some(state), full)
}

pub struct Outputs<'a> {
    pub exit_code: Option<i32>,
    pub completed: bool,
    pub stdout: &'a str,
    pub stderr: &'a str,
    pub readback: Option<(&'a Phase, &'a str)>,
    pub state: Option<&'a StateRead>,
    pub state_text: Option<&'a str>,
    /// 待つプロセスの記録と、標準出力・標準エラーを続けた全文。
    pub server: Option<(&'a crate::server::ServerPhase, &'a str)>,
    pub containers: Option<&'a crate::container::ContainerPhase>,
}

fn contains(expect: Expectation, haystack: &str, needle: &str) -> Observed {
    match (expect, haystack.contains(needle)) {
        (Expectation::Contains, true) | (Expectation::NotContains, false) => Observed::Pass,
        _ => Observed::Fail,
    }
}

pub fn evaluate(spec: &TrialSpec, test_value: &str, out: &Outputs) -> Vec<CheckResult> {
    spec.checks
        .iter()
        .map(|check| {
            let text = check.text.as_deref().map(|t| substitute(t, test_value)).unwrap_or_default();
            let (observed, detail) = match check.method {
                CheckMethod::ExitCode => match (out.completed, out.exit_code) {
                    (true, Some(code)) => {
                        let pass = (code == 0) == (check.expect == Expectation::Zero);
                        (if pass { Observed::Pass } else { Observed::Fail }, format!("終了コードは{code}"))
                    }
                    _ => (Observed::NotObserved, "終了を確認できず、終了コードを取得していない".into()),
                },
                CheckMethod::Stdout | CheckMethod::Stderr => {
                    if !out.completed {
                        (Observed::NotObserved, "対象の実行が完了していない".into())
                    } else {
                        let (name, value) = if check.method == CheckMethod::Stdout {
                            ("標準出力", out.stdout)
                        } else {
                            ("標準エラー", out.stderr)
                        };
                        let observed = contains(check.expect, value, &text);
                        (observed, format!("{name}に「{text}」が{}", if value.contains(&text) { "含まれる" } else { "含まれない" }))
                    }
                }
                CheckMethod::StoredFile => match out.state {
                    Some(state) if !state.performed => (Observed::NotObserved, state.detail.clone()),
                    Some(state) => match state.status.as_str() {
                        "file" => {
                            let has = out.state_text.is_some_and(|full| full.contains(&text));
                            let observed = contains(check.expect, if has { &text } else { "" }, &text);
                            (observed, format!("{}。「{text}」が{}", state.detail, if has { "含まれる" } else { "含まれない" }))
                        }
                        "missing" | "directory" => {
                            let observed = if check.expect == Expectation::NotContains { Observed::Pass } else { Observed::Fail };
                            (observed, state.detail.clone())
                        }
                        _ => (Observed::NotObserved, state.detail.clone()),
                    },
                    None => (Observed::NotObserved, "保存先が指定されていない".into()),
                },
                CheckMethod::ReadbackOutput => match out.readback {
                    Some((phase, stdout)) if !phase.timed_out && !phase.output_limit => {
                        let has = stdout.contains(&text);
                        if phase.exit_code != Some(0) && !has {
                            (Observed::NotObserved, format!("読み出しのプロセスが終了コード{:?}で終わり、結果を採用できない", phase.exit_code))
                        } else if phase.exit_code != Some(0) && check.expect == Expectation::NotContains {
                            (Observed::NotObserved, "読み出しのプロセスが正常に終わっていない".into())
                        } else {
                            (contains(check.expect, stdout, &text), format!("別のプロセスで読み出した標準出力に「{text}」が{}", if has { "含まれる" } else { "含まれない" }))
                        }
                    }
                    Some(_) => (Observed::NotObserved, "読み出しのプロセスが待機上限・出力上限に達した".into()),
                    None => (Observed::NotObserved, "読み出しを実行していない".into()),
                },
                CheckMethod::ServerOutput => match out.server {
                    Some((phase, _)) if !phase.started => (Observed::NotObserved, "待つプロセスを起動していない".into()),
                    Some((phase, _)) if phase.output_limit => (Observed::NotObserved, "待つプロセスの出力が上限に達した".into()),
                    Some((_, output)) => {
                        let has = output.contains(&text);
                        (contains(check.expect, output, &text), format!("待つプロセスの出力に「{text}」が{}", if has { "含まれる" } else { "含まれない" }))
                    }
                    None => (Observed::NotObserved, "待つプロセスの記録がない".into()),
                },
                CheckMethod::ContainerLog => match out.containers {
                    Some(phase) => {
                        let services: Vec<_> = phase
                            .services
                            .iter()
                            .filter(|s| check.target.as_deref().is_none_or(|t| t == s.name))
                            .collect();
                        // 判定には記録用の末尾ではなく、読み出した全文（標準出力と標準エラー）を使う。
                        let logs = services
                            .iter()
                            .map(|s| s.log_text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        let complete = !services.is_empty() && services.iter().all(|s| s.log_complete);
                        let has = logs.contains(&text);
                        // ブラウザ試験では、準備を終えて操作を一つ以上行った場合だけ、ログに無いことを
                        // 操作の結果として扱う。操作していなければ、試験値がログに無いのは当然である。
                        let acted = phase.browser.as_ref().is_none_or(|b| {
                            b.prepared && b.steps.iter().any(|s| s.phase == "action")
                        });
                        if services.is_empty() {
                            (Observed::NotObserved, "指定したコンテナのログがない".into())
                        } else if !acted && !has {
                            (
                                Observed::NotObserved,
                                format!("試験の操作を行っていないため、ログに「{text}」が無いことは操作の結果を示さない"),
                            )
                        } else if !complete && !has {
                            // 読めた範囲に無いことは、ログ全体に無いことを示さない。
                            (
                                Observed::NotObserved,
                                format!("コンテナのログを最後まで読めていない（上限超過または読み出しの失敗）。読めた範囲に「{text}」は含まれない"),
                            )
                        } else {
                            (
                                contains(check.expect, &logs, &text),
                                format!(
                                    "コンテナの標準出力・標準エラーのログに「{text}」が{}。コンテナ内のファイルに書かれたログは見ていない",
                                    if has { "含まれる" } else { "含まれない" }
                                ),
                            )
                        }
                    }
                    None => (Observed::NotObserved, "コンテナの記録がない".into()),
                },
                CheckMethod::BrowserCanvas | CheckMethod::ServerHttp | CheckMethod::BrowserText | CheckMethod::BrowserResponse | CheckMethod::BrowserAttribute | CheckMethod::BrowserHeader | CheckMethod::DatabaseRows | CheckMethod::DatabaseRelation =>
                    crate::browser::evaluate(check, out.containers, &text),
                CheckMethod::ObjectStorage => crate::object_storage::evaluate(
                    check,
                    out.containers.map(|c| c.object_storage.as_slice()),
                    &text,
                ),
                CheckMethod::BoxReceived => crate::boxes::evaluate(
                    check,
                    out.containers.map(|c| c.boxes.as_slice()),
                    &text,
                ),
                CheckMethod::DatabaseQuery => {
                    match out.containers.and_then(|c| c.database_query.as_deref()) {
                        Some(query) => {
                            let has = query.contains(&text);
                            (
                                contains(check.expect, query, &text),
                                format!(
                                    "基盤がデータベースを直接読み出した結果に「{text}」が{}",
                                    if has { "含まれる" } else { "含まれない" }
                                ),
                            )
                        }
                        None => (
                            Observed::NotObserved,
                            "基盤はデータベースを直接読み出していない".into(),
                        ),
                    }
                },
            };
            CheckResult { id: check.id.clone(), observed, detail, fidelity: None }
        })
        .collect()
}

/// コンテナを使った試行の判定の結果に、観測の経路上のサービスの再現度を付ける。
/// `declared` はレシピのコンテナの宣言で、代用の宣言（どのバケットがどの代用かを決めるのに使う）。
/// 実行の記録（`ContainerPhase`）と宣言だけで決まるので、Docker は要らない。
pub fn attach_fidelity(
    results: &mut [CheckResult],
    spec: &TrialSpec,
    containers: &crate::container::ContainerPhase,
    declared: &crate::container::ContainerSpec,
) {
    for result in results {
        if let Some(check) = spec.checks.iter().find(|c| c.id == result.id) {
            result.fidelity = Some(crate::fidelity::for_check(
                check,
                &containers.fidelity,
                &declared.substitutes,
            ));
        }
    }
}

/// 判定条件の結果をまとめる。同じ範囲で結果が分かれた場合は判定しない。
pub fn assess(
    manifest: &Manifest,
    spec: &TrialSpec,
    outcome: &TrialOutcome,
    snapshot_unchanged: bool,
) -> Assessment {
    let mut result = Assessment {
        condition_id: manifest.condition.id.clone(),
        condition_version: manifest.condition.version,
        verdict: Verdict::Unknown,
        evidence: outcome
            .results
            .iter()
            .map(|r| format!("execution.json#trial.results.{}", r.id))
            .collect(),
        reason: String::new(),
        unconfirmed: vec![
            "選んだ判定条件の外側（他の利用者・他の環境・長期の保存・実運用のデータ）は確認していない".into(),
            "対象プログラムの報告と、基盤による読み出しは別の観測として扱った".into(),
        ],
        next_action: String::new(),
    };
    if let Some(recovery) = &outcome.recovery
        && !recovery.effective
    {
        result.unconfirmed.push(format!(
            "復旧後の状態: 故障を解除できたか確認できなかったため、復旧後の読み直しは参考にできない（{}）",
            recovery.applied
        ));
    }
    if !snapshot_unchanged {
        result.reason =
            "試行用の固定版が開始時と終了時で異なり、どのコードの結果か確認できない".into();
        return result;
    }
    if !outcome.fault_effective {
        result.reason = format!("故障を適用できなかった: {}", outcome.fault_applied);
        return result;
    }
    if let Some(server) = &outcome.server
        && spec.fault != TrialFault::ServerNotStarted
    {
        if !server.ready {
            result.reason = format!(
                "待つプロセスが準備できず、操作するプロセスを動かしていない: {}",
                server.detail
            );
            result.next_action =
                "待つプロセスの標準エラー、起動のしかた、準備の待機上限を確認して再試験する".into();
            return result;
        }
        if server.exited_before_stop {
            result.reason = format!(
                "待つプロセスが、基盤が止める前に終了していた（終了コード{:?}）。どの時点まで動いていたか確認できない",
                server.exit_code
            );
            result.next_action = "待つプロセスの標準エラーを確認して再試験する".into();
            return result;
        }
    }
    if let Some(containers) = &outcome.containers
        && !matches!(
            spec.fault,
            TrialFault::DatabaseStopped
                | TrialFault::DatabaseUnreachable
                | TrialFault::VolumeReadOnly
        )
        && containers.services.iter().any(|s| !s.ready)
    {
        result.reason = format!(
            "試験用のコンテナが準備できず、操作していない: {}",
            containers
                .services
                .iter()
                .find(|s| !s.ready)
                .map(|s| s.detail.as_str())
                .unwrap_or(&containers.detail)
        );
        result.next_action =
            "コンテナのログ、イメージのダイジェスト、準備の待機上限を確認して再試験する".into();
        return result;
    }
    let scope_of: BTreeMap<_, _> = spec
        .checks
        .iter()
        .map(|c| (c.id.as_str(), c.scope.as_str()))
        .collect();
    let mut by_scope: BTreeMap<&str, BTreeSet<Observed>> = BTreeMap::new();
    for r in &outcome.results {
        if r.observed != Observed::NotObserved {
            by_scope
                .entry(scope_of[r.id.as_str()])
                .or_default()
                .insert(r.observed);
        }
    }
    let conflicts: Vec<_> = by_scope
        .iter()
        .filter(|(_, set)| set.len() > 1)
        .map(|(scope, _)| *scope)
        .collect();
    let failed: Vec<_> = outcome
        .results
        .iter()
        .filter(|r| r.observed == Observed::Fail)
        .collect();
    let missing: Vec<_> = outcome
        .results
        .iter()
        .filter(|r| r.observed == Observed::NotObserved)
        .collect();
    if let Some(containers) = &outcome.containers {
        for record in &containers.substitutes {
            for line in &record.unconfirmed {
                if !result.unconfirmed.contains(line) {
                    result.unconfirmed.push(line.clone());
                }
            }
        }
        // 箱の宣言は記録に名前と別名だけを残す。文は宣言の内容によらないので、記録から作った宣言で足す。
        let declared: Vec<crate::boxes::BoxSpec> = containers
            .box_declarations
            .iter()
            .map(|d| crate::boxes::BoxSpec {
                name: d.name.clone(),
                aliases: d.aliases.clone(),
                protocol: crate::boxes::BoxProtocol::Http,
                port: d.port,
                responses: vec![],
            })
            .collect();
        for line in crate::boxes::unconfirmed(&declared) {
            if !result.unconfirmed.contains(&line) {
                result.unconfirmed.push(line);
            }
        }
        for r in &outcome.results {
            if let Some(f) = &r.fidelity
                && matches!(
                    f.summary,
                    crate::fidelity::Summary::Substitute
                        | crate::fidelity::Summary::Box
                        | crate::fidelity::Summary::Mixed
                        | crate::fidelity::Summary::ThroughConfiguration
                )
            {
                let line = format!("判定条件 {}：{}", r.id, f.label);
                if !result.unconfirmed.contains(&line) {
                    result.unconfirmed.push(line);
                }
            }
        }
        let note = "分かるのは保存の要求で暗号化を指定したかまでで、保存データが実際に暗号化されているかは確かめていない".to_string();
        if spec.checks.iter().any(|c| {
            c.method == CheckMethod::ObjectStorage
                && matches!(c.expect, Expectation::Equal | Expectation::NotEqual)
        }) && !result.unconfirmed.contains(&note)
        {
            result.unconfirmed.push(note);
        }
    }
    for m in &missing {
        result.unconfirmed.push(format!("{}: {}", m.id, m.detail));
    }
    if !conflicts.is_empty() {
        result.reason = format!(
            "同じ範囲（{}）について、観測した結果が食い違う",
            conflicts.join("、")
        );
        result.next_action =
            "食い違った観測の出所（対象の報告か基盤の読み出しか）と、対応するコードを確認する"
                .into();
    } else if !failed.is_empty() {
        result.verdict = Verdict::NotSatisfied;
        result.reason = format!(
            "期待と異なる結果を観測した: {}",
            failed
                .iter()
                .map(|r| format!("{}（{}）", r.id, r.detail))
                .collect::<Vec<_>>()
                .join("、")
        );
        result.next_action =
            "期待と異なった条件に対応するコードの分岐とエラー処理を確認し、改修するか期待を見直す"
                .into();
    } else if !missing.is_empty() {
        result.reason = format!(
            "必要な観測が得られていない: {}",
            missing
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
                .join("、")
        );
        result.next_action = "観測できなかった条件の取得方法（保存先のパス、読み出しのコマンド、待機上限）を確認して再試験する".into();
    } else {
        result.verdict = Verdict::Satisfied;
        let scopes: BTreeSet<_> = spec.checks.iter().map(|c| c.scope.as_str()).collect();
        result.reason = format!(
            "選んだ{}件の判定条件をすべて満たした。確認した範囲: {}",
            spec.checks.len(),
            scopes.into_iter().collect::<Vec<_>>().join("、")
        );
        result.next_action =
            "判定条件が期待の意味を十分に表しているかを、記入者と技術者で確認する".into();
    }
    result
}

/// 判定条件を、技術者以外も読める文にする。試験用の値はそのまま示さず言葉にする。
pub fn describe(check: &TrialCheck, spec: &TrialSpec) -> String {
    let text = check
        .text
        .as_deref()
        .map(|t| {
            if t == TEST_VALUE {
                "試験用の値".to_owned()
            } else {
                format!("「{}」", t.replace(TEST_VALUE, "（試験用の値）"))
            }
        })
        .unwrap_or_default();
    let has = if check.expect == Expectation::Contains {
        "が含まれる"
    } else {
        "が含まれない"
    };
    match check.method {
        CheckMethod::ExitCode if check.expect == Expectation::Zero => {
            "対象プログラムが終了コード0（正常終了）で終わる".into()
        }
        CheckMethod::ExitCode => "対象プログラムが0以外の終了コード（失敗）で終わる".into(),
        CheckMethod::Stdout => format!("対象の標準出力に{text}{has}"),
        CheckMethod::Stderr => format!("対象の標準エラー（エラー表示）に{text}{has}"),
        CheckMethod::StoredFile => format!(
            "試行後に基盤が保存先 {} を読み出すと、{text}{has}",
            spec.storage.as_deref().unwrap_or("（未指定）")
        ),
        CheckMethod::ReadbackOutput => {
            format!("書き込みのプロセスが終わった後、別のプロセスで読み出すと{text}{has}")
        }
        CheckMethod::ServerOutput => {
            format!("待つプロセス（受信側など）の出力に{text}{has}")
        }
        CheckMethod::BrowserCanvas => format!("canvasの画素の観測に{text}{has}"),
        CheckMethod::ServerHttp => format!("サーバーの直接読取の応答に{text}{has}"),
        CheckMethod::BrowserText => format!("画面の文字列に{text}{has}"),
        CheckMethod::BrowserResponse => format!("ブラウザが受け取ったHTTP応答に{text}{has}"),
        CheckMethod::BrowserAttribute => format!(
            "画面の要素の属性の値{}",
            match check.expect {
                Expectation::Equal => format!("が{text}と等しい"),
                Expectation::NotEqual => format!("が{text}と等しくない"),
                _ => format!("に{text}{has}"),
            }
        ),
        CheckMethod::BrowserHeader => {
            format!("ブラウザが受け取ったHTTP応答のヘッダーに{text}{has}")
        }
        CheckMethod::DatabaseRows if check.expect == Expectation::Zero => {
            "DBから直接読み出した行が無い（0行）".into()
        }
        CheckMethod::DatabaseRows if check.expect == Expectation::Nonzero => {
            "DBから直接読み出した行がある（1行以上）".into()
        }
        CheckMethod::DatabaseRows => format!("DBから直接読み出した行に{text}{has}"),
        CheckMethod::DatabaseRelation => format!(
            "DBから読み出した2つの行の指定した列が{}",
            if check.expect == Expectation::Equal {
                "一致する"
            } else {
                "一致しない"
            }
        ),
        CheckMethod::ContainerLog => {
            format!(
                "コンテナの標準出力・標準エラーのログに{text}{has}（コンテナ内のファイルのログは対象外）"
            )
        }
        CheckMethod::ObjectStorage => {
            let bucket = check
                .target
                .as_deref()
                .map(|b| format!("バケット {b} の"))
                .unwrap_or_else(|| "すべてのバケットの".into());
            match check.expect {
                Expectation::Zero => format!("代用のS3の{bucket}オブジェクトが無い（0件）"),
                Expectation::Nonzero => format!("代用のS3の{bucket}オブジェクトの件数が1件以上"),
                Expectation::Equal => {
                    format!("代用のS3の{bucket}保存の要求で指定された暗号化が{text}と等しい")
                }
                Expectation::NotEqual => {
                    format!("代用のS3の{bucket}保存の要求で指定された暗号化が{text}と等しくない")
                }
                _ => format!("代用のS3の{bucket}オブジェクトの中身に{text}{has}"),
            }
        }
        CheckMethod::BoxReceived => {
            let target = check
                .target
                .as_deref()
                .map(|b| format!("箱 {b} が"))
                .unwrap_or_else(|| "すべての箱が".into());
            format!(
                "{target}受け取った要求（方法・パス・問い合わせ・伏せた後のヘッダー・本文）に{text}{has}。箱の応答は宣言した応答で、本物の依存先の応答ではない"
            )
        }
        CheckMethod::DatabaseQuery => {
            format!("基盤がデータベースを直接読み出した結果に{text}{has}")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryItem {
    pub id: String,
    pub scope: String,
    pub source: String,
    pub expected: String,
    pub observed: Option<Observed>,
    pub observed_label: String,
    pub detail: String,
    /// 観測の経路上のサービスの再現度を表す文。記録に無ければ空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fidelity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_summary: Option<crate::fidelity::Summary>,
}

/// 技術者向けの詳細と非技術者向けの説明が参照する、一つの試行の要約。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub tried: String,
    pub fault: String,
    pub fault_applied: String,
    pub test_value: String,
    pub command: Vec<String>,
    pub readback_command: Option<Vec<String>>,
    pub items: Vec<SummaryItem>,
    pub state: Option<StateRead>,
    pub exit_code: Option<i32>,
    pub stdout_excerpt: String,
    pub stderr_excerpt: String,
    #[serde(default)]
    pub server: Option<crate::server::ServerPhase>,
    /// 依存先の「リポジトリ@コミット（読み込み先）」。
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub containers: Option<crate::container::ContainerPhase>,
    /// 箱と代用の並び（#260、docs/fidelity.md）。対象の条件がない・再現度の記録がない古い試行ではない。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand_in_ranking: Option<crate::stand_in_rank::Ranking>,
}

pub fn observed_label(o: Observed) -> &'static str {
    match o {
        Observed::Pass => "期待どおり",
        Observed::Fail => "期待と異なる",
        Observed::NotObserved => "観測できていない",
    }
}

pub fn summarize(trace: &crate::execution::ExecutionTrace, command: &[String]) -> Option<Summary> {
    let spec = trace.recipe.trial.as_ref()?;
    let outcome = trace.trial.as_ref();
    let short = &trace.recipe.source.commit[..12.min(trace.recipe.source.commit.len())];
    let runtime = match trace.recipe.runtime {
        crate::execution::Runtime::Node => "Node.js",
        crate::execution::Runtime::Python3 => "Python 3",
        crate::execution::Runtime::Browser => "ブラウザ（コンテナ）",
        crate::execution::Runtime::Http => "HTTP（コンテナ）",
    };
    let items = spec
        .checks
        .iter()
        .map(|check| {
            let result = outcome.and_then(|o| o.results.iter().find(|r| r.id == check.id));
            SummaryItem {
                id: check.id.clone(),
                scope: check.scope.clone(),
                source: check.method.source_label().into(),
                expected: describe(check, spec),
                observed: result.map(|r| r.observed),
                observed_label: result
                    .map_or("記録がない", |r| observed_label(r.observed))
                    .into(),
                detail: result.map(|r| r.detail.clone()).unwrap_or_default(),
                fidelity: result
                    .and_then(|r| r.fidelity.as_ref())
                    .map(|f| f.label.clone())
                    .unwrap_or_default(),
                fidelity_summary: result.and_then(|r| r.fidelity.as_ref()).map(|f| f.summary),
            }
        })
        .collect();
    let launched = match trace.recipe.launch {
        crate::python_env::Launch::File => trace.recipe.entrypoint.clone(),
        launch => format!("{} {}", launch.label(), trace.recipe.entrypoint),
    };
    let waiting = match (
        &trace.recipe.server,
        outcome.and_then(|o| o.server.as_ref()),
    ) {
        (Some(server), Some(phase)) if phase.started => format!(
            "。先に待つプロセス（{}）を起動し、ポート{}で待たせた",
            server.entrypoint, phase.port
        ),
        (Some(server), _) => format!("。待つプロセス（{}）は起動していない", server.entrypoint),
        (None, _) => String::new(),
    };
    let container_note = match outcome.and_then(|o| o.containers.as_ref()) {
        Some(phase) if !phase.services.is_empty() => {
            format!("。試験専用コンテナ {} 件を起動した", phase.services.len())
        }
        _ => String::new(),
    };
    let dependencies = trace
        .python
        .as_ref()
        .map(|p| {
            p.packages
                .iter()
                .filter(|r| r.role == "dependency")
                .map(|r| {
                    format!(
                        "{}@{}（{}）",
                        r.repository,
                        &r.commit[..12.min(r.commit.len())],
                        r.root.as_deref().unwrap_or("最上位")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Summary {
        tried: format!(
            "{} のコミット {short} にある {launched} を、{runtime}（{}方式）で起動した{waiting}{container_note}",
            trace.recipe.source.repository, trace.mode
        ),
        fault: spec.fault.label().into(),
        fault_applied: outcome.map(|o| o.fault_applied.clone()).unwrap_or_default(),
        test_value: outcome.map(|o| o.test_value.clone()).unwrap_or_default(),
        command: command.to_vec(),
        readback_command: outcome.and_then(|o| o.readback.as_ref().map(|p| p.command.clone())),
        items,
        state: outcome.and_then(|o| o.state.clone()),
        exit_code: trace.exit_code,
        stdout_excerpt: trace.stdout_excerpt.clone(),
        stderr_excerpt: trace.stderr_excerpt.clone(),
        server: outcome.and_then(|o| o.server.clone()),
        dependencies,
        containers: outcome.and_then(|o| o.containers.clone()),
        stand_in_ranking: outcome
            .map(|o| crate::stand_in_rank::rank(&o.results))
            .filter(|r| r.total > 0),
    })
}
