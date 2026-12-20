//! Operations on the running core's local controller.
use crate::InProcessCore;
use core_model::{CoreController, CoreError, Result, RuleInfo};
use hyper::{Method, StatusCode};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub enum Tool {
    Rules,
    Flows,
    Providers,
    Update { name: String, rules: bool },
    Health(String),
    Lookup { domain: String, ipv6: bool },
    FlushDns,
    FlushFakeIp,
    Version,
}

pub enum Output {
    Rules(Vec<RuleInfo>),
    Flows(Vec<Flow>),
    Providers(Vec<(String, bool)>),
    Message(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flow {
    pub dst_host: String,
    pub dst_port: u16,
    pub protocol: String,
    pub active_count: usize,
    pub closed_count: usize,
    pub bytes_total: u64,
}

#[derive(Deserialize)]
struct ProviderList {
    providers: BTreeMap<String, serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "Answer", default)]
    answers: Vec<Answer>,
    #[serde(rename = "Status")]
    code: u16,
}
#[derive(Deserialize)]
struct Answer {
    data: String,
    ttl: u32,
}

impl InProcessCore {
    pub async fn tool(&self, tool: Tool) -> Result<Output> {
        use crate::runtime::path_segment;
        use Tool::*;
        match tool {
            Rules => return self.rules().await.map(Output::Rules),
            Version => {
                return self
                    .version()
                    .await
                    .map(|v| Output::Message(format!("clash-rs · {v}")));
            }
            _ => {}
        }
        self.control("core tools", move |c| {
            Box::pin(async move {
                let message = match tool {
                    Flows => {
                        return c
                            .get("/flows?top=50&include_closed=true")
                            .await
                            .map(Output::Flows);
                    }
                    Providers => {
                        let mut all = Vec::new();
                        for (path, rules) in
                            [("/providers/proxies", false), ("/providers/rules", true)]
                        {
                            let reply: ProviderList = c.get(path).await?;
                            all.extend(reply.providers.into_keys().map(|name| (name, rules)));
                        }
                        return Ok(Output::Providers(all));
                    }
                    Update { name, rules } => {
                        let kind = if rules { "rules" } else { "proxies" };
                        c.send(
                            Method::PUT,
                            &format!("/providers/{kind}/{}", path_segment(&name)),
                            None,
                            StatusCode::ACCEPTED,
                        )
                        .await
                        .map_err(|_| CoreError::other("提供者更新失败"))?;
                        format!("{name} · 已提交更新")
                    }
                    Health(name) => {
                        c.send(
                            Method::GET,
                            &format!("/providers/proxies/{}/healthcheck", path_segment(&name)),
                            None,
                            StatusCode::ACCEPTED,
                        )
                        .await?;
                        format!("{name} · 已提交健康检查")
                    }
                    Lookup { domain, ipv6 } => {
                        let name = domain.trim();
                        if name.is_empty()
                            || name.len() > 253
                            || !name
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-')
                        {
                            return Err(CoreError::other("请输入域名，不含协议和路径"));
                        }
                        let kind = if ipv6 { "AAAA" } else { "A" };
                        let r: Reply = c
                            .get(&format!(
                                "/dns/query?name={}&type={kind}",
                                path_segment(name)
                            ))
                            .await
                            .map_err(|_| CoreError::other("查询失败，请检查内核 DNS 和域名"))?;
                        if r.answers.is_empty() {
                            format!("{name} · {kind} · 无结果（{}）", r.code)
                        } else {
                            format!(
                                "{name} · {kind}\n{}",
                                r.answers
                                    .into_iter()
                                    .map(|a| format!("{} · TTL {} s", a.data, a.ttl))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            )
                        }
                    }
                    FlushDns | FlushFakeIp => {
                        let fake = matches!(tool, FlushFakeIp);
                        let path = if fake {
                            "/cache/fakeip/flush"
                        } else {
                            "/cache/dns/flush"
                        };
                        c.send(Method::POST, path, None, StatusCode::NO_CONTENT)
                            .await
                            .map_err(|_| {
                                CoreError::other(if fake {
                                    "无法清理，请检查 Fake-IP 是否启用"
                                } else {
                                    "DNS 清理失败"
                                })
                            })?;
                        if fake {
                            "Fake-IP 映射已清理"
                        } else {
                            "DNS 缓存已清理"
                        }
                        .into()
                    }
                    _ => unreachable!(),
                };
                Ok(Output::Message(message))
            })
        })
        .await
    }
}
