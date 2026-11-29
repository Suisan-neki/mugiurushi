//! レシピで宣言する、依存先の代用（#256）。
//!
//! 宣言の型と検査、代用のコンテナ（moto）と対象へ渡す環境変数の組み立てだけを行う。
//! 起動、バケットの作成、試行への組み込みは行わない（外部への入出力なしの関数だけ）。

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use serde::{Deserialize, Serialize};

use crate::container::{Service, ServiceRole};
use crate::error::invalid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubstituteKind {
    S3,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Substitute {
    pub kind: SubstituteKind,
    /// 代用のコンテナの名前。対象はこの名前で接続する。
    pub service: String,
    /// 起動後に作るバケットの名前。
    pub buckets: Vec<String>,
}

/// ダイジェストで固定した moto（server mode）。
pub const MOTO_IMAGE: &str =
    "motoserver/moto@sha256:344e076f31ad1f5ff1ec4492f741e7d42911d1c7a1ef9b1590f56c340b968513";
pub const MOTO_PORT: u16 = 5000;
/// 架空のダミー。本物の鍵の形に見えない値にする。
pub const ACCESS_KEY_ID: &str = "dummy-access-key";
pub const SECRET_ACCESS_KEY: &str = "dummy-secret-key";
pub const REGION: &str = "us-east-1";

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
const MAX_SUBSTITUTES: usize = 1;
const MAX_BUCKETS: usize = 8;
const READY_TIMEOUT_MS: u64 = 120_000;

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

fn ipv4_shape(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn bucket_name(name: &str) -> bool {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (3..=63).contains(&name.len())
        && name.chars().all(|c| alnum(c) || c == '-' || c == '.')
        && name.chars().next().is_some_and(alnum)
        && name.chars().last().is_some_and(alnum)
        && !name.contains("..")
        && !ipv4_shape(name)
        && !["xn--", "sthree-", "amzn-s3-demo-"]
            .iter()
            .any(|p| name.starts_with(p))
        && !["-s3alias", "--ol-s3", ".mrap", "--x-s3", "--table-s3"]
            .iter()
            .any(|p| name.ends_with(p))
}

/// 対象へ渡す環境変数。
pub fn app_env(substitutes: &[Substitute]) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(first) = substitutes.first() {
        env.insert(
            "AWS_ENDPOINT_URL_S3".to_string(),
            format!("http://{}:{MOTO_PORT}", first.service),
        );
        env.insert("AWS_ACCESS_KEY_ID".to_string(), ACCESS_KEY_ID.to_string());
        env.insert(
            "AWS_SECRET_ACCESS_KEY".to_string(),
            SECRET_ACCESS_KEY.to_string(),
        );
        env.insert("AWS_REGION".to_string(), REGION.to_string());
        // botocore の設定は、リージョンを AWS_DEFAULT_REGION から読む。AWS_REGION だけでは
        // boto3 の region_name が空になるので、同じ値を両方に渡す。
        env.insert("AWS_DEFAULT_REGION".to_string(), REGION.to_string());
    }
    env
}

pub fn validate(substitutes: &[Substitute], services: &[Service]) -> io::Result<()> {
    if substitutes.is_empty() {
        return Ok(());
    }
    if substitutes.len() > MAX_SUBSTITUTES {
        return Err(invalid(
            "代用の宣言は1件までです（接続先の環境変数 AWS_ENDPOINT_URL_S3 は1つしか渡せません）",
        ));
    }
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for s in services {
        taken.insert(s.name.clone());
        taken.insert(format!("{}-real", s.name));
        taken.extend(s.aliases.iter().cloned());
    }
    for sub in substitutes {
        if !service_name(&sub.service) {
            return Err(invalid(
                "代用のコンテナの名前は、英小文字で始まり、英小文字か数字で終わる、英小文字・数字・ハイフンだけの32文字以内です",
            ));
        }
        if RESERVED_HOSTS.contains(&sub.service.as_str()) {
            return Err(invalid(format!(
                "代用のコンテナの名前に {} は使えません（コンテナの /etc/hosts で既定で定義されている名前で、対象から見て代用に届きません）",
                sub.service
            )));
        }
        let real = format!("{}-real", sub.service);
        if taken.contains(&sub.service) || taken.contains(&real) {
            return Err(invalid(format!(
                "代用のコンテナの名前 {} が、ほかのコンテナの名前・別名・中継用の接続先名と重複しています",
                sub.service
            )));
        }
        if sub.buckets.is_empty() || sub.buckets.len() > MAX_BUCKETS {
            return Err(invalid(format!(
                "代用のバケットは1〜{MAX_BUCKETS}件で指定してください"
            )));
        }
        let mut seen = BTreeSet::new();
        for bucket in &sub.buckets {
            if !bucket_name(bucket) {
                return Err(invalid(format!(
                    "バケット名 {bucket} は、S3のバケット名の決まり（3〜63文字の英小文字・数字・ハイフン・ドット、先頭と末尾は英小文字か数字、IPアドレスの形・xn--で始まる名前・-s3aliasで終わる名前・..を含む名前は不可）に合いません"
                )));
            }
            if !seen.insert(bucket.as_str()) {
                return Err(invalid(format!("バケット名 {bucket} が重複しています")));
            }
        }
    }
    let mut apps = services
        .iter()
        .filter(|s| s.role == ServiceRole::App)
        .peekable();
    if apps.peek().is_none() {
        return Err(invalid(
            "代用の接続先を渡す、役割が app のコンテナがありません",
        ));
    }
    let env = app_env(substitutes);
    for app in apps {
        // 値が false なら接続先の無視を無効にするだけなので、拒否しない。
        if app
            .env
            .get("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS")
            .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
        {
            return Err(invalid(format!(
                "コンテナ {} の環境変数 AWS_IGNORE_CONFIGURED_ENDPOINT_URLS があると、SDKが代用の接続先を無視します。取り除いてください",
                app.name
            )));
        }
        if let Some(name) = env.keys().find(|k| app.env.contains_key(*k)) {
            return Err(invalid(format!(
                "コンテナ {} の環境変数 {name} は、代用が渡す名前と重なっています。どちらの値が効くか分からなくなるため、取り除いてください",
                app.name
            )));
        }
    }
    Ok(())
}

/// 代用ごとの moto のコンテナ。
///
/// `Service` に省略できる項目が増えても、この関数を変えずに済むように、構造体リテラルではなく
/// 必須の項目だけの JSON から作り、省略できる項目は serde の既定に任せる。
pub fn services(substitutes: &[Substitute]) -> Vec<Service> {
    substitutes
        .iter()
        .map(|sub| {
            serde_json::from_value::<Service>(serde_json::json!({
                "name": sub.service,
                "image": MOTO_IMAGE,
                "role": "other",
                "expose": MOTO_PORT,
                "env": { "S3_IGNORE_SUBDOMAIN_BUCKETNAME": "true" },
                "ready": { "http": { "path": "/moto-api/", "tls": false } },
                "ready_timeout_ms": READY_TIMEOUT_MS,
            }))
            .expect("固定の項目だけの JSON なので、Service として読める")
        })
        .collect()
}

/// 元の一覧の後ろに代用のコンテナを足し、app のコンテナへ接続先の環境変数を足す。
pub fn expand(services_in: &[Service], substitutes: &[Substitute]) -> Vec<Service> {
    let env = app_env(substitutes);
    let mut out: Vec<Service> = services_in.to_vec();
    if substitutes.is_empty() {
        return out;
    }
    for service in out.iter_mut().filter(|s| s.role == ServiceRole::App) {
        service.env.extend(env.clone());
    }
    out.extend(services(substitutes));
    out
}

/// 代用があるときに、判定の「確かめていないこと」へ足す文。
pub fn unconfirmed(substitutes: &[Substitute]) -> Vec<String> {
    if substitutes.is_empty() {
        return Vec::new();
    }
    vec![
        "S3は moto で代用した結果です。本物のS3での動作は確かめていません。".to_string(),
        "保存したデータが実際に暗号化されているか、KMSの鍵、IAMの権限、バケットの方針、ライフサイクルは確かめていません。".to_string(),
        "moto は既定で要求の署名と権限を検査しないので、資格情報や権限の誤りは見つかりません。".to_string(),
        "接続先を環境変数で差し替えられない対象（環境変数 AWS_ENDPOINT_URL_S3 を読まないSDKや、仮想ホスト形式で要求するSDK）は、代用に届かないことがあります。".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::ReadyCheck;

    fn svc(name: &str, role: ServiceRole) -> Service {
        serde_json::from_value::<Service>(serde_json::json!({
            "name": name,
            "image": format!("example/{name}@sha256:{}", "0".repeat(64)),
            "role": role,
            "expose": 8080,
            "ready": "tcp",
            "ready_timeout_ms": 1000,
        }))
        .expect("固定の項目だけの JSON なので、Service として読める")
    }

    fn sub(service: &str, buckets: &[&str]) -> Substitute {
        Substitute {
            kind: SubstituteKind::S3,
            service: service.to_string(),
            buckets: buckets.iter().map(|b| b.to_string()).collect(),
        }
    }

    fn base() -> Vec<Service> {
        vec![
            svc("db", ServiceRole::Database),
            svc("app", ServiceRole::App),
        ]
    }

    #[test]
    fn reads_json_and_rejects_unknown() {
        let s: Substitute =
            serde_json::from_str(r#"{"kind":"s3","service":"s3","buckets":["uploads"]}"#).unwrap();
        assert_eq!(s, sub("s3", &["uploads"]));
        assert!(
            serde_json::from_str::<Substitute>(
                r#"{"kind":"s3","service":"s3","buckets":["uploads"],"x":1}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<Substitute>(
                r#"{"kind":"gcs","service":"s3","buckets":["uploads"]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn accepts_valid_and_empty() {
        assert!(validate(&[], &[]).is_ok());
        assert!(validate(&[sub("s3", &["uploads", "my.bucket-1"])], &base()).is_ok());
    }

    #[test]
    fn bucket_names() {
        let long_ok = "a".repeat(63);
        let long_ng = "a".repeat(64);
        for ok in ["abc", "a.b", long_ok.as_str(), "a-b", "1ab"] {
            assert!(bucket_name(ok), "{ok}");
        }
        for ng in [
            "ab",
            long_ng.as_str(),
            "192.168.0.1",
            "a..b",
            "Upload",
            "-abc",
            "abc-",
            ".abc",
            "abc.",
            "xn--abc",
            "sthree-abc",
            "amzn-s3-demo-abc",
            "abc-s3alias",
            "abc--ol-s3",
            "abc.mrap",
            "abc--x-s3",
            "abc--table-s3",
            "a_b",
        ] {
            assert!(!bucket_name(ng), "{ng}");
        }
        assert!(validate(&[sub("s3", &["Upload"])], &base()).is_err());
    }

    #[test]
    fn bucket_counts() {
        assert!(validate(&[sub("s3", &[])], &base()).is_err());
        assert!(validate(&[sub("s3", &["aaa", "aaa"])], &base()).is_err());
        let eight: Vec<String> = (0..8).map(|i| format!("bucket{i}")).collect();
        let nine: Vec<String> = (0..9).map(|i| format!("bucket{i}")).collect();
        let mk = |b: Vec<String>| Substitute {
            kind: SubstituteKind::S3,
            service: "s3".into(),
            buckets: b,
        };
        assert!(validate(&[mk(eight)], &base()).is_ok());
        assert!(validate(&[mk(nine)], &base()).is_err());
    }

    #[test]
    fn service_name_collisions() {
        for bad in ["S3", "1s3", "s3-", "", &"a".repeat(33), "s_3"] {
            assert!(
                validate(&[sub(bad, &["uploads"])], &base()).is_err(),
                "{bad}"
            );
        }
        for host in RESERVED_HOSTS {
            assert!(
                validate(&[sub(host, &["uploads"])], &base()).is_err(),
                "{host}"
            );
        }
        assert!(validate(&[sub("localhost", &["uploads"])], &base()).is_err());
        assert!(validate(&[sub("ip6-allrouters", &["uploads"])], &base()).is_err());
        assert!(validate(&[sub("app", &["uploads"])], &base()).is_err());
        assert!(validate(&[sub("app-real", &["uploads"])], &base()).is_err());
        let mut with_alias = base();
        with_alias[0].aliases.push("storage".into());
        assert!(validate(&[sub("storage", &["uploads"])], &with_alias).is_err());
        assert!(validate(&[sub("other", &["uploads"])], &with_alias).is_ok());
        // `<service>-real` が既存の名前と重なる。
        let mut named = base();
        named.push(svc("s3-real", ServiceRole::Other));
        assert!(validate(&[sub("s3", &["uploads"])], &named).is_err());
    }

    #[test]
    fn two_substitutes_rejected() {
        let two = [sub("s3", &["uploads"]), sub("s3b", &["other"])];
        assert!(validate(&two, &base()).is_err());
    }

    #[test]
    fn needs_app() {
        let no_app = vec![svc("db", ServiceRole::Database)];
        assert!(validate(&[sub("s3", &["uploads"])], &no_app).is_err());
    }

    #[test]
    fn env_collision_with_app() {
        let mut services = base();
        services[1]
            .env
            .insert("AWS_REGION".into(), "ap-northeast-1".into());
        assert!(validate(&[sub("s3", &["uploads"])], &services).is_err());
        let mut dr = base();
        dr[1].env.insert("AWS_DEFAULT_REGION".into(), "x".into());
        assert!(validate(&[sub("s3", &["uploads"])], &dr).is_err());
        let mut ig = base();
        ig[1]
            .env
            .insert("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS".into(), "true".into());
        assert!(validate(&[sub("s3", &["uploads"])], &ig).is_err());
        for ok in ["false", "FALSE", "False"] {
            let mut f = base();
            f[1].env
                .insert("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS".into(), ok.into());
            assert!(validate(&[sub("s3", &["uploads"])], &f).is_ok(), "{ok}");
        }
        for ng in ["true", "1", "", "no"] {
            let mut f = base();
            f[1].env
                .insert("AWS_IGNORE_CONFIGURED_ENDPOINT_URLS".into(), ng.into());
            assert!(validate(&[sub("s3", &["uploads"])], &f).is_err(), "{ng}");
        }
        // 全体の接続先は AWS_ENDPOINT_URL_S3 が優先されるので拒否しない。
        let mut ep = base();
        ep[1]
            .env
            .insert("AWS_ENDPOINT_URL".into(), "http://x".into());
        assert!(validate(&[sub("s3", &["uploads"])], &ep).is_ok());
        // app 以外の env は対象にしない。
        let mut other = base();
        other[0].env.insert("AWS_REGION".into(), "x".into());
        assert!(validate(&[sub("s3", &["uploads"])], &other).is_ok());
    }

    #[test]
    fn services_content() {
        let list = services(&[sub("s3", &["uploads"])]);
        assert_eq!(list.len(), 1);
        let s = &list[0];
        assert_eq!(s.name, "s3");
        assert_eq!(s.image, MOTO_IMAGE);
        assert_eq!(s.role, ServiceRole::Other);
        assert_eq!(s.expose, 5000);
        assert_eq!(
            s.env
                .get("S3_IGNORE_SUBDOMAIN_BUCKETNAME")
                .map(String::as_str),
            Some("true")
        );
        assert_eq!(
            s.ready,
            ReadyCheck::Http {
                path: "/moto-api/".into(),
                tls: false
            }
        );
        assert_eq!(s.ready_timeout_ms, 120_000);
        assert!(s.volumes.is_empty() && s.command.is_empty() && s.aliases.is_empty());
        assert!(s.start_after.is_empty() && s.files.is_empty() && s.web_build.is_none());
    }

    #[test]
    fn app_env_values() {
        let env = app_env(&[sub("files", &["uploads"])]);
        assert_eq!(env["AWS_ENDPOINT_URL_S3"], "http://files:5000");
        assert_eq!(env["AWS_ACCESS_KEY_ID"], ACCESS_KEY_ID);
        assert_eq!(env["AWS_SECRET_ACCESS_KEY"], SECRET_ACCESS_KEY);
        assert_eq!(env["AWS_REGION"], "us-east-1");
        assert_eq!(env["AWS_DEFAULT_REGION"], "us-east-1");
        assert_eq!(env.len(), 5);
        assert!(app_env(&[]).is_empty());
    }

    #[test]
    fn expand_adds_container_and_env_to_app_only() {
        let original = vec![
            svc("app", ServiceRole::App),
            svc("db", ServiceRole::Database),
            svc("web", ServiceRole::App),
        ];
        let subs = [sub("s3", &["uploads"])];
        let out = expand(&original, &subs);
        let names: Vec<&str> = out.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["app", "db", "web", "s3"]);
        assert_eq!(out[0].env, app_env(&subs));
        assert_eq!(out[2].env, app_env(&subs));
        assert!(out[1].env.is_empty());
        assert_eq!(out[3], services(&subs)[0]);
        assert!(original[0].env.is_empty());
        assert_eq!(expand(&original, &[]), original);
    }

    #[test]
    fn unconfirmed_lists() {
        assert!(unconfirmed(&[]).is_empty());
        let list = unconfirmed(&[sub("s3", &["uploads"])]);
        let joined = list.join("\n");
        for word in ["moto", "KMS", "IAM", "署名", "AWS_ENDPOINT_URL_S3"] {
            assert!(joined.contains(word), "{word}");
        }
    }
}
