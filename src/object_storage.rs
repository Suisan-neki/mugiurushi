//! 代用のS3（moto）へのバケットの作成と、保存されたオブジェクトの読み出し（#256）。
//! 基盤が試験専用ネットワークの中のmotoへ、`127.0.0.1:<port>` の中継を通して直接アクセスする。
//! 要求はSigV4で署名する。motoが署名を検査するかどうかは、判定では確かめていない。
use crate::trial::{Expectation, Observed, TrialCheck};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// 読み出すオブジェクトの件数の上限。
pub const MAX_OBJECTS: usize = 100;
/// 1件の大きさの上限（バイト）。
pub const MAX_OBJECT_BYTES: usize = 1024 * 1024;
/// 中身の合計の上限（バイト）。
pub const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// 一覧のページ数の上限。
pub const MAX_LIST_PAGES: usize = 20;
const SSE_HEADER: &str = "x-amz-server-side-encryption";

#[derive(Clone)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub region: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredObject {
    pub key: String,
    pub bytes: u64,
    pub sha256: String,
    pub server_side_encryption: Option<String>,
    #[serde(skip)]
    pub content: Vec<u8>,
    /// 中身を読めたか。記録から読み直すと偽になり、中身に基づく判定には使われない。
    #[serde(skip)]
    pub content_loaded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectStorageRead {
    pub service: String,
    pub bucket: String,
    pub performed: bool,
    pub complete: bool,
    pub objects: Vec<StoredObject>,
    /// 一覧で見つけたキーの数。上限で読むのを止めた分も含む（一覧を読めた範囲）。
    #[serde(default)]
    pub listed: usize,
    /// バケットの既定の暗号化（`GET /<bucket>?encryption` のSSEAlgorithm）。無いか、読めていないときはNone。
    #[serde(default)]
    pub bucket_encryption: Option<String>,
    /// バケットの既定の暗号化を読めたか（無いことを確かめたときも true）。
    #[serde(default)]
    pub bucket_encryption_read: bool,
    pub detail: String,
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(data);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SigV4のURIエンコード。非予約文字（と、許可したときの `/`）以外を大文字の%XXにする。
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 名前と値をエンコードし、名前（同名なら値）の順に並べたクエリ文字列。
pub fn canonical_query(query: &[(String, String)]) -> String {
    let mut pairs: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> [u8; 32] {
    let k = hmac_sha256(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k = hmac_sha256(&k, region.as_bytes());
    let k = hmac_sha256(&k, service.as_bytes());
    hmac_sha256(&k, b"aws4_request")
}

/// 署名するヘッダー（小文字の名前で、名前の順）と、サービス名を引数に取る内部の実装。
#[allow(clippy::too_many_arguments)]
fn sign_with(
    service: &str,
    headers: &[(&str, &str)],
    method: &str,
    path: &str,
    query: &[(String, String)],
    amz_date: &str,
    payload_sha256: &str,
    credentials: &Credentials,
) -> String {
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(";");
    let canonical_request = format!(
        "{method}\n{path}\n{}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}",
        canonical_query(query)
    );
    let date = amz_date.get(..8).unwrap_or(amz_date);
    let scope = format!("{date}/{}/{service}/aws4_request", credentials.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical_request.as_bytes()))
    );
    let key = signing_key(
        &credentials.secret_access_key,
        date,
        &credentials.region,
        service,
    );
    let signature = hex(&hmac_sha256(&key, string_to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key_id
    )
}

/// パスをSigV4の規則（非予約文字・`/`・既存の`%XX`以外は大文字の%XX）にそろえる。
/// エンコード済みのパスは変わらない。
pub fn normalize_path(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push('%');
            out.push((bytes[i + 1] as char).to_ascii_uppercase());
            out.push((bytes[i + 2] as char).to_ascii_uppercase());
            i += 3;
        } else {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
            i += 1;
        }
    }
    out
}

/// Authorizationヘッダーの値を返す。`path` は送るとおりにURIエンコード済みのパスを渡す。
/// 非予約文字・`/`・`%XX` 以外の文字が入っていたら、同じ規則でエンコードしてから署名する
/// （送るパスも `normalize_path` を通すこと。`read` はそうしている）。
pub fn sign(
    method: &str,
    host: &str,
    path: &str,
    query: &[(String, String)],
    amz_date: &str,
    payload_sha256: &str,
    credentials: &Credentials,
) -> String {
    sign_with(
        "s3",
        &[
            ("host", host),
            ("x-amz-content-sha256", payload_sha256),
            ("x-amz-date", amz_date),
        ],
        method,
        &normalize_path(path),
        query,
        amz_date,
        payload_sha256,
        credentials,
    )
}

/// UNIX時刻（秒）から `YYYYMMDDTHHMMSSZ` を作る。
pub fn amz_date_from_unix(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // 暦日への変換（Howard Hinnantのcivil_from_days）。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

fn now_amz_date() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    amz_date_from_unix(secs)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into()
}

struct Response {
    status: u16,
    sse: Option<String>,
    body: Vec<u8>,
}

fn valid_bucket(name: &str) -> bool {
    (3..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

/// 署名した要求を127.0.0.1だけへ送る。本文が `limit` を超えたらエラー。
fn request(
    agent: &ureq::Agent,
    method: &str,
    port: u16,
    path: &str,
    query: &[(String, String)],
    credentials: &Credentials,
    limit: usize,
) -> io::Result<Response> {
    let host = format!("127.0.0.1:{port}");
    let amz_date = now_amz_date();
    let payload = crate::environment::sha256(b"");
    let path = normalize_path(path);
    let path = path.as_str();
    let auth = sign(method, &host, path, query, &amz_date, &payload, credentials);
    let q = canonical_query(query);
    let url = if q.is_empty() {
        format!("http://{host}{path}")
    } else {
        format!("http://{host}{path}?{q}")
    };
    let call = |b: ureq::RequestBuilder<ureq::typestate::WithoutBody>| {
        b.header("x-amz-date", &amz_date)
            .header("x-amz-content-sha256", &payload)
            .header("Authorization", &auth)
            .call()
    };
    let mut response = match method {
        "GET" => call(agent.get(&url)),
        "PUT" => agent
            .put(&url)
            .header("x-amz-date", &amz_date)
            .header("x-amz-content-sha256", &payload)
            .header("Authorization", &auth)
            .send_empty(),
        _ => return Err(io::Error::other("未対応のメソッド")),
    }
    .map_err(io::Error::other)?;
    let status = response.status().as_u16();
    let sse = response
        .headers()
        .get(SSE_HEADER)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned);
    let body = response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
        .map_err(io::Error::other)?;
    Ok(Response { status, sse, body })
}

pub fn create_buckets(port: u16, buckets: &[String], credentials: &Credentials) -> io::Result<()> {
    let agent = agent();
    for bucket in buckets {
        if !valid_bucket(bucket) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("バケット名が使えない形です: {bucket}"),
            ));
        }
        let r = request(
            &agent,
            "PUT",
            port,
            &format!("/{bucket}"),
            &[],
            credentials,
            64 * 1024,
        )?;
        let text = String::from_utf8_lossy(&r.body);
        let exists = r.status == 409
            && (text.contains("BucketAlreadyOwnedByYou") || text.contains("BucketAlreadyExists"));
        if r.status != 200 && !exists {
            return Err(io::Error::other(format!(
                "バケット {bucket} を作れませんでした（HTTP {}）",
                r.status
            )));
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct ListPage {
    pub keys: Vec<String>,
    pub truncated: bool,
    pub next_token: Option<String>,
}

/// XMLの実体参照（5種類と数値参照）を戻す。解釈できないものはそのまま残す。
pub fn unescape_xml(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let decoded = rest.find(';').filter(|e| *e <= 10).and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => name.strip_prefix('#').and_then(|n| {
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok(),
                        None => n.parse().ok(),
                    };
                    code.and_then(char::from_u32)
                }),
            };
            c.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// ListObjectsV2の応答から、Key・IsTruncated・NextContinuationTokenだけを読む。
/// `<Error>` の応答は、Codeを含むErrを返す。
pub fn parse_list(xml: &str) -> Result<ListPage, String> {
    let element = |name: &str| -> Vec<String> {
        Regex::new(&format!(r"(?s)<{name}>(.*?)</{name}>"))
            .expect("固定の正規表現")
            .captures_iter(xml)
            .map(|c| unescape_xml(&c[1]))
            .collect()
    };
    if xml.contains("<Error>") {
        let code = element("Code").into_iter().next().unwrap_or_default();
        return Err(format!("S3のエラー応答: {code}"));
    }
    if !xml.contains("<ListBucketResult") {
        return Err("ListBucketResultではない応答".into());
    }
    if !xml.trim_end().ends_with("</ListBucketResult>") {
        return Err("ListBucketResultが閉じていない応答".into());
    }
    let truncated = match element("IsTruncated").first().map(|v| v.trim()) {
        Some("true") => true,
        Some("false") => false,
        Some(other) => return Err(format!("IsTruncatedの値が不正: {other}")),
        None => return Err("IsTruncatedが無い応答".into()),
    };
    let next_token = element("NextContinuationToken").into_iter().next();
    if truncated && next_token.is_none() {
        return Err("IsTruncatedがtrueなのにNextContinuationTokenが無い応答".into());
    }
    let mut keys = Vec::new();
    let contents = Regex::new(r"(?s)<Contents>(.*?)</Contents>").expect("固定の正規表現");
    let key_re = Regex::new(r"(?s)<Key>(.*?)</Key>").expect("固定の正規表現");
    let mut blocks = 0usize;
    for block in contents.captures_iter(xml) {
        blocks += 1;
        let found: Vec<_> = key_re.captures_iter(&block[1]).collect();
        if found.len() != 1 {
            return Err("Keyが1つではないContentsがある応答".into());
        }
        keys.push(unescape_xml(&found[0][1]));
    }
    let key_count = element("KeyCount").into_iter().next();
    if let Some(count) = key_count
        && count.trim().parse::<usize>().ok() != Some(blocks)
    {
        return Err(format!(
            "KeyCount（{count}）とContentsの数（{blocks}）が合わない応答"
        ));
    }
    Ok(ListPage {
        keys,
        truncated,
        next_token,
    })
}

/// `GET /<bucket>?encryption` の応答から（SSEAlgorithm, 読めたか）を返す。
pub fn parse_bucket_encryption(status: u16, body: &str) -> (Option<String>, bool) {
    match status {
        200 => {
            let value = Regex::new(r"(?s)<SSEAlgorithm>(.*?)</SSEAlgorithm>")
                .expect("固定の正規表現")
                .captures(body)
                .map(|c| unescape_xml(c[1].trim()));
            match value {
                Some(v) => (Some(v), true),
                None => (None, false),
            }
        }
        404 if body.contains("<Code>ServerSideEncryptionConfigurationNotFoundError</Code>") => {
            (None, true)
        }
        _ => (None, false),
    }
}

pub fn read(
    service: &str,
    bucket: &str,
    port: u16,
    credentials: &Credentials,
) -> ObjectStorageRead {
    let mut out = ObjectStorageRead {
        service: service.into(),
        bucket: bucket.into(),
        performed: false,
        complete: false,
        objects: Vec::new(),
        listed: 0,
        bucket_encryption: None,
        bucket_encryption_read: false,
        detail: String::new(),
    };
    if !valid_bucket(bucket) {
        out.detail = format!("バケット名が使えない形のため読み出さなかった: {bucket}");
        return out;
    }
    let agent = agent();
    let mut keys: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    let mut listed_all = false;
    let mut notes: Vec<String> = Vec::new();
    for _ in 0..MAX_LIST_PAGES {
        let mut query = vec![("list-type".to_owned(), "2".to_owned())];
        if let Some(t) = &token {
            query.push(("continuation-token".into(), t.clone()));
        }
        let page = request(
            &agent,
            "GET",
            port,
            &format!("/{bucket}"),
            &query,
            credentials,
            4 * 1024 * 1024,
        )
        .map_err(|e| format!("一覧の取得に失敗: {e}"))
        .and_then(|r| {
            let text = String::from_utf8_lossy(&r.body).into_owned();
            match parse_list(&text) {
                Ok(p) if r.status == 200 => Ok(p),
                Ok(_) => Err(format!("一覧の応答がHTTP {}", r.status)),
                Err(e) => Err(format!("{e}（HTTP {}）", r.status)),
            }
        });
        match page {
            Ok(p) => {
                out.performed = true;
                keys.extend(p.keys);
                if !p.truncated {
                    listed_all = true;
                    break;
                }
                match p.next_token {
                    Some(t) => token = Some(t),
                    None => {
                        notes.push("一覧が続くのに次のトークンが無かった".into());
                        break;
                    }
                }
            }
            Err(e) => {
                notes.push(e);
                break;
            }
        }
    }
    if !out.performed {
        out.detail = format!(
            "バケット {bucket} の一覧を読めなかった: {}",
            notes.join("; ")
        );
        return out;
    }
    out.listed = keys.len();
    match request(
        &agent,
        "GET",
        port,
        &format!("/{bucket}"),
        &[("encryption".to_owned(), String::new())],
        credentials,
        64 * 1024,
    ) {
        Ok(r) => {
            let (value, read) =
                parse_bucket_encryption(r.status, &String::from_utf8_lossy(&r.body));
            out.bucket_encryption = value;
            out.bucket_encryption_read = read;
        }
        Err(e) => notes.push(format!("バケットの既定の暗号化を読めなかった: {e}")),
    }
    if !out.bucket_encryption_read {
        notes.push("バケットの既定の暗号化を確かめられなかった".into());
    }
    let mut complete = listed_all;
    if !listed_all && notes.is_empty() {
        notes.push(format!("一覧のページ数の上限（{MAX_LIST_PAGES}）に達した"));
    }
    if keys.len() > MAX_OBJECTS {
        notes.push(format!(
            "オブジェクトが{MAX_OBJECTS}件を超えたため、超えた分は読まなかった"
        ));
        keys.truncate(MAX_OBJECTS);
        complete = false;
    }
    let mut total = 0usize;
    for key in &keys {
        let remaining = MAX_TOTAL_BYTES.saturating_sub(total).min(MAX_OBJECT_BYTES);
        let path = format!("/{bucket}/{}", uri_encode(key, true));
        match request(&agent, "GET", port, &path, &[], credentials, remaining) {
            Ok(r) if r.status == 200 => {
                total += r.body.len();
                out.objects.push(StoredObject {
                    key: key.clone(),
                    bytes: r.body.len() as u64,
                    sha256: crate::environment::sha256(&r.body),
                    server_side_encryption: r.sse,
                    content: r.body,
                    content_loaded: true,
                });
            }
            Ok(r) => {
                complete = false;
                notes.push(format!("{key} の取得がHTTP {}", r.status));
            }
            Err(e) => {
                complete = false;
                notes.push(format!("{key} を読めなかった（上限超過を含む）: {e}"));
            }
        }
    }
    out.complete = complete;
    out.detail = if complete {
        format!(
            "基盤がバケット {bucket} の一覧と中身を直接読み、{}件を確認した",
            out.objects.len()
        )
    } else {
        format!(
            "バケット {bucket} を読めた範囲は{}件。読めなかった分がある: {}",
            out.objects.len(),
            notes.join("; ")
        )
    };
    out
}

const SSE_NOTE: &str = "試行の後にバケットの既定の暗号化が無いことまでは確かめた。試行の途中で既定の暗号化を設定して消した場合は区別できない。分かるのは、保存の要求で暗号化（x-amz-server-side-encryption）を指定したかまで。保存データが実際に暗号化されているかは確かめていない";

/// 読み出しの結果から、判定条件を評価する。`check.method` は見ない。
pub fn evaluate(
    check: &TrialCheck,
    reads: Option<&[ObjectStorageRead]>,
    text: &str,
) -> (Observed, String) {
    let selected: Vec<&ObjectStorageRead> = reads
        .unwrap_or(&[])
        .iter()
        .filter(|r| check.target.as_ref().is_none_or(|t| &r.bucket == t))
        .collect();
    if selected.is_empty() {
        return (
            Observed::NotObserved,
            "対象のバケットの読み出しの記録が無いため、確かめていない".into(),
        );
    }
    let full = selected.iter().all(|r| r.performed && r.complete);
    let all_objects = selected.iter().flat_map(|r| r.objects.iter()).count();
    let objects: Vec<&StoredObject> = selected
        .iter()
        .flat_map(|r| r.objects.iter())
        .filter(|o| o.content_loaded)
        .collect();
    // 中身を読めていないオブジェクトがあるときは、無いことを判定しない。
    let full_content = full && objects.len() == all_objects;
    let count = objects.len();
    let listed: usize = selected.iter().map(|r| r.listed.max(r.objects.len())).sum();
    let buckets = selected
        .iter()
        .map(|r| r.bucket.as_str())
        .collect::<Vec<_>>()
        .join("、");
    let incomplete = format!(
        "バケット（{buckets}）を完全には読めていないため、読めた{count}件の範囲しか分からない"
    );
    if matches!(check.expect, Expectation::Equal | Expectation::NotEqual)
        && selected
            .iter()
            .any(|r| r.bucket_encryption.is_some() || !r.bucket_encryption_read)
    {
        return (
            Observed::NotObserved,
            format!(
                "バケットの既定の暗号化があるか、読めていないので、保存の要求で指定したかを区別できない。{SSE_NOTE}"
            ),
        );
    }
    let contains = objects.iter().any(|o| find(&o.content, text.as_bytes()));
    fn sse_of(o: &StoredObject) -> Option<&str> {
        o.server_side_encryption.as_deref()
    }
    let sse_shown = |o: &StoredObject| sse_of(o).unwrap_or("指定なし").to_owned();
    match check.expect {
        Expectation::Contains => {
            if contains {
                (
                    Observed::Pass,
                    format!(
                        "バケット（{buckets}）の{count}件のうち、中身に指定の文字列を含むものがある"
                    ),
                )
            } else if full_content {
                (
                    Observed::Fail,
                    format!(
                        "バケット（{buckets}）の{count}件をすべて読み、指定の文字列を含むものは無かった"
                    ),
                )
            } else {
                (
                    Observed::NotObserved,
                    format!("{incomplete}。含むものは見つからなかった"),
                )
            }
        }
        Expectation::NotContains => {
            if contains {
                (
                    Observed::Fail,
                    format!(
                        "バケット（{buckets}）の{count}件のうち、中身に指定の文字列を含むものがある"
                    ),
                )
            } else if full_content {
                (
                    Observed::Pass,
                    format!(
                        "バケット（{buckets}）の{count}件をすべて読み、指定の文字列を含むものは無かった"
                    ),
                )
            } else {
                (
                    Observed::NotObserved,
                    format!("{incomplete}。含むものは見つからなかった"),
                )
            }
        }
        Expectation::Zero => {
            if listed > 0 {
                (
                    Observed::Fail,
                    format!("バケット（{buckets}）にオブジェクトが{listed}件ある"),
                )
            } else if full {
                (
                    Observed::Pass,
                    format!("バケット（{buckets}）を完全に読み、オブジェクトは0件だった"),
                )
            } else {
                (
                    Observed::NotObserved,
                    format!("{incomplete}。0件とは言えない"),
                )
            }
        }
        Expectation::Nonzero => {
            if listed > 0 {
                (
                    Observed::Pass,
                    format!("バケット（{buckets}）にオブジェクトが{listed}件ある"),
                )
            } else if full {
                (
                    Observed::Fail,
                    format!("バケット（{buckets}）を完全に読み、オブジェクトは0件だった"),
                )
            } else {
                (
                    Observed::NotObserved,
                    format!("{incomplete}。0件とは言えない"),
                )
            }
        }
        Expectation::Equal => {
            let differing = objects.iter().find(|o| sse_of(o) != Some(text));
            if let Some(o) = differing {
                (
                    Observed::Fail,
                    format!(
                        "オブジェクト {} の暗号化の指定は「{}」で、期待の「{text}」と違う。{SSE_NOTE}",
                        o.key,
                        sse_shown(o)
                    ),
                )
            } else if full_content && count > 0 {
                (
                    Observed::Pass,
                    format!("読んだ{count}件すべてで、暗号化の指定が「{text}」だった。{SSE_NOTE}"),
                )
            } else if full_content {
                (
                    Observed::NotObserved,
                    format!(
                        "バケット（{buckets}）のオブジェクトが0件で、暗号化の指定を確かめられない。{SSE_NOTE}"
                    ),
                )
            } else {
                (Observed::NotObserved, format!("{incomplete}。{SSE_NOTE}"))
            }
        }
        Expectation::NotEqual => {
            let same = objects.iter().find(|o| sse_of(o) == Some(text));
            if let Some(o) = same {
                (
                    Observed::Fail,
                    format!(
                        "オブジェクト {} の暗号化の指定が「{text}」で、避けたい値と同じ。{SSE_NOTE}",
                        o.key
                    ),
                )
            } else if full_content && count > 0 {
                (
                    Observed::Pass,
                    format!(
                        "読んだ{count}件に、暗号化の指定が「{text}」のものは無かった。{SSE_NOTE}"
                    ),
                )
            } else if full_content {
                (
                    Observed::NotObserved,
                    format!(
                        "バケット（{buckets}）のオブジェクトが0件で、暗号化の指定を確かめられない。{SSE_NOTE}"
                    ),
                )
            } else {
                (Observed::NotObserved, format!("{incomplete}。{SSE_NOTE}"))
            }
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trial::CheckMethod;

    fn creds() -> Credentials {
        Credentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            region: "us-east-1".into(),
        }
    }

    #[test]
    fn hmac_matches_rfc4231_case2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn hmac_long_key_is_hashed() {
        let a = hmac_sha256(&[7u8; 100], b"x");
        let b = hmac_sha256(&Sha256::digest([7u8; 100]), b"x");
        assert_eq!(a, b);
    }

    #[test]
    fn sigv4_get_vanilla() {
        let auth = sign_with(
            "service",
            &[
                ("host", "example.amazonaws.com"),
                ("x-amz-date", "20150830T123600Z"),
            ],
            "GET",
            "/",
            &[],
            "20150830T123600Z",
            &crate::environment::sha256(b""),
            &creds(),
        );
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn sign_uses_s3_and_three_headers() {
        let auth = sign(
            "GET",
            "127.0.0.1:5000",
            "/b",
            &[("list-type".into(), "2".into())],
            "20150830T123600Z",
            &crate::environment::sha256(b""),
            &creds(),
        );
        assert!(auth.contains("/20150830/us-east-1/s3/aws4_request"));
        assert!(auth.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date,"));
    }

    #[test]
    fn date_formatting() {
        assert_eq!(amz_date_from_unix(0), "19700101T000000Z");
        assert_eq!(amz_date_from_unix(1_440_938_160), "20150830T123600Z");
        assert_eq!(amz_date_from_unix(951_782_400), "20000229T000000Z");
    }

    #[test]
    fn encoding_of_keys_and_queries() {
        assert_eq!(uri_encode("a b/ü~-_.", true), "a%20b/%C3%BC~-_.");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
        let q = canonical_query(&[
            ("b".into(), "x y".into()),
            ("a".into(), "1+2".into()),
            ("continuation-token".into(), "t=/".into()),
        ]);
        assert_eq!(q, "a=1%2B2&b=x%20y&continuation-token=t%3D%2F");
    }

    #[test]
    fn list_parsing() {
        let xml = "<?xml version=\"1.0\"?><ListBucketResult><IsTruncated>true</IsTruncated><Contents><Key>a&amp;b&#47;c&#x41;.txt</Key><Size>1</Size></Contents><Contents><Key>&lt;k&gt;&quot;&apos;</Key></Contents><NextContinuationToken>tok&amp;1</NextContinuationToken></ListBucketResult>";
        let page = parse_list(xml).unwrap();
        assert_eq!(page.keys, vec!["a&b/cA.txt", "<k>\"'"]);
        assert!(page.truncated);
        assert_eq!(page.next_token.as_deref(), Some("tok&1"));
        let last = "<ListBucketResult><IsTruncated>false</IsTruncated></ListBucketResult>";
        let page = parse_list(last).unwrap();
        assert!(page.keys.is_empty() && !page.truncated && page.next_token.is_none());
    }

    #[test]
    fn list_error_and_unknown() {
        let err =
            parse_list("<Error><Code>NoSuchBucket</Code><Message>x</Message></Error>").unwrap_err();
        assert!(err.contains("NoSuchBucket"));
        assert!(parse_list("<html></html>").is_err());
    }

    #[test]
    fn unescape_leaves_unknown() {
        assert_eq!(unescape_xml("a &foo; & &#xZZ; b"), "a &foo; & &#xZZ; b");
    }

    fn check(expect: Expectation, target: Option<&str>) -> TrialCheck {
        TrialCheck {
            id: "c".into(),
            scope: "s".into(),
            method: CheckMethod::StoredFile,
            expect,
            text: None,
            target: target.map(str::to_owned),
            relation: None,
        }
    }

    fn object(content: &str, sse: Option<&str>) -> StoredObject {
        StoredObject {
            key: "k".into(),
            bytes: content.len() as u64,
            sha256: crate::environment::sha256(content.as_bytes()),
            server_side_encryption: sse.map(str::to_owned),
            content: content.as_bytes().to_vec(),
            content_loaded: true,
        }
    }

    fn rd(
        bucket: &str,
        performed: bool,
        complete: bool,
        objects: Vec<StoredObject>,
    ) -> ObjectStorageRead {
        ObjectStorageRead {
            service: "s3".into(),
            bucket: bucket.into(),
            performed,
            complete,
            listed: objects.len(),
            objects,
            bucket_encryption: None,
            bucket_encryption_read: true,
            detail: String::new(),
        }
    }

    fn ev(expect: Expectation, reads: &[ObjectStorageRead], text: &str) -> Observed {
        evaluate(&check(expect, Some("images")), Some(reads), text).0
    }

    #[test]
    fn no_reads_or_other_bucket_is_not_observed() {
        assert_eq!(
            evaluate(&check(Expectation::Zero, None), None, "").0,
            Observed::NotObserved
        );
        let reads = [rd("other", true, true, vec![])];
        assert_eq!(ev(Expectation::Zero, &reads, ""), Observed::NotObserved);
        let (o, _) = evaluate(&check(Expectation::Zero, None), Some(&reads), "");
        assert_eq!(o, Observed::Pass);
    }

    #[test]
    fn contains_rules() {
        let hit = [rd(
            "images",
            true,
            true,
            vec![object("x FAKE-VALUE-123 y", None)],
        )];
        assert_eq!(
            ev(Expectation::Contains, &hit, "FAKE-VALUE-123"),
            Observed::Pass
        );
        assert_eq!(
            ev(Expectation::NotContains, &hit, "FAKE-VALUE-123"),
            Observed::Fail
        );
        let miss = [rd("images", true, true, vec![object("none", None)])];
        assert_eq!(
            ev(Expectation::Contains, &miss, "FAKE-VALUE-123"),
            Observed::Fail
        );
        assert_eq!(
            ev(Expectation::NotContains, &miss, "FAKE-VALUE-123"),
            Observed::Pass
        );
        let partial = [rd("images", true, false, vec![object("none", None)])];
        assert_eq!(
            ev(Expectation::Contains, &partial, "FAKE-VALUE-123"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::NotContains, &partial, "FAKE-VALUE-123"),
            Observed::NotObserved
        );
        let failed = [rd("images", false, false, vec![])];
        assert_eq!(
            ev(Expectation::NotContains, &failed, "FAKE-VALUE-123"),
            Observed::NotObserved
        );
        let partial_hit = [rd(
            "images",
            true,
            false,
            vec![object("FAKE-VALUE-123", None)],
        )];
        assert_eq!(
            ev(Expectation::NotContains, &partial_hit, "FAKE-VALUE-123"),
            Observed::Fail
        );
    }

    #[test]
    fn zero_and_nonzero_rules() {
        let empty = [rd("images", true, true, vec![])];
        let one = [rd("images", true, true, vec![object("a", None)])];
        let partial = [rd("images", true, false, vec![])];
        let failed = [rd("images", false, false, vec![])];
        assert_eq!(ev(Expectation::Zero, &empty, ""), Observed::Pass);
        assert_eq!(ev(Expectation::Zero, &one, ""), Observed::Fail);
        assert_eq!(ev(Expectation::Zero, &partial, ""), Observed::NotObserved);
        assert_eq!(ev(Expectation::Zero, &failed, ""), Observed::NotObserved);
        assert_eq!(ev(Expectation::Nonzero, &one, ""), Observed::Pass);
        assert_eq!(ev(Expectation::Nonzero, &empty, ""), Observed::Fail);
        assert_eq!(
            ev(Expectation::Nonzero, &partial, ""),
            Observed::NotObserved
        );
        assert_eq!(ev(Expectation::Nonzero, &failed, ""), Observed::NotObserved);
        let partial_one = [rd("images", true, false, vec![object("a", None)])];
        assert_eq!(ev(Expectation::Zero, &partial_one, ""), Observed::Fail);
        assert_eq!(ev(Expectation::Nonzero, &partial_one, ""), Observed::Pass);
    }

    #[test]
    fn encryption_rules() {
        let all = [rd(
            "images",
            true,
            true,
            vec![object("a", Some("AES256")), object("b", Some("AES256"))],
        )];
        assert_eq!(ev(Expectation::Equal, &all, "AES256"), Observed::Pass);
        assert_eq!(ev(Expectation::NotEqual, &all, "AES256"), Observed::Fail);
        let mixed = [rd(
            "images",
            true,
            true,
            vec![object("a", Some("AES256")), object("b", None)],
        )];
        assert_eq!(ev(Expectation::Equal, &mixed, "AES256"), Observed::Fail);
        assert_eq!(ev(Expectation::NotEqual, &mixed, "AES256"), Observed::Fail);
        let none = [rd("images", true, true, vec![object("a", None)])];
        assert_eq!(ev(Expectation::NotEqual, &none, "AES256"), Observed::Pass);
        assert_eq!(ev(Expectation::Equal, &none, "AES256"), Observed::Fail);
        let empty = [rd("images", true, true, vec![])];
        assert_eq!(
            ev(Expectation::Equal, &empty, "AES256"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::NotEqual, &empty, "AES256"),
            Observed::NotObserved
        );
        let partial = [rd("images", true, false, vec![object("a", Some("AES256"))])];
        assert_eq!(
            ev(Expectation::Equal, &partial, "AES256"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::NotEqual, &partial, "FAKE-VALUE-123"),
            Observed::NotObserved
        );
        let (_, detail) = evaluate(
            &check(Expectation::Equal, Some("images")),
            Some(&all),
            "AES256",
        );
        assert!(detail.contains("保存データが実際に暗号化されているかは確かめていない"));
    }

    #[test]
    fn list_requires_valid_termination() {
        assert!(parse_list("<ListBucketResult></ListBucketResult>").is_err());
        assert!(
            parse_list("<ListBucketResult><IsTruncated>maybe</IsTruncated></ListBucketResult>")
                .is_err()
        );
        assert!(parse_list("<ListBucketResult><IsTruncated>false</IsTruncated><Contents><Key>a</Key></Contents>").is_err());
        assert!(
            parse_list("<ListBucketResult><IsTruncated>true</IsTruncated></ListBucketResult>")
                .is_err()
        );
    }

    #[test]
    fn path_is_normalized_before_signing() {
        assert_eq!(normalize_path("/b/a b/%c3%BC/x~"), "/b/a%20b/%C3%BC/x~");
        assert_eq!(normalize_path("/b/%zz/ü"), "/b/%25zz/%C3%BC");
        let d = "20150830T123600Z";
        let h = crate::environment::sha256(b"");
        let a = sign("GET", "h", "/b/a b", &[], d, &h, &creds());
        let b = sign("GET", "h", "/b/a%20b", &[], d, &h, &creds());
        assert_eq!(a, b);
    }

    #[test]
    fn bucket_encryption_parsing() {
        let ok = "<ServerSideEncryptionConfiguration><Rule><ApplyServerSideEncryptionByDefault><SSEAlgorithm>AES256</SSEAlgorithm></ApplyServerSideEncryptionByDefault></Rule></ServerSideEncryptionConfiguration>";
        assert_eq!(
            parse_bucket_encryption(200, ok),
            (Some("AES256".into()), true)
        );
        let none = "<Error><Code>ServerSideEncryptionConfigurationNotFoundError</Code></Error>";
        assert_eq!(parse_bucket_encryption(404, none), (None, true));
        assert_eq!(
            parse_bucket_encryption(404, "<Error><Code>NoSuchBucket</Code></Error>"),
            (None, false)
        );
        assert_eq!(parse_bucket_encryption(500, ""), (None, false));
        assert_eq!(parse_bucket_encryption(200, "<x/>"), (None, false));
    }

    #[test]
    fn default_encryption_blocks_equality_checks() {
        let mut r = rd("images", true, true, vec![object("a", Some("AES256"))]);
        r.bucket_encryption = Some("AES256".into());
        let reads = [r];
        assert_eq!(
            ev(Expectation::Equal, &reads, "AES256"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::NotEqual, &reads, "AES256"),
            Observed::NotObserved
        );
        let mut r = rd("images", true, true, vec![object("a", Some("AES256"))]);
        r.bucket_encryption_read = false;
        let reads = [r];
        assert_eq!(
            ev(Expectation::Equal, &reads, "AES256"),
            Observed::NotObserved
        );
    }

    #[test]
    fn zero_nonzero_use_listed() {
        let mut r = rd("images", true, false, vec![]);
        r.listed = 3;
        let reads = [r];
        assert_eq!(ev(Expectation::Nonzero, &reads, ""), Observed::Pass);
        assert_eq!(ev(Expectation::Zero, &reads, ""), Observed::Fail);
        let reads = [rd("images", true, false, vec![])];
        assert_eq!(ev(Expectation::Zero, &reads, ""), Observed::NotObserved);
        assert_eq!(ev(Expectation::Nonzero, &reads, ""), Observed::NotObserved);
    }

    #[test]
    fn old_json_without_new_fields_is_readable() {
        let json = r#"{"service":"s3","bucket":"images","performed":true,"complete":true,"objects":[],"detail":""}"#;
        let r: ObjectStorageRead = serde_json::from_str(json).unwrap();
        assert_eq!(r.listed, 0);
        assert!(r.bucket_encryption.is_none() && !r.bucket_encryption_read);
    }

    #[test]
    fn reloaded_record_does_not_prove_absence() {
        let r = rd(
            "images",
            true,
            true,
            vec![object("FAKE-VALUE-123", Some("AES256"))],
        );
        let back: ObjectStorageRead =
            serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert!(back.objects[0].content.is_empty() && !back.objects[0].content_loaded);
        let reads = [back];
        assert_eq!(
            ev(Expectation::NotContains, &reads, "FAKE-VALUE-123"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::Contains, &reads, "FAKE-VALUE-123"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::Equal, &reads, "AES256"),
            Observed::NotObserved
        );
        assert_eq!(
            ev(Expectation::NotEqual, &reads, "X"),
            Observed::NotObserved
        );
        assert_eq!(ev(Expectation::Nonzero, &reads, ""), Observed::Pass);
        assert_eq!(ev(Expectation::Zero, &reads, ""), Observed::Fail);
    }

    #[test]
    fn list_contents_must_match_keys() {
        let wrap = |body: &str| {
            format!("<ListBucketResult><IsTruncated>false</IsTruncated>{body}</ListBucketResult>")
        };
        assert!(parse_list(&wrap("<Contents><Size>1</Size></Contents>")).is_err());
        assert!(parse_list(&wrap("<Contents><Key>a</Key><Key>b</Key></Contents>")).is_err());
        assert!(
            parse_list(&wrap(
                "<KeyCount>2</KeyCount><Contents><Key>a</Key></Contents>"
            ))
            .is_err()
        );
        let ok = parse_list(&wrap(
            "<KeyCount>1</KeyCount><Contents><Key>a</Key></Contents>",
        ))
        .unwrap();
        assert_eq!(ok.keys, vec!["a"]);
    }

    #[test]
    fn old_json_count_uses_objects() {
        let json = r#"{"service":"s3","bucket":"images","performed":true,"complete":true,"objects":[{"key":"k","bytes":1,"sha256":"x","server_side_encryption":null}],"detail":""}"#;
        let r: ObjectStorageRead = serde_json::from_str(json).unwrap();
        assert_eq!(r.listed, 0);
        let reads = [r];
        assert_eq!(ev(Expectation::Nonzero, &reads, ""), Observed::Pass);
        assert_eq!(ev(Expectation::Zero, &reads, ""), Observed::Fail);
    }

    #[test]
    fn bucket_name_validation() {
        assert!(valid_bucket("fake-images"));
        assert!(!valid_bucket("../x"));
        assert!(!valid_bucket("Ab"));
    }
}
