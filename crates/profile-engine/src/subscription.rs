//! Subscriptions: what a subscription server reports, and when to fetch again.

use std::time::{Duration, SystemTime};

use core_model::BoxFuture;

use crate::pipeline::parse_config;

/// Traffic quota and expiry as a subscription server reports them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubscriptionInfo {
    pub upload: u64,
    pub download: u64,
    pub total: Option<u64>,
    /// When the subscription runs out, in seconds since the Unix epoch.
    pub expire: Option<u64>,
}

/// Parse a `subscription-userinfo` header, such as
/// `upload=4557; download=6484; total=8000; expire=1671815870`. Fields may be
/// missing or in any order; `None` when none of them is there.
pub fn parse_userinfo(header: &str) -> Option<SubscriptionInfo> {
    let mut info = SubscriptionInfo::default();
    let mut found = false;
    for field in header.split(';') {
        let Some((name, value)) = field.split_once('=') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<u64>() else {
            continue;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "upload" => info.upload = value,
            "download" => info.download = value,
            "total" => info.total = Some(value),
            "expire" => info.expire = Some(value),
            _ => continue,
        }
        found = true;
    }
    found.then_some(info)
}

/// The `profile-update-interval` header, which counts hours.
pub fn parse_update_interval(header: &str) -> Option<Duration> {
    header
        .trim()
        .parse::<u64>()
        .ok()
        .and_then(|hours| hours.checked_mul(3600))
        .map(Duration::from_secs)
}

/// The file name of a `content-disposition` header, preferring the RFC 5987
/// `filename*` form. Only the name itself is kept, never a path.
pub fn parse_disposition_filename(header: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    let mut extended: Option<String> = None;
    for part in header.split(';').map(str::trim) {
        if let Some(value) = part.strip_prefix("filename*=") {
            let value = value.trim_matches('"');
            // charset'language'value
            extended = value.splitn(3, '\'').nth(2).and_then(percent_decode);
        } else if let Some(value) = part.strip_prefix("filename=") {
            let value = value.trim().trim_matches('"');
            plain = Some(value.replace("\\\"", "\""));
        }
    }
    let name = extended.or(plain)?;
    let name = name.rsplit(['/', '\\']).next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether a subscription last fetched at `last` is due at `now`. A zero
/// `interval` is never due: the profile updates only when asked.
pub fn is_due(last: Option<SystemTime>, interval: Duration, now: SystemTime) -> bool {
    if interval.is_zero() {
        return false;
    }
    match last {
        None => true,
        Some(last) => now.duration_since(last).is_ok_and(|age| age >= interval),
    }
}

/// A download: its headers, and its body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Fetched {
    /// The first header named `name`, whatever the case of either.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Downloads subscription documents.
pub trait SubscriptionFetcher: Send + Sync {
    /// `Err` with the reason the download failed.
    fn fetch(&self, url: &str) -> BoxFuture<'_, Result<Fetched, String>>;
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("cannot download {url}: {reason}")]
    Download { url: String, reason: String },
    #[error("{url} returned a web page, not a config")]
    NotAConfig {
        url: String,
        /// What the server claimed to send, to tell a portal page from a
        /// Cloudflare challenge.
        content_type: Option<String>,
    },
    #[error("the config is not valid YAML: {0}")]
    Parse(String),
}

/// A downloaded config and what the server said about it.
#[derive(Debug, PartialEq, Eq)]
pub struct Downloaded {
    /// The profile as downloaded, ready for [`crate::build`].
    pub yaml: String,
    pub info: Option<SubscriptionInfo>,
    /// The interval the server asks clients to fetch again after.
    pub update_interval: Option<Duration>,
    /// The name the server gives the profile.
    pub file_name: Option<String>,
}

/// A profile whose document lives at `url`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    pub url: String,
}

impl Subscription {
    /// Download the config and read the headers that describe it. A web page
    /// in place of the config, as servers send to an expired account or a
    /// browser, is refused by the content itself, not by the headers: the
    /// same airports that serve the YAML also mislabel it `text/html`.
    pub async fn fetch(&self, fetcher: &dyn SubscriptionFetcher) -> Result<Downloaded, FetchError> {
        let fetched = fetcher
            .fetch(&self.url)
            .await
            .map_err(|reason| FetchError::Download {
                url: self.url.clone(),
                reason,
            })?;
        let text = String::from_utf8_lossy(&fetched.body);
        // Airports commonly label the Clash YAML `text/html`; the body is
        // what counts, and real markup always starts with `<`.
        let is_html = text.trim_start().starts_with('<');
        if is_html {
            return Err(FetchError::NotAConfig {
                url: self.url.clone(),
                content_type: fetched.header("content-type").map(str::to_owned),
            });
        }
        parse_config(&text).map_err(|error| FetchError::Parse(error.to_string()))?;

        Ok(Downloaded {
            yaml: text.into_owned(),
            info: fetched
                .header("subscription-userinfo")
                .and_then(parse_userinfo),
            update_interval: fetched
                .header("profile-update-interval")
                .and_then(parse_update_interval),
            file_name: fetched
                .header("content-disposition")
                .and_then(parse_disposition_filename),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "proxies:\n  - {name: A, type: ss}\nrules: [MATCH,A]\n";

    fn served(headers: &[(&str, &str)], body: &str) -> Fetched {
        Fetched {
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            body: body.as_bytes().to_vec(),
        }
    }

    struct Serving(Fetched);

    impl SubscriptionFetcher for Serving {
        fn fetch(&self, _: &str) -> BoxFuture<'_, Result<Fetched, String>> {
            Box::pin(async { Ok(self.0.clone()) })
        }
    }

    struct Unreachable;

    impl SubscriptionFetcher for Unreachable {
        fn fetch(&self, _: &str) -> BoxFuture<'_, Result<Fetched, String>> {
            Box::pin(async { Err("404 Not Found".into()) })
        }
    }

    fn subscription() -> Subscription {
        Subscription {
            url: "https://example.com/sub?token=x".into(),
        }
    }

    #[test]
    fn userinfo_is_read_in_any_order_and_with_fields_missing() {
        assert_eq!(
            parse_userinfo("upload=4557; download=6484; total=8000; expire=1671815870"),
            Some(SubscriptionInfo {
                upload: 4557,
                download: 6484,
                total: Some(8000),
                expire: Some(1_671_815_870),
            })
        );
        assert_eq!(
            parse_userinfo("expire=5 ; TOTAL=10;download=1"),
            Some(SubscriptionInfo {
                upload: 0,
                download: 1,
                total: Some(10),
                expire: Some(5),
            })
        );
        assert_eq!(
            parse_userinfo("download=0"),
            Some(SubscriptionInfo::default())
        );
    }

    #[test]
    fn userinfo_that_is_not_there_is_none() {
        assert_eq!(parse_userinfo(""), None);
        assert_eq!(parse_userinfo("upload=many; nope"), None);
    }

    #[test]
    fn update_interval_is_in_hours() {
        assert_eq!(
            parse_update_interval("24"),
            Some(Duration::from_secs(86_400))
        );
        assert_eq!(parse_update_interval("0"), Some(Duration::ZERO));
        assert_eq!(parse_update_interval("daily"), None);
    }

    #[test]
    fn the_file_name_is_read_from_both_disposition_forms() {
        assert_eq!(
            parse_disposition_filename("attachment; filename=Airport.yaml"),
            Some("Airport.yaml".into())
        );
        assert_eq!(
            parse_disposition_filename(r#"attachment; filename="My Airport.yaml""#),
            Some("My Airport.yaml".into())
        );
        assert_eq!(
            parse_disposition_filename(
                "attachment; filename=airport.yaml; filename*=UTF-8''%E6%9C%BA%E5%9C%BA.yaml"
            ),
            Some("机场.yaml".into())
        );
        // A server cannot pick where the file goes.
        assert_eq!(
            parse_disposition_filename("attachment; filename=../../etc/passwd"),
            Some("passwd".into())
        );
        assert_eq!(parse_disposition_filename("inline"), None);
        assert_eq!(parse_disposition_filename("attachment; filename="), None);
    }

    fn ago(duration: Duration) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000) - duration
    }

    #[test]
    fn a_zero_interval_is_never_due() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(!is_due(None, Duration::ZERO, now));
        assert!(!is_due(
            Some(ago(Duration::from_secs(999_999))),
            Duration::ZERO,
            now
        ));
    }

    #[test]
    fn a_profile_is_due_when_never_fetched_or_old_enough() {
        let interval = Duration::from_secs(3600);
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(is_due(None, interval, now));
        assert!(!is_due(
            Some(ago(Duration::from_secs(3600 - 1))),
            interval,
            now
        ));
        assert!(is_due(Some(ago(interval)), interval, now));
        assert!(is_due(
            Some(ago(Duration::from_secs(999_999))),
            interval,
            now
        ));
        // A clock that went backwards is no reason to fetch.
        assert!(!is_due(Some(now + Duration::from_secs(60)), interval, now));
    }

    #[tokio::test]
    async fn a_config_is_returned_with_what_the_server_said_about_it() {
        let downloaded = subscription()
            .fetch(&Serving(served(
                &[
                    ("content-type", "text/yaml; charset=utf-8"),
                    (
                        "subscription-userinfo",
                        "upload=1; download=2; total=3; expire=4",
                    ),
                    ("profile-update-interval", "12"),
                    ("content-disposition", "attachment; filename=Airport.yaml"),
                ],
                CONFIG,
            )))
            .await
            .expect("fetched");

        assert_eq!(downloaded.yaml, CONFIG);
        assert_eq!(
            downloaded.info,
            Some(SubscriptionInfo {
                upload: 1,
                download: 2,
                total: Some(3),
                expire: Some(4),
            })
        );
        assert_eq!(
            downloaded.update_interval,
            Some(Duration::from_secs(43_200))
        );
        assert_eq!(downloaded.file_name.as_deref(), Some("Airport.yaml"));
    }

    #[tokio::test]
    async fn a_web_page_in_place_of_the_config_is_refused() {
        let error = subscription()
            .fetch(&Serving(served(
                &[("content-type", "text/html")],
                "<!doctype html><html><title>Login</title></html>",
            )))
            .await
            .expect_err("not a config");
        let FetchError::NotAConfig { content_type, .. } = error else {
            panic!("not a config");
        };
        assert_eq!(content_type.as_deref(), Some("text/html"));

        // Also when the server labels it plainly.
        let error = subscription()
            .fetch(&Serving(served(&[], "<html>expired</html>")))
            .await
            .expect_err("not a config");
        assert!(matches!(error, FetchError::NotAConfig { .. }));
    }

    #[tokio::test]
    async fn a_config_mislabeled_as_html_is_still_a_config() {
        let downloaded = subscription()
            .fetch(&Serving(served(
                &[("content-type", "text/html; charset=UTF-8")],
                CONFIG,
            )))
            .await
            .expect("fetched");
        assert_eq!(downloaded.yaml, CONFIG);
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_config_is_refused() {
        let error = subscription()
            .fetch(&Serving(served(&[], "proxies: [\n")))
            .await
            .expect_err("invalid yaml");
        assert!(matches!(error, FetchError::Parse(_)), "{error}");
    }

    #[tokio::test]
    async fn a_failed_download_says_why() {
        let error = subscription()
            .fetch(&Unreachable)
            .await
            .expect_err("download failed");
        let message = error.to_string();
        assert!(
            message.contains("https://example.com/sub?token=x"),
            "{message}"
        );
        assert!(message.contains("404 Not Found"), "{message}");
    }
}
