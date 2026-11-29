//! 読取で見つけた外部依存から、代用・箱をレシピの下書きとして提案する（#259）。
//!
//! 読んだファイルに書かれた接続の記述（`boto3.client("s3")`、`requests.post(...)` など）から
//! 推定するだけで、対象コードもネットワークも動かさない。提案は観測ではなく推定で、
//! 人が了承するまでレシピに入れない（この関数は下書きの JSON を返すだけ）。
//!
//! `Kind::NotProposed` は、接続先がコードに直接書かれていて差し替えられないため、
//! 代用も箱も提案しない場合に使う（Issue の3つ「代用できる・箱にする・判断できない」に加えたもの）。
//!
//! 読む範囲の除外（`scripts`・`tools` など）は、既存の `repository_map::code` の `signals` にそろえた。
//!
//! `Reference` は `repository_map` のものを使わず、ここに置く。あちらは項目と `new` が
//! そのモジュールの中でだけ見える。形は同じ（`path`、`line`）。
#![cfg_attr(not(test), allow(dead_code))]
use super::{
    analysis::{line_at, mask},
    snapshot::{self, Snapshot},
};
use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};

const SCHEMA_VERSION: u32 = 1;
const MAX_REFERENCES: usize = 20;
const MAX_DEPENDENCIES: usize = 64;
const MAX_BUCKETS: usize = 8;
const MAX_CALLS_PER_PATTERN: usize = 60;
const MAX_ARGS_BYTES: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reference {
    pub path: String,
    pub line: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Substitute,
    Box,
    Undetermined,
    NotProposed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchMethod {
    SdkEnvironment,
    AppSetting,
    Hardcoded,
    Unknown,
}
#[derive(Debug, Clone, Serialize)]
pub struct Switch {
    pub method: SwitchMethod,
    pub setting: Option<String>,
    pub references: Vec<Reference>,
    pub detail: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Dependency {
    pub id: String,
    pub technology: String,
    pub kind: Kind,
    pub switch: Switch,
    pub references: Vec<Reference>,
    pub reason: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Proposals {
    pub schema_version: u32,
    pub scope: String,
    pub dependencies: Vec<Dependency>,
    pub recipe_draft: Value,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tech {
    S3,
    DynamoDb,
    Cognito,
    Http,
}
impl Tech {
    fn name(self) -> &'static str {
        match self {
            Tech::S3 => "S3",
            Tech::DynamoDb => "DynamoDB",
            Tech::Cognito => "Cognito",
            Tech::Http => "HTTP",
        }
    }
    fn env_var(self) -> Option<&'static str> {
        match self {
            Tech::S3 => Some("AWS_ENDPOINT_URL_S3"),
            Tech::DynamoDb => Some("AWS_ENDPOINT_URL_DYNAMODB"),
            Tech::Cognito => Some("AWS_ENDPOINT_URL_COGNITO_IDENTITY_PROVIDER"),
            Tech::Http => None,
        }
    }
}

fn excluded(path: &str) -> bool {
    snapshot::test_file(path)
        || !snapshot::source(path)
        || path
            .split('/')
            .any(|p| matches!(p, "examples" | "fixtures" | "scripts" | "tools" | "cdk"))
}

struct Call<'a> {
    text: &'a str,
    head: usize,
    args_start: usize,
    args: &'a str,
    masked_args: &'a str,
}
impl Call<'_> {
    fn line(&self, offset: usize) -> usize {
        line_at(self.text, self.args_start + offset.min(self.args.len()))
    }
}

/// 対象の呼び出し（`keep` が真のもの）に絞ってから、上限を数える。上限で捨てた件数は `dropped` に足す。
fn find_calls<'a>(
    text: &'a str,
    masked: &'a str,
    re: &Regex,
    keep: impl Fn(&Call, &str) -> bool,
    dropped: &mut usize,
) -> Vec<(Call<'a>, String)> {
    let mut out = vec![];
    for c in re.captures_iter(masked) {
        let Some(m) = c.get(0) else { continue };
        let start = m.end();
        let limit = (start + MAX_ARGS_BYTES).min(masked.len());
        let mut depth = 1usize;
        let mut end = limit;
        for (i, b) in masked.as_bytes()[start..limit].iter().enumerate() {
            match b {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        while !text.is_char_boundary(end) || !masked.is_char_boundary(end) {
            end -= 1;
        }
        let call = Call {
            text,
            head: m.start(),
            args_start: start,
            args: &text[start..end],
            masked_args: &masked[start..end],
        };
        let name = c.get(1).map_or("", |g| g.as_str()).to_string();
        if !keep(&call, &name) {
            continue;
        }
        if out.len() >= MAX_CALLS_PER_PATTERN {
            *dropped += 1;
            continue;
        }
        out.push((call, name));
    }
    out
}

/// `from` から、同じ階層の `,` か閉じ括弧の手前までの終わりを返す。
fn value_end(masked: &str, from: usize) -> usize {
    let mut depth = 0i32;
    for (i, b) in masked.as_bytes()[from..].iter().enumerate() {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth < 0 {
                    return from + i;
                }
            }
            b',' if depth == 0 => return from + i,
            _ => {}
        }
    }
    masked.len()
}

enum Val {
    Env(Option<String>),
    Literal(String),
    Ident(String),
    Other,
}
/// 環境変数や設定の読み出しがあれば、その名前（読めれば）を返す。
fn env_read(orig: &str, masked: &str) -> Option<Option<String>> {
    let m = rx!(r"\bos\s*\.\s*environ\s*\[|\bos\s*\.\s*environ\s*\.\s*get\s*\(|\bos\s*\.\s*getenv\s*\(|\bprocess\s*\.\s*env\b")
        .find(masked)?;
    if m.start() != 0 {
        return None; // 式の先頭が環境変数の読み出しのときだけ、接続先を決めるものとみなす。
    }
    let rest = &orig[m.end()..];
    let name = if masked[m.start()..m.end()].contains("process") {
        rx!(r#"^\s*\.\s*([A-Za-z_][A-Za-z0-9_]*)|^\s*\[\s*["']([A-Za-z0-9_]+)["']\s*\]"#)
            .captures(rest)
            .and_then(|c| c.get(1).or(c.get(2)))
    } else {
        rx!(r#"^\s*["']([A-Za-z0-9_]+)["']"#)
            .captures(rest)
            .and_then(|c| c.get(1))
    };
    Some(name.map(|n| n.as_str().to_string()))
}
fn classify(orig: &str, masked: &str) -> Val {
    let (orig, masked) = (orig.trim(), masked.trim());
    if let Some(name) = env_read(orig, masked) {
        return Val::Env(name);
    }
    let t = orig.trim();
    // f文字列・テンプレートリテラルが、環境変数の読み出しで始まる（`f"{os.environ['X']}/p"`、`${process.env.X}/p`）。
    if let Some(c) = rx!(r#"^(?:f["']\{|["'`]?\$\{|`\$\{)\s*(.*)$"#).captures(t)
        && let Some(name) = env_read(&c[1], &c[1])
    {
        return Val::Env(name);
    }
    // 文字列のリテラルで始まる式は、後ろに何を足しても、接続先はリテラルで決まる。
    if let Some(c) = rx!(r#"(?s)^([rbuf]?)(?:"([^"]*)"|'([^']*)'|`([^`]*)`)"#).captures(t) {
        let body = c.iter().skip(2).flatten().next().map_or("", |m| m.as_str());
        let templated = (&c[1] == "f" || t[c[1].len()..].starts_with('`')) && body.contains('{');
        if !templated {
            return Val::Literal(body.to_string());
        }
    }
    if let Some(c) = rx!(r"^([A-Za-z_][A-Za-z0-9_]*)\s*($|[^A-Za-z0-9_.(\[])").captures(t) {
        return Val::Ident(c[1].to_string());
    }
    Val::Other
}

struct Resolved {
    value: Val,
    references: Vec<Reference>,
}
/// 値が変数なら、同じファイルの中の単純な代入（`NAME = ...`）を探して読む。
fn resolve(call: &Call, masked: &str, path: &str, start: usize, end: usize) -> Resolved {
    let orig = &call.args[start..end];
    let line = Reference {
        path: path.into(),
        line: call.line(start),
    };
    let mut value = classify(orig, &call.masked_args[start..end]);
    let mut references = vec![line.clone()];
    if let Val::Ident(name) = &value {
        // 呼び出しの引数ではなく、ファイル全体から代入の行を探す。
        let re = Regex::new(&format!(
            r"(?m)^[ \t]*(?:(?:export\s+)?(?:const|let|var)\s+)?{}\s*(?::[^=\n]+)?=[^=]",
            regex::escape(name)
        ))
        .expect("識別子はエスケープ済み");
        let found = re
            .find_iter(call.text)
            .find(|m| !masked[m.start()..m.end()].trim().is_empty());
        value = Val::Other;
        if let Some(m) = found {
            let last = call.text[m.start()..m.end()]
                .chars()
                .next_back()
                .map_or(1, char::len_utf8);
            let rhs_start = m.end() - last;
            let rhs_end = call.text[rhs_start..]
                .find('\n')
                .map_or(call.text.len(), |n| rhs_start + n);
            let rhs = classify(&call.text[rhs_start..rhs_end], &masked[rhs_start..rhs_end]);
            if matches!(rhs, Val::Env(_) | Val::Literal(_)) {
                value = rhs;
                let assigned = Reference {
                    path: path.into(),
                    line: line_at(call.text, m.start()),
                };
                if assigned != line {
                    references.push(assigned);
                }
            }
        }
    }
    Resolved { value, references }
}

struct Found {
    tech: Tech,
    path: String,
    call_line: usize,
    switch: Switch,
    kind: Kind,
    reason: String,
}

/// `from` から先の空白（全角を含む）を、文字単位で読み飛ばす。
fn skip_space(s: &str, mut from: usize) -> usize {
    while let Some(c) = s[from..].chars().next().filter(|c| c.is_whitespace()) {
        from += c.len_utf8();
    }
    from
}
fn aws_switch(tech: Tech, call: &Call, masked: &str, path: &str) -> Switch {
    let var = tech.env_var().unwrap_or_default();
    let found = rx!(r"\bendpoint_url\s*=|\bendpoint\s*:")
        .find_iter(call.masked_args)
        .find(|m| !call.masked_args[m.end()..].starts_with('='))
        .map(|m| skip_space(call.args, m.end()))
        .map(|start| (start, value_end(call.masked_args, start)))
        // `endpoint_url=None`・`endpoint: undefined` は、指定が無いのと同じ。
        .filter(|(a, b)| !matches!(call.args[*a..*b].trim(), "None" | "undefined"));
    let Some((start, end)) = found else {
        return Switch {
            method: SwitchMethod::SdkEnvironment,
            setting: Some(var.into()),
            references: vec![Reference {
                path: path.into(),
                line: line_at(call.text, call.head),
            }],
            detail: format!(
                "呼び出しに接続先の指定が無い。AWS SDK の接続先の環境変数（`{var}`）で差し替えられる見込み。\
                 SDK の版と言語によっては読まない（C++ の SDK は自動では読まないという報告がある）。"
            ),
        };
    };
    let r = resolve(call, masked, path, start, end);
    match r.value {
        Val::Env(name) => Switch {
            method: SwitchMethod::AppSetting,
            detail: format!(
                "接続先をアプリ独自の設定{}から読んでいる。この設定を試験用の接続先に向ければ差し替えられる。",
                name.as_deref()
                    .map_or(String::new(), |n| format!("（`{n}`）"))
            ),
            setting: name,
            references: r.references,
        },
        Val::Literal(url) => Switch {
            method: SwitchMethod::Hardcoded,
            setting: None,
            references: r.references,
            detail: format!(
                "接続先（`{}`）がコードに直接書かれていて、設定では差し替えられない。",
                url.chars().take(80).collect::<String>()
            ),
        },
        _ => Switch {
            method: SwitchMethod::Unknown,
            setting: None,
            references: r.references,
            detail: "接続先を指定しているが、値の出どころを同じファイルから追えない。".into(),
        },
    }
}

fn aws_kind(tech: Tech, s: &Switch) -> (Kind, String) {
    match (s.method, tech) {
        (SwitchMethod::SdkEnvironment | SwitchMethod::AppSetting, Tech::S3) => (
            Kind::Substitute,
            "基盤に S3 の代用品（moto）があり、接続先を差し替えられる見込みのため、代用を提案する。".into(),
        ),
        (SwitchMethod::SdkEnvironment | SwitchMethod::AppSetting, _) => (
            Kind::Box,
            format!(
                "{} の代用品は基盤に無いので、箱を提案する。箱はHTTPで受けて宣言した応答を返すだけで、\
                 DynamoDB や Cognito の振る舞いはまねない。応答を宣言する手間が大きい。",
                tech.name()
            ),
        ),
        (SwitchMethod::Hardcoded, _) => (
            Kind::NotProposed,
            "接続先がコードに直接書かれていて差し替えられない。代用を置いても届かないので、代用も箱も提案しない。".into(),
        ),
        (SwitchMethod::Unknown, _) => (
            Kind::Undetermined,
            "接続先をコードから特定できないので、判断できない。".into(),
        ),
    }
}

fn http_found(call: &Call, masked: &str, path: &str) -> Option<Found> {
    let call_line = line_at(call.text, call.head);
    let first_end = value_end(call.masked_args, 0);
    let first = &call.args[..first_end];
    let keyword = |s: &str| rx!(r"^\s*[A-Za-z_][A-Za-z0-9_]*\s*=").is_match(s) && !s.contains("==");
    let range = if first.trim().is_empty() || keyword(first) {
        // 位置引数が無い。キーワード引数 `url=` があればそれを接続先として読む。
        rx!(r"\burl\s*=")
            .find_iter(call.masked_args)
            .find(|m| !call.masked_args[m.end()..].starts_with('='))
            .map(|m| skip_space(call.args, m.end()))
            .map(|a| (a, value_end(call.masked_args, a)))
    } else {
        Some((0, first_end))
    };
    let Some((start, end)) = range else {
        return Some(unknown_http(call, path, call_line, vec![]));
    };
    let r = resolve(call, masked, path, start, end);
    let (method, setting, detail, kind, reason, references) = match r.value {
        Val::Env(name) => (
            SwitchMethod::AppSetting,
            name.clone(),
            format!(
                "URL をアプリ独自の設定{}から読んでいる。この設定を箱の名前に向ければ差し替えられる。",
                name.as_deref()
                    .map_or(String::new(), |n| format!("（`{n}`）"))
            ),
            Kind::Box,
            "代用品が無い、または接続先の仕様が手に入らない外部のHTTPなので、箱を提案する。"
                .to_string(),
            r.references,
        ),
        Val::Literal(url) => {
            let lower = url.to_ascii_lowercase();
            if url.is_empty() || (url.starts_with('/') && !url.starts_with("//")) {
                return None; // アプリ自身のAPI（同じ起源）。外部依存にしない。
            }
            let origin = rx!(r"^((?:https?:)?//[^/?#\s]*)")
                .captures(&lower)
                .map_or(String::new(), |c| c[1].to_string());
            let reason = if lower.starts_with("https://") {
                format!(
                    "接続先（`{origin}`）がコードに直接書かれた https:// で差し替えられない。箱は HTTP だけで TLS を受けないので、提案しない。"
                )
            } else if lower.starts_with("http://") {
                format!(
                    "接続先（`{origin}`）がコードに直接書かれていて差し替えられない。試験用ネットワークで同じ名前を受ければ届く可能性はあるが、\
                     外部の本物の名前を試験の中で奪うことになるので、箱は提案しない。"
                )
            } else if lower.starts_with("//") {
                format!(
                    "接続先（`{origin}`）がスキームの無い外部のURLとして、コードに直接書かれていて差し替えられない。箱は提案しない。"
                )
            } else {
                return Some(unknown_http(call, path, call_line, r.references));
            };
            (
                SwitchMethod::Hardcoded,
                None,
                format!(
                    "URL（`{}`）がコードに直接書かれている。",
                    url.chars().take(80).collect::<String>()
                ),
                Kind::NotProposed,
                reason,
                r.references,
            )
        }
        _ => {
            return Some(unknown_http(call, path, call_line, r.references));
        }
    };
    Some(Found {
        tech: Tech::Http,
        path: path.into(),
        call_line,
        switch: Switch {
            method,
            setting,
            references,
            detail,
        },
        kind,
        reason,
    })
}
fn unknown_http(_call: &Call, path: &str, call_line: usize, references: Vec<Reference>) -> Found {
    Found {
        tech: Tech::Http,
        path: path.into(),
        call_line,
        switch: Switch {
            method: SwitchMethod::Unknown,
            setting: None,
            references,
            detail: "URL の出どころを同じファイルから追えない。".into(),
        },
        kind: Kind::Undetermined,
        reason: "接続先をコードから特定できないので、判断できない。".into(),
    }
}

fn scan_file(path: &str, text: &str, dropped: &mut usize) -> Vec<Found> {
    let masked = mask(text, path.ends_with(".rs"), path.ends_with(".py"));
    let mut out = vec![];
    // AWS SDK
    let aws = find_calls(
        text,
        &masked,
        rx!(r"\.\s*(?:client|resource)\s*\("),
        |c, _| rx!(r#"^\s*["'](?:s3|dynamodb|cognito-idp)["']"#).is_match(c.args),
        dropped,
    );
    let mut aws: Vec<(Call, Tech)> = aws
        .into_iter()
        .map(|(c, _)| {
            let svc = rx!(r#"^\s*["']([a-z0-9-]+)["']"#)
                .captures(c.args)
                .map(|m| m[1].to_string());
            let tech = match svc.as_deref() {
                Some("s3") => Tech::S3,
                Some("dynamodb") => Tech::DynamoDb,
                _ => Tech::Cognito,
            };
            (c, tech)
        })
        .collect();
    for (c, name) in find_calls(
        text,
        &masked,
        rx!(r"\b(S3Client|DynamoDBClient|CognitoIdentityProviderClient)\s*\("),
        |c, _| !masked[..c.head].trim_end().ends_with("class"),
        dropped,
    ) {
        let tech = match name.as_str() {
            "S3Client" => Tech::S3,
            "DynamoDBClient" => Tech::DynamoDb,
            _ => Tech::Cognito,
        };
        aws.push((c, tech));
    }
    for (c, tech) in &aws {
        let switch = aws_switch(*tech, c, &masked, path);
        let (kind, reason) = aws_kind(*tech, &switch);
        out.push(Found {
            tech: *tech,
            path: path.into(),
            call_line: line_at(text, c.head),
            switch,
            kind,
            reason,
        });
    }
    // HTTP
    let patterns: [&Regex; 5] = [
        rx!(r"\brequests\s*\.\s*(?:get|post|put|patch|delete|head|options)\s*\("),
        rx!(r"\burllib\s*\.\s*request\s*\.\s*(?:urlopen|Request)\s*\("),
        rx!(r"\bhttpx\s*\.\s*(?:get|post|put|patch|delete|head|options)\s*\("),
        rx!(r"\baxios\s*\.\s*(?:get|post|put|patch|delete|head|options)\s*\("),
        rx!(r"\bfetch\s*\("),
    ];
    for re in patterns {
        let keep = |c: &Call, _: &str| {
            let head = &masked[c.head..];
            if head.starts_with("fetch") {
                let before = masked[..c.head].trim_end();
                if before.ends_with('.')
                    || before.ends_with("function")
                    || before.ends_with("def")
                    || before.ends_with("fn")
                {
                    return false;
                }
            }
            // `urlopen(req)` の `req` が `urllib.request.Request(...)` の代入なら、Request の側で数えている。
            if head.contains("urlopen") {
                let first = c.masked_args[..value_end(c.masked_args, 0)].trim();
                if rx!(r"^[A-Za-z_][A-Za-z0-9_]*$").is_match(first) {
                    let assigned = Regex::new(&format!(
                        r"(?m)^[ \t]*{}\s*=\s*urllib\s*\.\s*request\s*\.\s*Request\s*\(",
                        regex::escape(first)
                    ))
                    .expect("識別子はエスケープ済み");
                    if assigned.is_match(&masked) {
                        return false;
                    }
                }
            }
            true
        };
        for (c, _) in find_calls(text, &masked, re, keep, dropped) {
            if let Some(f) = http_found(&c, &masked, path) {
                out.push(f);
            }
        }
    }
    out
}

fn read_files(s: &Snapshot) -> Vec<(&str, &str)> {
    s.files
        .iter()
        .filter(|(p, _)| !excluded(p))
        .filter_map(|(p, v)| v.as_str().map(|t| (p.as_str(), t)))
        .collect()
}

fn valid_bucket(n: &str) -> bool {
    let b = n.as_bytes();
    (3..=63).contains(&n.len())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-'))
        && b[0].is_ascii_alphanumeric()
        && b[b.len() - 1].is_ascii_alphanumeric()
        && !n.contains("..")
        && !rx!(r"^\d+\.\d+\.\d+\.\d+$").is_match(n)
        && !["xn--", "sthree-", "amzn-s3-demo-"]
            .iter()
            .any(|p| n.starts_with(p))
        && !["-s3alias", "--ol-s3", ".mrap", "--x-s3", "--table-s3"]
            .iter()
            .any(|p| n.ends_with(p))
}
fn buckets(files: &[(&str, &str)], paths: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for (path, text) in files {
        if !paths.contains(path) {
            continue;
        }
        let masked = mask(text, path.ends_with(".rs"), path.ends_with(".py"));
        for c in rx!(r#"(?i)\bbucket(?:_?name)?\s*[:=]\s*["']([^"'\s]+)["']"#).captures_iter(text) {
            let Some(m) = c.get(0) else { continue };
            if masked
                .get(m.start()..m.start() + 6)
                .is_none_or(|h| h.trim().is_empty())
            {
                continue;
            }
            let name = c[1].to_string();
            if valid_bucket(&name) && !out.contains(&name) && out.len() < MAX_BUCKETS {
                out.push(name);
            }
        }
    }
    out
}

fn box_name(d: &Dependency) -> String {
    let raw = match (d.technology.as_str(), &d.switch.setting) {
        ("HTTP", Some(s)) => s.to_ascii_lowercase(),
        ("HTTP", None) => "external-api".to_string(),
        ("Cognito", _) => "cognito-idp".to_string(),
        (t, _) => t.to_ascii_lowercase(),
    };
    let mut name = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    for suffix in ["-base-url", "-url", "-uri", "-endpoint", "-host"] {
        if let Some(n) = name.strip_suffix(suffix)
            && !n.is_empty()
        {
            name = n.to_string();
            break;
        }
    }
    let name = name.trim_matches('-').to_string();
    if name.is_empty() { "box".into() } else { name }
}

pub fn propose(snapshot: &Snapshot) -> Proposals {
    let mut deps: Vec<Dependency> = vec![];
    let mut index: HashMap<(String, String, SwitchMethod, Option<String>, String), usize> =
        HashMap::new();
    let mut dropped = 0usize;
    let mut call_dropped = 0usize;
    for (path, text) in read_files(snapshot) {
        for f in scan_file(path, text, &mut call_dropped) {
            let key = (
                f.path.clone(),
                f.tech.name().to_string(),
                f.switch.method,
                f.switch.setting.clone(),
                f.reason.clone(),
            );
            if let Some(&i) = index.get(&key) {
                let d = &mut deps[i];
                let call = Reference {
                    path: f.path.clone(),
                    line: f.call_line,
                };
                if d.references.len() < MAX_REFERENCES && !d.references.contains(&call) {
                    d.references.push(call);
                }
                for r in f.switch.references {
                    if d.switch.references.len() < MAX_REFERENCES
                        && !d.switch.references.contains(&r)
                    {
                        d.switch.references.push(r);
                    }
                }
                continue;
            }
            if deps.len() >= MAX_DEPENDENCIES {
                dropped += 1;
                continue;
            }
            index.insert(key, deps.len());
            deps.push(Dependency {
                id: format!("{}-{}", f.tech.name().to_ascii_lowercase(), deps.len() + 1),
                technology: f.tech.name().into(),
                kind: f.kind,
                references: vec![Reference {
                    path: f.path,
                    line: f.call_line,
                }],
                switch: f.switch,
                reason: f.reason,
            });
        }
    }

    let mut notes = vec![
        "この提案は、読んだファイルに書かれた接続の記述からの推定で、実行して観測したものではない。".to_string(),
    ];
    let unread = snapshot.truncated
        || snapshot.inventory.iter().any(|e| {
            !excluded(&e.path) && !snapshot.files.get(&e.path).is_some_and(Value::is_string)
        });
    if unread {
        notes.push("読んでいないファイルがあり、見つけていない依存がありうる。".into());
    }
    if call_dropped > 0 {
        notes.push(format!(
            "1つのファイルで同じ種類の呼び出しが{MAX_CALLS_PER_PATTERN}件を超えたため、{call_dropped}件を読んでいない。"
        ));
    }
    if dropped > 0 {
        notes.push(format!(
            "依存が{MAX_DEPENDENCIES}件を超えたため、{dropped}件を載せていない。"
        ));
    }

    let files = read_files(snapshot);
    let s3_paths: Vec<&str> = deps
        .iter()
        .filter(|d| d.kind == Kind::Substitute && d.technology == "S3")
        .map(|d| d.references[0].path.as_str())
        .collect();
    let mut substitutes = vec![];
    if !s3_paths.is_empty() {
        let mut names = buckets(&files, &s3_paths);
        if names.is_empty() {
            names.push("<bucket>".into());
            notes.push("コードからバケット名を読めなかった。`<bucket>` を、使うバケット名に置き換えること。".into());
        } else {
            notes.push(
                "バケット名はコードの文字列から拾った。実際に使う名前か確かめること。".into(),
            );
        }
        substitutes.push(json!({"kind": "s3", "service": "s3", "buckets": names}));
    }
    let mut app_env: BTreeMap<String, String> = BTreeMap::new();
    let mut boxes: Vec<Value> = vec![];
    let mut box_names: Vec<String> = vec![];
    for d in &deps {
        let setting = d.switch.setting.clone();
        match (d.kind, d.switch.method) {
            (Kind::Substitute, SwitchMethod::AppSetting) => {
                if let Some(s) = setting {
                    app_env.entry(s).or_insert_with(|| "http://s3:5000".into());
                }
            }
            (Kind::Box, method) => {
                let name = box_name(d);
                if let Some(s) = setting
                    && matches!(
                        method,
                        SwitchMethod::AppSetting | SwitchMethod::SdkEnvironment
                    )
                {
                    app_env.entry(s).or_insert_with(|| format!("http://{name}"));
                }
                if !box_names.contains(&name) {
                    box_names.push(name.clone());
                    boxes.push(
                        json!({"name": name, "aliases": [], "protocol": "http", "responses": []}),
                    );
                }
            }
            _ => {}
        }
    }
    if !app_env.is_empty() {
        notes.push(
            "基盤は代用品に `AWS_ENDPOINT_URL_S3` を渡すが、アプリ独自の設定や箱への接続先は、人が `app_env` に書く必要がある。".into(),
        );
    }
    if !boxes.is_empty() {
        notes.push(
            "箱の `responses` は空の下書き。接続先の仕様に合わせて、人が応答を宣言すること。"
                .into(),
        );
    }
    let app_env: Map<String, Value> = app_env
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    Proposals {
        schema_version: SCHEMA_VERSION,
        scope:
            "読んだファイルに書かれた接続の記述から推定した提案。実行や通信で確かめたものではない。"
                .into(),
        dependencies: deps,
        recipe_draft: json!({
            "containers": {"substitutes": substitutes, "boxes": boxes},
            "app_env": app_env,
            "status": "draft",
            "note": "下書き。人が了承するまでレシピに入れない",
        }),
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(json: &str) -> Proposals {
        propose(
            &serde_json::from_str::<Snapshot>(json)
                .unwrap()
                .validate()
                .unwrap(),
        )
    }
    fn dep<'a>(p: &'a Proposals, path: &str, tech: &str) -> Vec<&'a Dependency> {
        p.dependencies
            .iter()
            .filter(|d| d.technology == tech && d.references[0].path == path)
            .collect()
    }
    fn lines(refs: &[Reference]) -> Vec<usize> {
        refs.iter().map(|r| r.line).collect()
    }

    #[test]
    fn s3_app_gets_substitute_with_sdk_environment_and_lines() {
        let p = load(include_str!("../../tests/fixtures/stand_ins/s3-app.json"));
        // コメントの中と試験のファイルの記述は拾わない。
        assert_eq!(p.dependencies.len(), 1);
        let d = &p.dependencies[0];
        assert_eq!((d.technology.as_str(), d.kind), ("S3", Kind::Substitute));
        assert_eq!(d.switch.method, SwitchMethod::SdkEnvironment);
        assert_eq!(d.switch.setting.as_deref(), Some("AWS_ENDPOINT_URL_S3"));
        assert_eq!(lines(&d.switch.references), [4]);
        assert_eq!(d.references[0].path, "app/storage.py");
        assert!(d.switch.detail.contains("C++"));
        let c = &p.recipe_draft["containers"];
        assert_eq!(
            c["substitutes"],
            json!([{"kind": "s3", "service": "s3", "buckets": ["fake-uploads"]}])
        );
        assert_eq!(c["boxes"], json!([]));
        assert_eq!(p.recipe_draft["status"], "draft");
        assert!(p.notes[0].contains("推定"));
        assert!(!p.notes.iter().any(|n| n.contains("読んでいない")));
        assert!(p.scope.contains("推定"));
    }

    #[test]
    fn unread_source_files_are_noted() {
        let p = load(include_str!(
            "../../tests/fixtures/stand_ins/s3-app-unread.json"
        ));
        assert!(
            p.notes
                .iter()
                .any(|n| n.contains("読んでいないファイルがあり"))
        );
        assert!(p.notes.iter().any(|n| n.contains("<bucket>")));
        assert_eq!(
            p.recipe_draft["containers"]["substitutes"][0]["buckets"],
            json!(["<bucket>"])
        );
    }

    #[test]
    fn app_setting_endpoint_is_read_from_env_and_lands_in_app_env() {
        let p = load(include_str!(
            "../../tests/fixtures/stand_ins/s3-settings.json"
        ));
        let d = &dep(&p, "notes/storage.py", "S3")[0];
        assert_eq!(
            (d.kind, d.switch.method),
            (Kind::Substitute, SwitchMethod::AppSetting)
        );
        assert_eq!(d.switch.setting.as_deref(), Some("NOTES_S3_ENDPOINT"));
        assert_eq!(lines(&d.switch.references), [6]);
        // 変数を経由しても、代入の行から環境変数の名前を読む。
        let i = &dep(&p, "notes/ident.py", "S3")[0];
        assert_eq!(i.switch.method, SwitchMethod::AppSetting);
        assert_eq!(i.switch.setting.as_deref(), Some("IDENT_S3_URL"));
        assert_eq!(lines(&i.switch.references), [5, 4]);
        let env = &p.recipe_draft["app_env"];
        assert_eq!(env["NOTES_S3_ENDPOINT"], "http://s3:5000");
        assert_eq!(env["IDENT_S3_URL"], "http://s3:5000");
        assert_eq!(
            p.recipe_draft["containers"]["substitutes"][0]["buckets"],
            json!(["fake-notes"])
        );
        assert!(p.notes.iter().any(|n| n.contains("app_env")));
    }

    #[test]
    fn hardcoded_endpoint_is_not_proposed() {
        let p = load(include_str!(
            "../../tests/fixtures/stand_ins/hardcoded.json"
        ));
        let d = &p.dependencies[0];
        assert_eq!(
            (d.kind, d.switch.method),
            (Kind::NotProposed, SwitchMethod::Hardcoded)
        );
        assert_eq!(lines(&d.switch.references), [2]);
        assert!(d.reason.contains("差し替えられない"));
        assert_eq!(p.recipe_draft["containers"]["substitutes"], json!([]));
        assert_eq!(p.recipe_draft["containers"]["boxes"], json!([]));
        assert_eq!(p.recipe_draft["app_env"], json!({}));
    }

    #[test]
    fn http_app_setting_becomes_box_and_urls_are_grouped() {
        let p = load(include_str!("../../tests/fixtures/stand_ins/http-app.json"));
        let d = dep(&p, "lab/client.py", "HTTP");
        assert_eq!(d.len(), 1, "同じファイル・同じ差し替え方は1つにまとめる");
        let d = d[0];
        assert_eq!(
            (d.kind, d.switch.method),
            (Kind::Box, SwitchMethod::AppSetting)
        );
        assert_eq!(d.switch.setting.as_deref(), Some("LAB_API_URL"));
        assert_eq!(lines(&d.references), [8, 12]);
        assert_eq!(lines(&d.switch.references), [8, 4, 12]);
        assert_eq!(
            p.recipe_draft["containers"]["boxes"],
            json!([
                {"name": "lab-api", "aliases": [], "protocol": "http", "responses": []},
                {"name": "partner", "aliases": [], "protocol": "http", "responses": []}
            ])
        );
        assert_eq!(p.recipe_draft["app_env"]["LAB_API_URL"], "http://lab-api");
        // 環境変数を同じ行で読む fetch も箱にする。アプリ自身の相対パスは依存にしない。
        let w = dep(&p, "web/api.ts", "HTTP");
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].switch.setting.as_deref(), Some("PARTNER_URL"));
    }

    #[test]
    fn http_literals_are_not_proposed_and_unknown_is_undetermined() {
        let p = load(include_str!("../../tests/fixtures/stand_ins/http-app.json"));
        let s = &dep(&p, "lab/secure.py", "HTTP")[0];
        assert_eq!(
            (s.kind, s.switch.method),
            (Kind::NotProposed, SwitchMethod::Hardcoded)
        );
        assert!(s.reason.contains("TLS"));
        let h = &dep(&p, "lab/plain.py", "HTTP")[0];
        assert_eq!(
            (h.kind, h.switch.method),
            (Kind::NotProposed, SwitchMethod::Hardcoded)
        );
        assert!(h.reason.contains("legacy.example.invalid") && h.reason.contains("奪う"));
        let u = &dep(&p, "lab/unknown.py", "HTTP")[0];
        assert_eq!(
            (u.kind, u.switch.method),
            (Kind::Undetermined, SwitchMethod::Unknown)
        );
        let names = p.recipe_draft["containers"]["boxes"].to_string();
        assert!(!names.contains("legacy") && !names.contains("secure"));
    }

    #[test]
    fn dynamodb_and_cognito_get_boxes_or_nothing() {
        let p = load(include_str!("../../tests/fixtures/stand_ins/dynamo.json"));
        let d = &dep(&p, "svc/db.py", "DynamoDB")[0];
        assert_eq!(
            (d.kind, d.switch.method),
            (Kind::Box, SwitchMethod::SdkEnvironment)
        );
        assert_eq!(
            d.switch.setting.as_deref(),
            Some("AWS_ENDPOINT_URL_DYNAMODB")
        );
        assert!(d.reason.contains("振る舞いはまねない"));
        assert_eq!(dep(&p, "svc/js.ts", "DynamoDB")[0].kind, Kind::Box);
        let c = &dep(&p, "svc/js.ts", "Cognito")[0];
        assert_eq!(
            (c.kind, c.switch.method),
            (Kind::NotProposed, SwitchMethod::Hardcoded)
        );
        let l = &dep(&p, "svc/lost.py", "Cognito")[0];
        assert_eq!(
            (l.kind, l.switch.method),
            (Kind::Undetermined, SwitchMethod::Unknown)
        );
        let boxes = p.recipe_draft["containers"]["boxes"].as_array().unwrap();
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0]["name"], "dynamodb");
        assert_eq!(p.recipe_draft["containers"]["substitutes"], json!([]));
    }

    fn inline(files: &[(&str, &str)]) -> Proposals {
        let inv: Vec<Value> = files
            .iter()
            .map(|(p, _)| json!({"path": p, "mode": "100644"}))
            .collect();
        let f: Map<String, Value> = files
            .iter()
            .map(|(p, t)| (p.to_string(), json!(t)))
            .collect();
        let v = json!({"schema": 1, "fullName": "example/inline", "reference": "main",
            "commit": "c".repeat(40), "inventory": inv, "files": f, "omitted": []});
        load(&v.to_string())
    }

    #[test]
    fn env_in_the_tail_does_not_make_the_destination_a_setting() {
        let p = inline(&[(
            "a.py",
            "import os, requests\nrequests.get(\"https://api.example.invalid/?token=\" + os.getenv(\"TOKEN\"))\n",
        )]);
        let d = &p.dependencies[0];
        assert_eq!(
            (d.kind, d.switch.method),
            (Kind::NotProposed, SwitchMethod::Hardcoded)
        );
        assert!(!p.recipe_draft.to_string().contains("TOKEN"));
        let p = inline(&[
            (
                "b.py",
                "import os, requests\nrequests.get(f\"{os.environ['X_URL']}/path\")\n",
            ),
            ("c.ts", "fetch(`${process.env.Y_URL}/path`);\n"),
        ]);
        assert!(
            p.dependencies
                .iter()
                .all(|d| d.switch.method == SwitchMethod::AppSetting)
        );
        let names: Vec<_> = p
            .dependencies
            .iter()
            .map(|d| d.switch.setting.clone().unwrap())
            .collect();
        assert_eq!(names, ["X_URL", "Y_URL"]);
    }

    #[test]
    fn non_ascii_text_does_not_panic() {
        let p = inline(&[(
            "a.py",
            "import boto3\ns3 = boto3.client(\"s3\", endpoint_url=\u{3000}\u{3000}MAKE())\nBucket=\"ü-bucket\"\nX=é\n",
        )]);
        assert_eq!(p.dependencies[0].switch.method, SwitchMethod::Unknown);
        let p = inline(&[(
            "b.py",
            "import os, requests\nU=\u{3000}os.environ[\"Q\"]\nrequests.get(U)\n",
        )]);
        assert_eq!(p.dependencies[0].switch.method, SwitchMethod::AppSetting);
    }

    #[test]
    fn fixed_urls_are_split_by_origin() {
        let p = inline(&[(
            "a.py",
            "import requests\nrequests.get(\"https://one.example.invalid/a\")\nrequests.get(\"https://two.example.invalid:8443/b\")\nrequests.get(\"https://one.example.invalid/c\")\n",
        )]);
        assert_eq!(p.dependencies.len(), 2);
        assert!(
            p.dependencies[0]
                .reason
                .contains("https://one.example.invalid`")
        );
        assert!(
            p.dependencies[1]
                .reason
                .contains("two.example.invalid:8443")
        );
        assert_eq!(p.dependencies[0].references.len(), 2);
    }

    #[test]
    fn urlopen_is_dropped_only_for_a_request_variable() {
        let p = inline(&[(
            "a.py",
            "import urllib.request\nreq = urllib.request.Request(\"http://x.example.invalid/\")\nurllib.request.urlopen(req)\n",
        )]);
        assert_eq!(p.dependencies.len(), 1);
        assert_eq!(p.dependencies[0].references[0].line, 2);
        let p = inline(&[(
            "b.py",
            "import urllib.request\nurllib.request.urlopen(other)\nurllib.request.urlopen(urllib.request.Request(\"http://y.example.invalid/\"))\n",
        )]);
        let kinds: Vec<_> = p.dependencies.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, [Kind::Undetermined, Kind::NotProposed]);
    }

    #[test]
    fn review_round_two_cases() {
        // 対象外の呼び出しが60件を超えても、後ろの対象を落とさない。
        let mut src = String::from("import boto3\n");
        for _ in 0..70 {
            src.push_str("x = foo.client(\"sqs\")\n");
        }
        src.push_str("s3 = boto3.client(\"s3\")\n");
        let p = inline(&[("a.py", &src)]);
        assert_eq!(p.dependencies.len(), 1);
        assert!(!p.notes.iter().any(|n| n.contains("読んでいない呼び出し")));
        // 対象が上限を超えたら notes に書く。
        let many = "import requests\n".to_string() + &"requests.get(u)\n".repeat(61);
        assert!(
            inline(&[("b.py", &many)])
                .notes
                .iter()
                .any(|n| n.contains("1件を読んでいない"))
        );
        // None / undefined は指定が無いのと同じ。
        let p = inline(&[
            (
                "c.py",
                "import boto3\nboto3.client(\"s3\", endpoint_url=None)\n",
            ),
            ("d.ts", "new S3Client({ endpoint: undefined });\n"),
        ]);
        assert!(
            p.dependencies
                .iter()
                .all(|d| d.switch.method == SwitchMethod::SdkEnvironment)
        );
        // url= キーワード。
        let p = inline(&[(
            "e.py",
            "import requests\nrequests.get(url=\"https://kw.example.invalid/\", timeout=3)\nrequests.post(json={}, url=os.environ[\"KW_URL\"])\nrequests.get(timeout=3)\n",
        )]);
        let ms: Vec<_> = p
            .dependencies
            .iter()
            .map(|d| (d.kind, d.switch.method))
            .collect();
        assert_eq!(
            ms,
            [
                (Kind::NotProposed, SwitchMethod::Hardcoded),
                (Kind::Box, SwitchMethod::AppSetting),
                (Kind::Undetermined, SwitchMethod::Unknown)
            ]
        );
        // `//host` は外部の固定の接続先。`/path` だけがアプリ自身。
        let p = inline(&[(
            "f.ts",
            "fetch(\"//cdn.example.invalid/x.js\");\nfetch(\"/api/x\");\n",
        )]);
        assert_eq!(p.dependencies.len(), 1);
        assert_eq!(p.dependencies[0].switch.method, SwitchMethod::Hardcoded);
        assert!(p.dependencies[0].reason.contains("//cdn.example.invalid"));
    }

    #[test]
    fn serde_values_are_snake_case() {
        assert_eq!(
            serde_json::to_value(Kind::Substitute).unwrap(),
            "substitute"
        );
        assert_eq!(serde_json::to_value(Kind::Box).unwrap(), "box");
        assert_eq!(
            serde_json::to_value(Kind::Undetermined).unwrap(),
            "undetermined"
        );
        assert_eq!(
            serde_json::to_value(Kind::NotProposed).unwrap(),
            "not_proposed"
        );
        assert_eq!(
            serde_json::to_value(SwitchMethod::SdkEnvironment).unwrap(),
            "sdk_environment"
        );
        assert_eq!(
            serde_json::to_value(SwitchMethod::AppSetting).unwrap(),
            "app_setting"
        );
        assert_eq!(
            serde_json::to_value(SwitchMethod::Hardcoded).unwrap(),
            "hardcoded"
        );
        assert_eq!(
            serde_json::to_value(SwitchMethod::Unknown).unwrap(),
            "unknown"
        );
        let p = load(include_str!("../../tests/fixtures/stand_ins/s3-app.json"));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["dependencies"][0]["kind"], "substitute");
        assert_eq!(v["dependencies"][0]["references"][0]["line"], 4);
    }
}
