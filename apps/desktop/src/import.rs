use core_model::{BoxFuture, CoreError, EffectiveConfig, Result};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes};
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use profile_engine::{
    ConfigValidator,
    subscription::{Fetched, Subscription, SubscriptionFetcher},
};
use std::{io::Read, path::Path, time::Duration};

const LIMIT: usize = 8 * 1024 * 1024;
struct Downloader;

impl SubscriptionFetcher for Downloader {
    fn fetch(&self, url: &str) -> BoxFuture<'_, std::result::Result<Fetched, String>> {
        let request = Request::get(url)
            .header("User-Agent", "clash-native/0.1")
            .body(Empty::<Bytes>::new());
        Box::pin(async move {
            let connector = hyper_rustls::HttpsConnectorBuilder::new()
                .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
                .map_err(|_| "TLS 初始化失败")?
                .https_only()
                .enable_http1()
                .build();
            let response = Client::builder(TokioExecutor::new())
                .build(connector)
                .request(request.map_err(|_| "链接格式错误")?)
                .await
                .map_err(|_| "订阅连接失败")?;
            if !response.status().is_success() {
                return Err(format!("订阅返回 HTTP {}", response.status()));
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

pub async fn load(source: &str, dir: &Path, port: u16) -> Result<EffectiveConfig> {
    let source = source.trim();
    let (name, yaml) = if source.starts_with("https://") {
        let subscription = Subscription {
            url: source.to_owned(),
        };
        let download =
            tokio::time::timeout(Duration::from_secs(20), subscription.fetch(&Downloader))
                .await
                .map_err(|_| CoreError::Timeout("订阅下载".into()))?
                .map_err(|err| match err {
                    profile_engine::subscription::FetchError::Download { reason, .. } => {
                        CoreError::Other(reason)
                    }
                    _ => CoreError::Other("订阅未返回有效的 Clash YAML".into()),
                })?;
        ("在线订阅", download.yaml)
    } else {
        if source.is_empty() || source.contains("://") {
            return Err(CoreError::Other(
                "请输入本地文件路径或 HTTPS 订阅链接".into(),
            ));
        }
        let path = Path::new(source);
        if !path.is_file() {
            return Err(CoreError::Other("找不到配置文件".into()));
        }
        let mut yaml = String::new();
        std::fs::File::open(path)?
            .take(LIMIT as u64 + 1)
            .read_to_string(&mut yaml)?;
        if yaml.len() > LIMIT {
            return Err(CoreError::Other("配置超过 8 MiB".into()));
        }
        ("本地配置", yaml)
    };
    prepare(name, &yaml, dir, port)
}

pub(crate) fn prepare(name: &str, yaml: &str, dir: &Path, port: u16) -> Result<EffectiveConfig> {
    let invalid = || CoreError::Other("请检查 Clash YAML 配置格式和节点定义".into());
    let map = profile_engine::parse_config(yaml).map_err(|_| invalid())?;
    if !["proxies", "proxy-groups", "rules", "proxy-providers"]
        .iter()
        .any(|key| {
            map.get(*key).is_some_and(|v| {
                v.as_sequence().is_some_and(|a| !a.is_empty())
                    || v.as_mapping().is_some_and(|a| !a.is_empty())
            })
        })
    {
        return Err(invalid());
    }
    let config = super::build_config(dir, port, name, yaml).map_err(|_| invalid())?;
    core_clash::CoreValidator
        .validate(&config.yaml)
        .map_err(|_| invalid())?;
    Ok(config)
}
