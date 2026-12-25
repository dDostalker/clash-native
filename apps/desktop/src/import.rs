use core_model::{BoxFuture, CoreError, EffectiveConfig, Result};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes};
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use profile_engine::{
    ConfigValidator,
    subscription::{Fetched, Subscription, SubscriptionFetcher},
};
use std::{io::Read, path::Path, time::Duration};
use url::Url;

use config_store::MAX_YAML_BYTES as LIMIT;

/// Airports decide what to serve from the `User-Agent`: an unknown client
/// gets a web page or a plain node list instead of the Clash YAML, so lead
/// with a known one.
const USER_AGENT: &str = "clash.meta/1.19.10 clash-native/0.1";

/// Subscription links are short URLs; chase redirects up to this many hops.
const MAX_REDIRECTS: usize = 5;

struct Downloader;

impl SubscriptionFetcher for Downloader {
    fn fetch(&self, url: &str) -> BoxFuture<'_, std::result::Result<Fetched, String>> {
        let mut url = url.to_owned();
        Box::pin(async move {
            let connector = hyper_rustls::HttpsConnectorBuilder::new()
                .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
                .map_err(|_| "TLS 初始化失败")?
                .https_only()
                .enable_http1()
                .build();
            let client = Client::builder(TokioExecutor::new()).build(connector);
            let mut response = None;
            for _ in 0..=MAX_REDIRECTS {
                let request = Request::get(url.as_str())
                    .header("User-Agent", USER_AGENT)
                    .body(Empty::<Bytes>::new());
                let current = client
                    .request(request.map_err(|_| "链接格式错误")?)
                    .await
                    .map_err(|_| "订阅连接失败")?;
                let target = redirect_target(
                    &url,
                    current.status().as_u16(),
                    current
                        .headers()
                        .get(hyper::header::LOCATION)
                        .and_then(|value| value.to_str().ok()),
                );
                let Some(target) = target else {
                    response = Some(current);
                    break;
                };
                url = target;
            }
            let response = match response {
                Some(response) => response,
                None => return Err("订阅重定向次数过多，请检查链接".into()),
            };
            if !response.status().is_success() {
                return Err(match response.status().as_u16() {
                    401 | 403 => "订阅访问被拒绝，请检查链接凭据或有效期".into(),
                    404 => "找不到订阅，请检查链接是否完整".into(),
                    429 => "订阅请求过于频繁，请稍后再试".into(),
                    300..=399 => "订阅发生重定向，请填写最终 HTTPS 地址".into(),
                    _ => format!("订阅返回 HTTP {}", response.status()),
                });
            }
            let headers = response
                .headers()
                .iter()
                .filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_owned())))
                .collect();
            let body = Limited::new(response.into_body(), LIMIT)
                .collect()
                .await
                .map_err(|_| "下载中断或超过 8 MiB")?
                .to_bytes()
                .to_vec();
            std::str::from_utf8(&body).map_err(|_| "订阅需要 UTF-8 编码")?;
            Ok(Fetched { headers, body })
        })
    }
}

/// The HTTPS URL a redirect response points to, if usable. Plain-HTTP targets
/// are refused: the subscription must stay encrypted end to end.
fn redirect_target(current: &str, status: u16, location: Option<&str>) -> Option<String> {
    if !(300..400).contains(&status) {
        return None;
    }
    let base = Url::parse(current).ok()?;
    let target = base.join(location?).ok()?;
    if target.scheme() != "https" || target.host_str().is_none_or(str::is_empty) {
        return None;
    }
    Some(target.into())
}

pub fn normalize(input: &str) -> String {
    let raw = input.trim();
    let raw = ['"', '\'']
        .into_iter()
        .find_map(|q| raw.strip_prefix(q)?.strip_suffix(q))
        .unwrap_or(raw);
    if raw
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        return format!("https://{}", &raw[8..]);
    }
    if let Some(path) = raw
        .strip_prefix("~/")
        .and_then(|p| dirs::home_dir().map(|home| home.join(p)))
    {
        return path.to_string_lossy().into_owned();
    }
    raw.to_owned()
}

pub(crate) fn local_yaml(path: &Path) -> Result<String> {
    let read_error = |err: std::io::Error| {
        CoreError::other(match err.kind() {
            std::io::ErrorKind::NotFound => "找不到配置文件，请检查路径",
            std::io::ErrorKind::PermissionDenied => "没有读取配置文件的权限",
            _ => "配置文件读取失败",
        })
    };
    let meta = path.metadata().map_err(read_error)?;
    if !meta.is_file() {
        return Err(CoreError::other("请选择文件，不能导入目录或特殊设备"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(read_error)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() > LIMIT {
        return Err(CoreError::other("配置超过 8 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| CoreError::other("请将配置文件另存为 UTF-8 编码"))
}

pub async fn load(source: &str, dir: &Path, port: u16) -> Result<EffectiveConfig> {
    let source = source.trim();
    let (name, yaml) = if source.starts_with("https://") {
        let uri = source
            .parse::<hyper::Uri>()
            .map_err(|_| CoreError::other("HTTPS 链接格式错误"))?;
        if uri.host().is_none_or(str::is_empty)
            || source.contains('#')
            || uri.authority().is_some_and(|a| a.as_str().contains('@'))
        {
            return Err(CoreError::other(
                "请填写完整的 HTTPS 链接，去除用户信息和 # 片段",
            ));
        }
        let subscription = Subscription {
            url: source.to_owned(),
        };
        let download =
            // Airports throttle repeat downloads to ~1 KB/s; a 62 KiB
            // profile then takes a minute, so the budget must cover that.
            tokio::time::timeout(Duration::from_secs(90), subscription.fetch(&Downloader))
                .await
                .map_err(|_| CoreError::other("订阅下载超时（90 秒），请检查网络或稍后再试"))?
                .map_err(|err| match err {
                    profile_engine::subscription::FetchError::Download { reason, .. } => {
                        CoreError::Other(reason)
                    }
                    profile_engine::subscription::FetchError::NotAConfig { content_type, .. } => {
                        CoreError::other(match content_type {
                            Some(kind) => format!("订阅返回网页（{kind}），请检查链接及订阅有效期"),
                            None => "订阅返回网页，请检查链接及订阅有效期".to_owned(),
                        })
                    }
                    _ => CoreError::other("订阅格式错误，请选择 Clash YAML 格式"),
                })?;
        ("在线订阅", download.yaml)
    } else {
        if source.contains("://") {
            return Err(CoreError::other(
                "在线订阅仅支持 HTTPS，请使用 Clash YAML 订阅地址",
            ));
        }
        if source.is_empty() {
            return Err(CoreError::other("请输入配置文件路径或 HTTPS 订阅链接"));
        }
        ("本地配置", local_yaml(Path::new(source))?)
    };
    prepare(name, &yaml, dir, port)
}

pub(crate) fn prepare(name: &str, yaml: &str, dir: &Path, port: u16) -> Result<EffectiveConfig> {
    let yaml = yaml.trim_start_matches('\u{feff}');
    if yaml.trim().is_empty() {
        return Err(CoreError::other("配置内容为空"));
    }
    let map = profile_engine::parse_config(yaml).map_err(|_| {
        let location = serde_yaml::from_str::<serde_yaml::Value>(yaml)
            .err()
            .and_then(|e| e.location());
        match location {
            Some(p) => CoreError::other(format!(
                "YAML 第 {} 行、第 {} 列附近有误，请检查缩进和引号",
                p.line(),
                p.column()
            )),
            None => CoreError::other("请使用以键值对为顶层的 Clash YAML 配置"),
        }
    })?;
    let mut usable = false;
    for key in ["proxies", "proxy-groups", "rules"] {
        if let Some(value) = map.get(key).filter(|v| !v.is_null()) {
            let items = value
                .as_sequence()
                .ok_or_else(|| CoreError::other(format!("{key} 应为列表，请检查缩进")))?;
            usable |= !items.is_empty();
        }
    }
    if let Some(value) = map.get("proxy-providers").filter(|v| !v.is_null()) {
        usable |= !value
            .as_mapping()
            .ok_or_else(|| CoreError::other("proxy-providers 应为键值映射"))?
            .is_empty();
    }
    if !usable {
        return Err(CoreError::other(
            "配置缺少有效的节点、节点提供者、策略组或规则",
        ));
    }
    let config = super::build_config(dir, port, name, yaml)
        .map_err(|_| CoreError::other("无法生成运行配置，请检查配置字段"))?;
    core_clash::CoreValidator
        .validate(&config.yaml)
        .map_err(|_| CoreError::other("内核校验失败，请检查节点类型、策略组引用及规则格式"))?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_sources_preserve_case_and_spaces() {
        assert_eq!(normalize("  \"配置 文件.yaml\"\n"), "配置 文件.yaml");
        assert_eq!(
            normalize("'HTTPS://example.org/S?key=AbC'"),
            "https://example.org/S?key=AbC"
        );
        if let Some(home) = dirs::home_dir() {
            assert_eq!(Path::new(&normalize("~/test.yaml")), home.join("test.yaml"));
        }
    }

    #[tokio::test]
    async fn local_import_reads_current_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("配置 文件.yaml");
        std::fs::write(&path, "\u{feff}rules: ['MATCH,REJECT']").unwrap();
        let source = path.to_str().unwrap();
        let first = load(source, dir.path(), 7890).await.unwrap();
        std::fs::write(&path, "rules: ['MATCH,DIRECT']").unwrap();
        assert!(first.yaml.contains("MATCH,REJECT"));
        assert!(
            load(source, dir.path(), 7890)
                .await
                .unwrap()
                .yaml
                .contains("MATCH,DIRECT")
        );
    }

    #[test]
    fn rejects_directory_bad_encoding_and_oversize() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            local_yaml(dir.path())
                .unwrap_err()
                .to_string()
                .contains("目录")
        );
        let path = dir.path().join("invalid.yaml");
        std::fs::write(&path, [0xff]).unwrap();
        assert!(local_yaml(&path).unwrap_err().to_string().contains("UTF-8"));
        std::fs::File::create(&path)
            .unwrap()
            .set_len(LIMIT as u64 + 1)
            .unwrap();
        assert!(local_yaml(&path).unwrap_err().to_string().contains("8 MiB"));
    }

    #[test]
    fn errors_explain_format_without_echoing_secrets() {
        for (yaml, hint) in [
            ("  ", "为空"),
            ("password: secret\nrules: [", "列"),
            ("proxies: {password: secret}", "列表"),
            ("proxy-providers: [secret]", "映射"),
            ("rules: []", "缺少"),
        ] {
            let error = prepare("test", yaml, Path::new("."), 7890)
                .unwrap_err()
                .to_string();
            assert!(error.contains(hint), "{error}");
            assert!(!error.contains("secret"));
        }
    }

    #[test]
    fn redirects_are_chased_but_never_downgraded() {
        assert_eq!(
            redirect_target(
                "https://sub.example/short?t=1",
                302,
                Some("https://sub.example/long?t=1"),
            ),
            Some("https://sub.example/long?t=1".into())
        );
        // A relative location resolves against the current URL.
        assert_eq!(
            redirect_target("https://sub.example/short", 301, Some("/final/sub")),
            Some("https://sub.example/final/sub".into())
        );
        // A plain-HTTP target is refused, as is a missing location, and only
        // redirects produce a target at all.
        assert_eq!(
            redirect_target("https://sub.example/s", 302, Some("http://sub.example/s")),
            None
        );
        assert_eq!(redirect_target("https://sub.example/s", 302, None), None);
        assert_eq!(
            redirect_target("https://sub.example/s", 200, Some("https://sub.example/s")),
            None
        );
    }

    #[tokio::test]
    async fn rejects_invalid_links_before_download() {
        for url in [
            "http://example.org/?token=secret",
            "https://user:secret@example.org/",
            "https://bad host/secret",
        ] {
            let error = load(url, Path::new("."), 7890)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("HTTPS"), "{error}");
            assert!(!error.contains("secret"));
        }
    }
}
