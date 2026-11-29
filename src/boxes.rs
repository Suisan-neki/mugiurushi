//! 本物も仕様も手に入らない依存先の代わりに置く「箱」の宣言・記録・判定（#257）。
//!
//! 箱は、試験用ネットワークの上で依存先の名前（aliases）で要求を受け、受け取った要求をすべて記録し、
//! 宣言した応答（なければ既定の応答）を返す。最初は HTTP だけ。
//! このモジュールは、宣言の型と検査、記録の形と読み取り、判定だけを行う（外部への入出力なしの関数だけ）。
//! HTTP の受け口、コンテナの起動、記録の読み出しは別のモジュールが行う。

use std::collections::BTreeSet;
use std::io;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::container::{Service, ServiceRole};
use crate::error::invalid;
use crate::trial::{Expectation, Observed, TrialCheck};

pub const DEFAULT_STATUS: u16 = 200;
pub const DEFAULT_HEADER: (&str, &str) = ("X-Mugiurushi-Box", "default");
/// 箱が準備できたときに標準出力へ書く1行。
pub const READY_LINE: &str = r#"{"e":"ready"}"#;

const MAX_BOXES: usize = 4;
const MAX_ALIASES: usize = 8;
const MAX_RESPONSES: usize = 32;
const MAX_PATH_BYTES: usize = 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_CONTENT_TYPE_BYTES: usize = 128;
/// 記録として読む要求の最大件数。
pub const MAX_REQUESTS: usize = 200;

/// コンテナの /etc/hosts で既定で定義されている名前。
const RESERVED_HOSTS: [&str; 7] = [
    "localhost",
    "ip6-localhost",
    "ip6-loopback",
    "ip6-localnet",
    "ip6-mcastprefix",
    "ip6-allnodes",
    "ip6-allrouters",
];

fn default_port() -> u16 {
    80
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxProtocol {
    Http,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoxSpec {
    pub name: String,
    /// 依存先の名前。対象はこの名前で箱に接続する。
    pub aliases: Vec<String>,
    pub protocol: BoxProtocol,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub responses: Vec<BoxResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoxResponse {
    /// 省略すると、すべての方法に一致する。
    #[serde(default)]
    pub method: Option<String>,
    pub path: String,
    pub status: u16,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub content_type: Option<String>,
}

fn service_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn host_name(name: &str) -> bool {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label.chars().next().is_some_and(alnum)
                && label.chars().last().is_some_and(alnum)
                && label.chars().all(|c| alnum(c) || c == '-')
        })
}

/// IPv4 として解釈されうる形（ドットで区切った1〜4個のラベルが、すべて10進の数字か `0x` で始まる16進）。
/// DNS を通らないので、箱の名前・別名には使えない。
fn ipv4_shape(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    (1..=4).contains(&labels.len())
        && labels.iter().all(|l| {
            let decimal = !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit());
            let hex = l
                .strip_prefix("0x")
                .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()));
            decimal || hex
        })
}

fn path_ok(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= MAX_PATH_BYTES
        && !path
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '?')
}

fn method_ok(method: &str) -> bool {
    (1..=16).contains(&method.len())
        && method
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn validate(boxes: &[BoxSpec], services: &[Service]) -> io::Result<()> {
    if boxes.is_empty() {
        return Ok(());
    }
    if boxes.len() > MAX_BOXES {
        return Err(invalid(format!("箱の宣言は{MAX_BOXES}件までです")));
    }
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for s in services {
        taken.insert(s.name.clone());
        taken.insert(format!("{}-real", s.name));
        taken.extend(s.aliases.iter().cloned());
    }
    for b in boxes {
        if !service_name(&b.name) {
            return Err(invalid(
                "箱の名前は、英小文字で始まり、英小文字か数字で終わる、英小文字・数字・ハイフンだけの32文字以内です",
            ));
        }
        if b.aliases.len() > MAX_ALIASES {
            return Err(invalid(format!(
                "箱 {} の別名は{MAX_ALIASES}件までです",
                b.name
            )));
        }
        let real = format!("{}-real", b.name);
        let mut names: Vec<&str> = vec![b.name.as_str()];
        names.extend(b.aliases.iter().map(String::as_str));
        for (i, n) in names.iter().enumerate() {
            if i > 0 && !host_name(n) {
                return Err(invalid(format!(
                    "箱 {} の別名 {n} は、英小文字・数字・ハイフンのラベルをドットでつないだ253文字以内のホスト名（各ラベルの先頭と末尾は英小文字か数字）にしてください",
                    b.name
                )));
            }
            if ipv4_shape(n) {
                return Err(invalid(format!(
                    "箱の名前・別名 {n} は IPv4 アドレスの形（数字とドットだけ）です。DNS を通らず箱に届かないため使えません"
                )));
            }
            if RESERVED_HOSTS.contains(n) {
                return Err(invalid(format!(
                    "箱の名前・別名に {n} は使えません（コンテナの /etc/hosts で既定で定義されている名前で、対象から見て箱に届きません）"
                )));
            }
            if taken.contains(*n) {
                return Err(invalid(format!(
                    "箱 {} の名前・別名 {n} が、ほかのコンテナや箱の名前・別名・中継用の接続先名と重複しています",
                    b.name
                )));
            }
            if !taken.insert((*n).to_string()) {
                return Err(invalid(format!("箱の名前・別名 {n} が重複しています")));
            }
        }
        if taken.contains(&real) {
            return Err(invalid(format!(
                "箱の名前 {} の中継用の接続先名 {real} が、ほかの名前・別名と重複しています",
                b.name
            )));
        }
        taken.insert(real);
        if b.port == 0 {
            return Err(invalid(format!(
                "箱 {} のポートは1〜65535で指定してください",
                b.name
            )));
        }
        validate_responses(&b.name, &b.responses)?;
    }
    if !services.iter().any(|s| s.role == ServiceRole::App) {
        return Err(invalid("箱の宛先を使う、役割が app のコンテナがありません"));
    }
    Ok(())
}

fn validate_responses(name: &str, responses: &[BoxResponse]) -> io::Result<()> {
    if responses.len() > MAX_RESPONSES {
        return Err(invalid(format!(
            "箱 {name} の応答の宣言は{MAX_RESPONSES}件までです"
        )));
    }
    let mut seen: BTreeSet<(Option<String>, &str)> = BTreeSet::new();
    for r in responses {
        if !path_ok(&r.path) {
            return Err(invalid(format!(
                "箱 {name} の応答のパス {:?} は、/ で始まり、空白・制御文字・? を含まない{MAX_PATH_BYTES}バイト以内にしてください",
                r.path
            )));
        }
        if let Some(m) = &r.method
            && !method_ok(m)
        {
            return Err(invalid(format!(
                "箱 {name} の応答の方法 {m:?} は、英字・数字・ハイフン・下線の1〜16文字（GET、M-SEARCH など。照合は大文字小文字を区別しない）にしてください"
            )));
        }
        if !(200..=599).contains(&r.status) {
            return Err(invalid(format!(
                "箱 {name} の応答の状態コード {} は200〜599で指定してください",
                r.status
            )));
        }
        if matches!(r.status, 204 | 205 | 304) && !r.body.is_empty() {
            return Err(invalid(format!(
                "箱 {name} の応答 {} は本文を持てない状態コードです。本文を空にしてください",
                r.status
            )));
        }
        if r.body.len() > MAX_BODY_BYTES {
            return Err(invalid(format!(
                "箱 {name} の応答の本文は{}KiB以内にしてください",
                MAX_BODY_BYTES / 1024
            )));
        }
        if let Some(ct) = &r.content_type
            && (ct.len() > MAX_CONTENT_TYPE_BYTES || ct.chars().any(|c| c.is_control()))
        {
            return Err(invalid(format!(
                "箱 {name} の応答の content_type は、制御文字を含まない{MAX_CONTENT_TYPE_BYTES}バイト以内にしてください"
            )));
        }
        if !seen.insert((
            r.method.as_ref().map(|m| m.to_ascii_uppercase()),
            r.path.as_str(),
        )) {
            return Err(invalid(format!(
                "箱 {name} の応答に、同じ方法とパスの組 {} {} が重複しています",
                r.method.as_deref().unwrap_or("（すべての方法）"),
                r.path
            )));
        }
    }
    Ok(())
}

/// 要求に返す宣言の添え字。`path` は問い合わせ（`?` 以降）を除いた部分と完全一致で比べ、
/// 方法は大文字小文字を区別しない。宣言の順で最初に一致したものを返す。
pub fn select(responses: &[BoxResponse], method: &str, path: &str) -> Option<usize> {
    let path = path.split('?').next().unwrap_or(path);
    responses.iter().position(|r| {
        r.path == path
            && r.method
                .as_deref()
                .is_none_or(|m| m.eq_ignore_ascii_case(method))
    })
}

fn secret_header(lower: &str) -> bool {
    const EXACT: [&str; 5] = [
        "authorization",
        "proxy-authorization",
        "x-api-key",
        "x-auth-token",
        "x-amz-security-token",
    ];
    const PARTS: [&str; 13] = [
        "token",
        "secret",
        "password",
        "passwd",
        "api-key",
        "apikey",
        "session",
        "key",
        "auth",
        "jwt",
        "assertion",
        "bearer",
        "cookie",
    ];
    EXACT.contains(&lower)
        || PARTS.iter().any(|p| lower.contains(p))
        || lower.contains("signature")
        || lower.contains("credential")
}

/// 値が認証の方式の名前で始まるもの（ヘッダーの名前にかかわらず伏せる）。
fn secret_value(value: &str) -> bool {
    let v = value.trim_start().as_bytes();
    ["bearer ", "basic ", "digest "]
        .iter()
        .any(|p| v.len() >= p.len() && v[..p.len()].eq_ignore_ascii_case(p.as_bytes()))
}

/// 秘密の値になりうるヘッダーの値を `(伏せた。Nバイト)` に置き換える。値そのものや値のハッシュは残さない。
pub fn mask_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(k, v)| {
            if secret_header(&k.to_ascii_lowercase()) || secret_value(v) {
                (k.clone(), format!("(伏せた。{}バイト)", v.len()))
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivedRequest {
    pub at_ms: u64,
    pub method: String,
    pub path: String,
    pub query: String,
    /// 伏せた後のヘッダー。
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub body_bytes: u64,
    pub body_sha256: String,
    pub body_truncated: bool,
    /// 返した宣言の添え字。None なら既定の応答。
    pub response: Option<usize>,
    pub status: u16,
}

/// 受け取った要求の1行のJSON（改行を含まない）。
pub fn request_line(request: &ReceivedRequest) -> String {
    let mut value = serde_json::to_value(request).unwrap_or_else(|_| json!({}));
    if let Value::Object(map) = &mut value {
        let mut out = serde_json::Map::new();
        out.insert("e".into(), Value::String("request".into()));
        out.extend(std::mem::take(map));
        value = Value::Object(out);
    }
    value.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoxLog {
    pub requests: Vec<ReceivedRequest>,
    pub ready: bool,
    /// 要求が上限（200件）を超え、残りを捨てた。
    pub truncated: bool,
    /// 読めなかった行（docker logs に混ざる他の出力など）の数。
    pub invalid_lines: usize,
}

pub fn read_log(text: &str) -> BoxLog {
    let mut log = BoxLog {
        requests: Vec::new(),
        ready: false,
        truncated: false,
        invalid_lines: 0,
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            log.invalid_lines += 1;
            continue;
        };
        match value.get("e").and_then(Value::as_str) {
            Some("ready") => log.ready = true,
            Some("request") => match serde_json::from_value::<ReceivedRequest>(value) {
                Ok(r) => {
                    if log.requests.len() >= MAX_REQUESTS {
                        log.truncated = true;
                    } else {
                        log.requests.push(r);
                    }
                }
                Err(_) => log.invalid_lines += 1,
            },
            _ => log.invalid_lines += 1,
        }
    }
    log
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// 箱が要求を受け取った。
    Received,
    /// 箱の前の中継に接続の記録がなく、対象は送らなかった。
    NoConnection,
    /// 箱へ接続しようとして失敗した、または箱が受けられる状態でなかった。
    ConnectionFailed,
    /// 記録を読めていない、または接続したが要求を送らずに閉じた。
    Unknown,
}

/// 箱が要求を受け取ったかを、記録から分類する。
///
/// 限界: 対象の側で名前を引けない・ポートが違うなど、箱の前の中継まで届かない失敗は記録に現れず、
/// `NoConnection` と区別できない。
pub fn delivery(
    ready: bool,
    log_read: bool,
    requests: usize,
    connections: u32,
    failed: u32,
) -> Delivery {
    if !log_read {
        Delivery::Unknown
    } else if requests > 0 {
        Delivery::Received
    } else if !ready || failed > 0 {
        Delivery::ConnectionFailed
    } else if connections == 0 {
        Delivery::NoConnection
    } else {
        Delivery::Unknown
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoxRecord {
    pub name: String,
    pub aliases: Vec<String>,
    pub ready: bool,
    pub log_read: bool,
    pub log_complete: bool,
    pub requests: Vec<ReceivedRequest>,
    /// 箱の前の中継が記録した接続の数。
    pub connections: u32,
    pub failed_connections: u32,
    pub delivery: Delivery,
    pub detail: String,
}

/// 記録用の説明を作る。
pub fn record_detail(
    delivery: Delivery,
    requests: &[ReceivedRequest],
    log_complete: bool,
) -> String {
    let declared = requests.iter().filter(|r| r.response.is_some()).count();
    let default = requests.len() - declared;
    let mut s = match delivery {
        Delivery::Received => format!(
            "箱は要求を{}件受け取った（宣言した応答{declared}件、既定の応答{default}件）",
            requests.len()
        ),
        Delivery::NoConnection => "送らなかった（箱の前の中継に接続の記録がない）".to_string(),
        Delivery::ConnectionFailed => "送れなかった（接続の失敗）".to_string(),
        Delivery::Unknown => "要求を受け取ったかを判断できない".to_string(),
    };
    if !log_complete {
        s.push_str("。記録を読み切れていない");
    }
    s
}

/// 照合の対象にする文字列。伏せた後のヘッダーだけを使い、伏せた値は含まない。
fn haystack(r: &ReceivedRequest) -> String {
    let target = if r.query.is_empty() {
        r.path.clone()
    } else {
        format!("{}?{}", r.path, r.query)
    };
    let mut parts = vec![format!("{} {}", r.method, target)];
    parts.extend(r.headers.iter().map(|(k, v)| format!("{k}: {v}")));
    parts.push(r.body.clone());
    parts.join("\n")
}

/// 伏せた値かどうか（`mask_headers` が書く形）。
fn is_masked(value: &str) -> bool {
    value.starts_with("(伏せた。") && value.ends_with("バイト)")
}

/// 記録から、判定条件を評価する。`check.method` は見ない。
///
/// 伏せたヘッダーがあっても `not_contains` を未観測にはしない。認証のヘッダーはほぼすべての要求に付くので、
/// 未観測にすると `not_contains` が使えなくなる。代わりに、伏せたヘッダーの件数を detail に書き、
/// 値を照合していないことを `unconfirmed` で示す。
pub fn evaluate(
    check: &TrialCheck,
    records: Option<&[BoxRecord]>,
    text: &str,
) -> (Observed, String) {
    let selected: Vec<&BoxRecord> = records
        .unwrap_or(&[])
        .iter()
        .filter(|r| check.target.as_ref().is_none_or(|t| &r.name == t))
        .collect();
    if selected.is_empty() {
        return (
            Observed::NotObserved,
            "対象の箱の記録が無いため、確かめていない".into(),
        );
    }
    let expect_contains = match check.expect {
        Expectation::Contains => true,
        Expectation::NotContains => false,
        _ => {
            return (
                Observed::NotObserved,
                "箱の記録の照合は、含む（contains）か含まない（not_contains）だけに対応している"
                    .into(),
            );
        }
    };
    let names = selected
        .iter()
        .map(|r| r.name.as_str())
        .collect::<Vec<_>>()
        .join("、");
    let all: Vec<&ReceivedRequest> = selected.iter().flat_map(|r| r.requests.iter()).collect();
    let declared = all.iter().filter(|r| r.response.is_some()).count();
    let default = all.len() - declared;
    let masked: usize = all
        .iter()
        .map(|r| r.headers.iter().filter(|(_, v)| is_masked(v)).count())
        .sum();
    let found = all.iter().any(|r| haystack(r).contains(text));
    let full = selected.iter().all(|r| {
        r.log_read
            && r.log_complete
            && !r.requests.iter().any(|q| q.body_truncated)
            && r.failed_connections == 0
            && matches!(r.delivery, Delivery::Received | Delivery::NoConnection)
    });
    let mut notes = Vec::new();
    for r in &selected {
        match r.delivery {
            Delivery::NoConnection => notes.push(format!(
                "箱 {} は要求を受け取らなかった。送らなかった（箱の前の中継に接続の記録がない）",
                r.name
            )),
            Delivery::ConnectionFailed => notes.push(format!(
                "箱 {} は要求を受け取らなかった。送れなかった（接続の失敗）ので、送った内容は分からない",
                r.name
            )),
            Delivery::Unknown => notes.push(format!(
                "箱 {} は、記録を読めていないか、接続しても要求を送らずに閉じたため、受け取ったかを判断できない",
                r.name
            )),
            Delivery::Received => {}
        }
        if r.failed_connections > 0 {
            notes.push(format!(
                "箱 {} に失敗した接続が{}件あり、その中で送ろうとした内容は確かめられない",
                r.name, r.failed_connections
            ));
        }
        if r.log_read && !r.log_complete {
            notes.push(format!("箱 {} の記録は読み切れていない", r.name));
        }
        if r.requests.iter().any(|q| q.body_truncated) {
            notes.push(format!("箱 {} の要求の本文は切り詰められている", r.name));
        }
    }
    let mut base = format!(
        "箱（{names}）が受け取った要求{}件（宣言した応答{declared}件、既定の応答{default}件）を、方法・パス・問い合わせ・伏せた後のヘッダー・本文で照合した",
        all.len()
    );
    // 伏せたヘッダーが無いときに「0件の値は照合していない」と書くと、照合していないものがあるように読めるので書かない。
    if masked > 0 {
        base.push_str(&format!("。伏せたヘッダー{masked}件の値は照合していない"));
    }
    let tail = if notes.is_empty() {
        String::new()
    } else {
        format!("。{}", notes.join("。"))
    };
    let (obs, verdict) = match (expect_contains, found, full) {
        (true, true, _) => (Observed::Pass, "指定の文字列を含む要求がある"),
        (true, false, true) => (Observed::Fail, "指定の文字列を含む要求は無かった"),
        (false, true, _) => (Observed::Fail, "指定の文字列を含む要求がある"),
        (false, false, true) => (Observed::Pass, "指定の文字列を含む要求は無かった"),
        (_, false, false) => (
            Observed::NotObserved,
            "含むものは見つからなかったが、すべてを確かめられていない",
        ),
    };
    (obs, format!("{base}。{verdict}{tail}"))
}

/// 箱があるときに、判定の「確かめていないこと」へ足す文。
pub fn unconfirmed(boxes: &[BoxSpec]) -> Vec<String> {
    if boxes.is_empty() {
        return Vec::new();
    }
    vec![
        "箱の応答は宣言した応答（宣言がなければ既定の応答）であり、本物の依存先の応答ではない。箱の応答に依存する判定は、本物での動作を示さない".to_string(),
        "本物の依存先が要求を受け付けるか（認証、形式、TLS）は確かめていない".to_string(),
        "秘密の値に当たるヘッダーは値を伏せて記録するので、伏せたヘッダーの値は照合していない".to_string(),
        "対象の側で接続に至らなかった送信（名前を引けない、ポートが違う、HTTPS で送った）は、「送らなかった」と区別できないことがある".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::CheckMethod;

    fn svc(name: &str, role: ServiceRole, aliases: &[&str]) -> Service {
        serde_json::from_value::<Service>(serde_json::json!({
            "name": name,
            "image": format!("example/{name}@sha256:{}", "0".repeat(64)),
            "role": role,
            "expose": 8080,
            "ready": "tcp",
            "ready_timeout_ms": 1000,
            "aliases": aliases,
        }))
        .expect("固定の項目だけの JSON なので、Service として読める")
    }

    fn base() -> Vec<Service> {
        vec![
            svc("db", ServiceRole::Database, &[]),
            svc("app", ServiceRole::App, &["app.example.test"]),
        ]
    }

    fn bx(name: &str, aliases: &[&str]) -> BoxSpec {
        BoxSpec {
            name: name.into(),
            aliases: aliases.iter().map(|s| s.to_string()).collect(),
            protocol: BoxProtocol::Http,
            port: 80,
            responses: vec![],
        }
    }

    fn resp(method: Option<&str>, path: &str, status: u16, body: &str) -> BoxResponse {
        BoxResponse {
            method: method.map(String::from),
            path: path.into(),
            status,
            body: body.into(),
            content_type: None,
        }
    }

    fn ok(b: BoxSpec) -> bool {
        validate(&[b], &base()).is_ok()
    }

    #[test]
    fn reads_json_with_default_port_and_rejects_unknown() {
        let b: BoxSpec = serde_json::from_str(
            r#"{"name":"lab","aliases":["api.lab.example"],"protocol":"http"}"#,
        )
        .unwrap();
        assert_eq!(b.port, 80);
        assert!(b.responses.is_empty());
        assert!(
            serde_json::from_str::<BoxSpec>(
                r#"{"name":"lab","aliases":[],"protocol":"http","x":1}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<BoxSpec>(r#"{"name":"lab","aliases":[],"protocol":"https"}"#)
                .is_err()
        );
        assert!(serde_json::from_str::<BoxResponse>(r#"{"path":"/","status":200,"x":1}"#).is_err());
    }

    #[test]
    fn validate_accepts_normal_and_empty() {
        assert!(validate(&[], &[]).is_ok());
        let mut b = bx("lab", &["api.lab.example", "x"]);
        b.responses = vec![resp(Some("POST"), "/v1/orders", 201, "{}")];
        assert!(ok(b));
    }

    #[test]
    fn validate_names_and_aliases() {
        assert!(!ok(bx("Lab", &[])));
        assert!(!ok(bx("1lab", &[])));
        assert!(!ok(bx("lab-", &[])));
        assert!(!ok(bx(&"a".repeat(33), &[])));
        assert!(ok(bx(&"a".repeat(32), &[])));
        assert!(!ok(bx("lab", &["Bad.example"])));
        assert!(!ok(bx("lab", &["-a.example"])));
        assert!(!ok(bx("lab", &["a..example"])));
        assert!(!ok(bx("lab", &["a_b"])));
        let nine: Vec<String> = (0..9).map(|i| format!("h{i}.example")).collect();
        let refs: Vec<&str> = nine.iter().map(String::as_str).collect();
        assert!(!ok(bx("lab", &refs)));
        assert!(ok(bx("lab", &refs[..8])));
        assert!(!ok(bx("lab", &["a.example", "a.example"])));
    }

    #[test]
    fn validate_collisions_and_reserved() {
        assert!(!ok(bx("db", &[])));
        assert!(!ok(bx("db-real", &[])));
        assert!(!ok(bx("lab", &["app.example.test"])));
        assert!(!ok(bx("lab", &["app"])));
        assert!(!ok(bx("lab", &["db-real"])));
        assert!(!ok(bx("localhost", &[])));
        assert!(!ok(bx("lab", &["localhost"])));
        for r in RESERVED_HOSTS {
            assert!(!ok(bx("lab", &[r])), "{r}");
        }
        assert!(
            validate(
                &[bx("lab", &["a.example"]), bx("lab2", &["a.example"])],
                &base()
            )
            .is_err()
        );
        assert!(validate(&[bx("lab", &[]), bx("lab", &[])], &base()).is_err());
        assert!(validate(&[bx("lab", &[]), bx("lab-real", &[])], &base()).is_err());
        assert!(validate(&[bx("lab", &[]), bx("lab2", &[])], &base()).is_ok());
        let five: Vec<BoxSpec> = (0..5).map(|i| bx(&format!("b{i}x"), &[])).collect();
        assert!(validate(&five[..4], &base()).is_ok());
        assert!(validate(&five, &base()).is_err());
    }

    #[test]
    fn validate_port_and_app() {
        let mut b = bx("lab", &[]);
        b.port = 0;
        assert!(!ok(b.clone()));
        b.port = 65535;
        assert!(ok(b));
        let no_app = vec![svc("db", ServiceRole::Database, &[])];
        assert!(validate(&[bx("lab", &[])], &no_app).is_err());
    }

    #[test]
    fn validate_responses() {
        let with = |r: BoxResponse| {
            let mut b = bx("lab", &[]);
            b.responses = vec![r];
            ok(b)
        };
        assert!(with(resp(None, "/", 200, "")));
        assert!(!with(resp(None, "v1", 200, "")));
        assert!(!with(resp(None, "/a b", 200, "")));
        assert!(!with(resp(None, "/a\tb", 200, "")));
        assert!(!with(resp(None, "/a?x=1", 200, "")));
        assert!(!with(resp(
            None,
            &format!("/{}", "a".repeat(1024)),
            200,
            ""
        )));
        assert!(with(resp(None, &format!("/{}", "a".repeat(1023)), 200, "")));
        assert!(with(resp(Some("GET"), "/", 200, "")));
        assert!(with(resp(Some("get"), "/", 200, "")));
        assert!(!with(resp(Some(""), "/", 200, "")));
        assert!(!with(resp(Some(&"A".repeat(17)), "/", 200, "")));
        assert!(!with(resp(None, "/", 199, "")));
        assert!(!with(resp(None, "/", 600, "")));
        assert!(with(resp(None, "/", 599, "")));
        assert!(with(resp(None, "/", 204, "")));
        assert!(!with(resp(None, "/", 204, "x")));
        assert!(!with(resp(None, "/", 304, "x")));
        assert!(with(resp(None, "/", 500, "x")));
        assert!(with(resp(None, "/", 200, &"a".repeat(65536))));
        assert!(!with(resp(None, "/", 200, &"a".repeat(65537))));
        let mut r = resp(None, "/", 200, "");
        r.content_type = Some("a\nb".into());
        assert!(!with(r.clone()));
        r.content_type = Some("a".repeat(129));
        assert!(!with(r.clone()));
        r.content_type = Some("application/json".into());
        assert!(with(r));
    }

    #[test]
    fn validate_response_duplicates_and_count() {
        let mut b = bx("lab", &[]);
        b.responses = vec![resp(None, "/a", 200, ""), resp(None, "/a", 404, "")];
        assert!(!ok(b.clone()));
        b.responses = vec![
            resp(Some("GET"), "/a", 200, ""),
            resp(Some("GET"), "/a", 404, ""),
        ];
        assert!(!ok(b.clone()));
        b.responses = vec![resp(Some("GET"), "/a", 200, ""), resp(None, "/a", 404, "")];
        assert!(ok(b.clone()));
        b.responses = (0..33)
            .map(|i| resp(None, &format!("/p{i}"), 200, ""))
            .collect();
        assert!(!ok(b.clone()));
        b.responses.truncate(32);
        assert!(ok(b));
    }

    #[test]
    fn select_matches_first() {
        let rs = vec![
            resp(Some("POST"), "/a", 201, ""),
            resp(None, "/a", 200, ""),
            resp(None, "/b", 404, ""),
        ];
        assert_eq!(select(&rs, "POST", "/a"), Some(0));
        assert_eq!(select(&rs, "post", "/a?x=1"), Some(0));
        assert_eq!(select(&rs, "GET", "/a"), Some(1));
        assert_eq!(select(&rs, "GET", "/b?q"), Some(2));
        assert_eq!(select(&rs, "GET", "/a/"), None);
        assert_eq!(select(&rs, "GET", "/c"), None);
        assert_eq!(select(&[], "GET", "/"), None);
    }

    #[test]
    fn masks_secret_headers_only() {
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        let out = mask_headers(&[
            h("Host", "api.lab.example"),
            h("Authorization", "Bearer abc"),
            h("Cookie", "a=b"),
            h("X-Custom-Token", "12345"),
            h("X-Amz-Signature", "sig"),
            h("x-amz-security-token", "t"),
            h("Content-Type", "application/json"),
            h("X-Session-Id", "s"),
        ]);
        assert_eq!(out[0], h("Host", "api.lab.example"));
        assert_eq!(out[1], h("Authorization", "(伏せた。10バイト)"));
        assert_eq!(out[2], h("Cookie", "(伏せた。3バイト)"));
        assert_eq!(out[3], h("X-Custom-Token", "(伏せた。5バイト)"));
        assert_eq!(out[4].1, "(伏せた。3バイト)");
        assert_eq!(out[5].1, "(伏せた。1バイト)");
        assert_eq!(out[6], h("Content-Type", "application/json"));
        assert_eq!(out[7].1, "(伏せた。1バイト)");
        assert!(!format!("{out:?}").contains("abc"));
    }

    fn req(
        i: u64,
        method: &str,
        path: &str,
        body: &str,
        response: Option<usize>,
    ) -> ReceivedRequest {
        ReceivedRequest {
            at_ms: i,
            method: method.into(),
            path: path.into(),
            query: String::new(),
            headers: vec![("Host".into(), "api.lab.example".into())],
            body: body.into(),
            body_bytes: body.len() as u64,
            body_sha256: "0".repeat(64),
            body_truncated: false,
            response,
            status: 200,
        }
    }

    #[test]
    fn log_round_trip_and_mixed_lines() {
        let a = req(1, "POST", "/v1", "{\"name\":\"架空 太郎\"}", Some(0));
        let b = req(2, "GET", "/x", "", None);
        let la = request_line(&a);
        assert!(!la.contains('\n'));
        assert!(la.starts_with(r#"{"e":"request""#));
        let text = format!(
            "starting up\n{READY_LINE}\n{la}\n{{\"e\":\"other\"}}\n\n{}\n{{broken\n",
            request_line(&b)
        );
        let log = read_log(&text);
        assert!(log.ready);
        assert!(!log.truncated);
        assert_eq!(log.invalid_lines, 3);
        assert_eq!(log.requests, vec![a, b]);
        let none = read_log("");
        assert!(!none.ready && none.requests.is_empty());
    }

    #[test]
    fn log_truncates_at_limit() {
        let text: String = (0..205)
            .map(|i| request_line(&req(i, "GET", "/", "", None)) + "\n")
            .collect();
        let log = read_log(&text);
        assert_eq!(log.requests.len(), 200);
        assert!(log.truncated);
        assert_eq!(log.requests[199].at_ms, 199);
        let exact: String = (0..200)
            .map(|i| request_line(&req(i, "GET", "/", "", None)) + "\n")
            .collect();
        assert!(!read_log(&exact).truncated);
    }

    #[test]
    fn delivery_cases() {
        use Delivery::*;
        assert_eq!(delivery(true, false, 3, 1, 0), Unknown);
        assert_eq!(delivery(true, true, 1, 0, 0), Received);
        assert_eq!(delivery(false, true, 1, 0, 0), Received);
        assert_eq!(delivery(false, true, 0, 0, 0), ConnectionFailed);
        assert_eq!(delivery(true, true, 0, 2, 1), ConnectionFailed);
        assert_eq!(delivery(true, true, 0, 0, 0), NoConnection);
        assert_eq!(delivery(true, true, 0, 2, 0), Unknown);
    }

    fn rec(name: &str, requests: Vec<ReceivedRequest>, d: Delivery) -> BoxRecord {
        BoxRecord {
            name: name.into(),
            aliases: vec![],
            ready: true,
            log_read: true,
            log_complete: true,
            requests,
            connections: 0,
            failed_connections: 0,
            delivery: d,
            detail: String::new(),
        }
    }

    fn check(expect: Expectation, target: Option<&str>) -> TrialCheck {
        TrialCheck {
            id: "c".into(),
            scope: "外部への送信".into(),
            method: CheckMethod::ContainerLog,
            expect,
            text: None,
            target: target.map(String::from),
            relation: None,
        }
    }

    #[test]
    fn evaluate_contains_and_not_contains() {
        let r = vec![rec(
            "lab",
            vec![
                req(1, "POST", "/v1", "name=架空太郎", Some(0)),
                req(2, "GET", "/z", "", None),
            ],
            Delivery::Received,
        )];
        let (o, d) = evaluate(&check(Expectation::Contains, None), Some(&r), "架空太郎");
        assert_eq!(o, Observed::Pass);
        assert!(d.contains("2件") && d.contains("既定の応答1件"));
        // 伏せたヘッダーが無い要求では、照合していない値の文を書かない。
        assert!(!d.contains("伏せたヘッダー"), "{d}");
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&r), "POST /v1").0,
            Observed::Pass
        );
        assert_eq!(
            evaluate(
                &check(Expectation::Contains, None),
                Some(&r),
                "Host: api.lab.example"
            )
            .0,
            Observed::Pass
        );
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&r), "無い").0,
            Observed::Fail
        );
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "架空太郎").0,
            Observed::Fail
        );
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "無い").0,
            Observed::Pass
        );
        assert_eq!(
            evaluate(&check(Expectation::Contains, Some("other")), Some(&r), "x").0,
            Observed::NotObserved
        );
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), None, "x").0,
            Observed::NotObserved
        );
        assert_eq!(
            evaluate(&check(Expectation::Zero, None), Some(&r), "x").0,
            Observed::NotObserved
        );
    }

    #[test]
    fn evaluate_masked_values_not_matched() {
        let mut q = req(1, "GET", "/", "", None);
        q.headers = mask_headers(&[("Authorization".into(), "Bearer dummy-secret".into())]);
        let r = vec![rec("lab", vec![q], Delivery::Received)];
        assert_eq!(
            evaluate(
                &check(Expectation::NotContains, None),
                Some(&r),
                "dummy-secret"
            )
            .0,
            Observed::Pass
        );
        assert_eq!(
            evaluate(
                &check(Expectation::Contains, None),
                Some(&r),
                "Authorization: (伏せた。"
            )
            .0,
            Observed::Pass
        );
    }

    #[test]
    fn evaluate_not_received_cases() {
        let none = vec![rec("lab", vec![], Delivery::NoConnection)];
        let (o, d) = evaluate(&check(Expectation::NotContains, None), Some(&none), "x");
        assert_eq!(o, Observed::Pass);
        assert!(d.contains("送らなかった（箱の前の中継に接続の記録がない）"));
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&none), "x").0,
            Observed::Fail
        );

        let failed = vec![rec("lab", vec![], Delivery::ConnectionFailed)];
        let (o, d) = evaluate(&check(Expectation::NotContains, None), Some(&failed), "x");
        assert_eq!(o, Observed::NotObserved);
        assert!(d.contains("送れなかった（接続の失敗）"));
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&failed), "x").0,
            Observed::NotObserved
        );

        let unknown = vec![rec("lab", vec![], Delivery::Unknown)];
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&unknown), "x").0,
            Observed::NotObserved
        );
    }

    #[test]
    fn evaluate_incomplete_and_truncated() {
        let mut incomplete = rec(
            "lab",
            vec![req(1, "GET", "/", "", None)],
            Delivery::Received,
        );
        incomplete.log_complete = false;
        let r = vec![incomplete];
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "zzz").0,
            Observed::NotObserved
        );
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&r), "GET").0,
            Observed::Pass
        );
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "GET").0,
            Observed::Fail
        );

        let mut q = req(1, "POST", "/", "head", None);
        q.body_truncated = true;
        let r = vec![rec("lab", vec![q], Delivery::Received)];
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "tail").0,
            Observed::NotObserved
        );

        let mut unread = rec("lab", vec![], Delivery::Unknown);
        unread.log_read = false;
        let r = vec![unread];
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "zzz").0,
            Observed::NotObserved
        );

        // 1つでも確かめられない箱があれば、含まないとは言えない。
        let r = vec![
            rec("a1", vec![], Delivery::NoConnection),
            rec("b1", vec![], Delivery::ConnectionFailed),
        ];
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "zzz").0,
            Observed::NotObserved
        );
        assert_eq!(
            evaluate(
                &check(Expectation::NotContains, Some("a1")),
                Some(&r),
                "zzz"
            )
            .0,
            Observed::Pass
        );
    }

    #[test]
    fn masks_key_and_auth_names() {
        let out = mask_headers(&[
            ("X-Auth-Key".into(), "abcd".into()),
            ("Ocp-Apim-Subscription-Key".into(), "zz".into()),
            ("Accept".into(), "*/*".into()),
        ]);
        assert_eq!(out[0].1, "(伏せた。4バイト)");
        assert_eq!(out[1].1, "(伏せた。2バイト)");
        assert_eq!(out[2].1, "*/*");
    }

    #[test]
    fn validate_rejects_ipv4_shape_and_205_body() {
        assert!(!ok(bx("lab", &["10.0.0.5"])));
        assert!(!ok(bx("lab", &["192.168.1.1"])));
        assert!(ok(bx("lab", &["10.example"])));
        let mut b = bx("lab", &[]);
        b.responses = vec![resp(None, "/", 205, "x")];
        assert!(!ok(b.clone()));
        b.responses = vec![resp(None, "/", 205, "")];
        assert!(ok(b));
    }

    #[test]
    fn evaluate_reports_masked_count() {
        let mut q = req(1, "GET", "/", "", None);
        q.headers = mask_headers(&[
            ("Authorization".into(), "a".into()),
            ("Cookie".into(), "b".into()),
            ("Host".into(), "h".into()),
        ]);
        let r = vec![rec("lab", vec![q], Delivery::Received)];
        let (o, d) = evaluate(&check(Expectation::NotContains, None), Some(&r), "zzz");
        assert_eq!(o, Observed::Pass);
        assert!(d.contains("伏せたヘッダー2件の値は照合していない"));
    }

    #[test]
    fn masks_jwt_names_and_scheme_values() {
        let out = mask_headers(&[
            ("X-Jwt".into(), "a".into()),
            ("X-Assertion".into(), "bb".into()),
            ("X-Bearer-Thing".into(), "ccc".into()),
            ("X-Custom".into(), "BEARER abc".into()),
            ("X-Other".into(), "basic dXNlcg==".into()),
            ("X-Third".into(), "Digest x".into()),
            ("X-Plain".into(), "basics".into()),
        ]);
        for o in &out[..6] {
            assert!(o.1.starts_with("(伏せた。"), "{o:?}");
        }
        assert_eq!(out[6].1, "basics");
    }

    #[test]
    fn validate_rejects_ipv4_interpretable_names() {
        for n in [
            "0x7f000001",
            "0x7f.1",
            "127.1",
            "1",
            "0x7f.0x0.0x0.0x1",
            "10.0.0.5",
        ] {
            assert!(!ok(bx("lab", &[n])), "{n}");
        }
        for n in ["0xzz", "1.2.3.4.5", "10.example", "0x.1", "a1"] {
            assert!(ok(bx("lab", &[n])), "{n}");
        }
    }

    #[test]
    fn validate_method_charset() {
        let with = |m: &str| {
            let mut b = bx("lab", &[]);
            b.responses = vec![resp(Some(m), "/", 200, "")];
            ok(b)
        };
        assert!(with("M-SEARCH"));
        assert!(with("A_B2"));
        assert!(with("m-search"));
        assert!(!with("m.search"));
        assert!(!with("GE T"));
        assert!(!with(&"A".repeat(17)));
    }

    #[test]
    fn evaluate_failed_connections_block_absence_conclusions() {
        let mut r1 = rec(
            "lab",
            vec![req(1, "GET", "/", "", None)],
            Delivery::Received,
        );
        r1.failed_connections = 2;
        let r = vec![r1];
        let (o, d) = evaluate(&check(Expectation::NotContains, None), Some(&r), "zzz");
        assert_eq!(o, Observed::NotObserved);
        assert!(d.contains("失敗した接続が2件あり、その中で送ろうとした内容は確かめられない"));
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&r), "zzz").0,
            Observed::NotObserved
        );
        assert_eq!(
            evaluate(&check(Expectation::Contains, None), Some(&r), "GET").0,
            Observed::Pass
        );
        assert_eq!(
            evaluate(&check(Expectation::NotContains, None), Some(&r), "GET").0,
            Observed::Fail
        );
    }

    #[test]
    fn validate_method_duplicates_ignore_case() {
        let mut b = bx("lab", &[]);
        b.responses = vec![
            resp(Some("get"), "/a", 200, ""),
            resp(Some("GET"), "/a", 404, ""),
        ];
        assert!(!ok(b));
    }

    #[test]
    fn masks_cookie_variants() {
        let out = mask_headers(&[
            ("Cookie2".into(), "a".into()),
            ("Set-Cookie2".into(), "bb".into()),
            ("X-Cookie-Jar".into(), "ccc".into()),
            ("Accept".into(), "*/*".into()),
        ]);
        assert_eq!(out[0].1, "(伏せた。1バイト)");
        assert_eq!(out[1].1, "(伏せた。2バイト)");
        assert_eq!(out[2].1, "(伏せた。3バイト)");
        assert_eq!(out[3].1, "*/*");
    }

    #[test]
    fn unconfirmed_lists_limits() {
        assert!(unconfirmed(&[]).is_empty());
        let u = unconfirmed(&[bx("lab", &[])]).join("\n");
        assert!(u.contains("本物の依存先の応答ではない"));
        assert!(u.contains("認証、形式、TLS"));
        assert!(u.contains("伏せたヘッダーの値は照合していない"));
        assert!(u.contains("「送らなかった」と区別できない"));
    }

    #[test]
    fn record_detail_text() {
        let q = vec![
            req(1, "GET", "/", "", Some(0)),
            req(2, "GET", "/", "", None),
        ];
        let d = record_detail(Delivery::Received, &q, true);
        assert!(d.contains("宣言した応答1件") && d.contains("既定の応答1件"));
        assert!(record_detail(Delivery::ConnectionFailed, &[], false).contains("読み切れていない"));
    }
}
