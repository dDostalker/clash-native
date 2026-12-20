# 桌面端内核设置

停止内核并关闭系统代理后，可修改网络、DNS、TUN、性能和日志级别。修改会经过 clash-rs 配置校验，保存到应用配置目录中的 `preferences.json`，下次启动内核时生效。校验不占用端口，启动时仍可能遇到其他进程已占用端口的情况。

| 入口 | 用法 |
| --- | --- |
| 设置 → 网络 | 混合端口同时支持 HTTP 和 SOCKS5。可另开独立端口，留空并点“应用”关闭独立端口。新增端口绑定本机。 |
| 设置 → DNS | 选“跟随配置”保留配置中的解析器，选“系统”使用系统解析。选 DoH 预设会覆盖主解析器、引导解析器和代理节点域名解析器，保留配置中的 fallback 和 nameserver-policy。使用内核 DNS 时可选增强模式，也可开启本机 UDP 和 TCP 监听。 |
| 设置 → TUN | Linux 下可选 MTU、自动或手动路由、绕过私有 IPv4 网段、接管 53 端口。手动路由需要自行配置系统路由。DNS 接管要求启用内核 DNS。TUN 开关在仪表盘，需可访问 /dev/net/tun 并具有 CAP_NET_ADMIN。 |
| 设置 → 性能 | 调整 TCP 和 AnyTLS 缓冲区以及关闭连接记录的上限。保留条数影响连接页的流量排行。 |
| 设置 → 工具 | 内核运行时查看版本、查询 A 或 AAAA、清理缓存、搜索规则、更新提供者。DNS 查询要求内核 DNS 已开启。清理 Fake-IP 会移除当前映射。 |
| 连接 → 流量排行 | 查看活动和最近关闭的连接，按目标主机、端口、协议聚合，最多显示前 50 项。点击“刷新排行”重新读取。 |

## 临时覆盖当前配置

在“设置 → 常规”中选择本地 YAML 文件。应用读取一次文件，在内存里合并并校验。移除覆盖、切换配置、重新导入、恢复直连或退出应用都会清除覆盖。更新同一订阅和重启内核会保留覆盖。保存订阅不会写入覆盖内容。

以下示例将一条规则放在现有规则之前，并为内核 DNS 配置静态地址。

```yaml
prepend-rules:
  - DOMAIN,example.org,REJECT
hosts:
  printer.home.arpa: 192.168.1.20
dns:
  enable: true
  use-hosts: true
  nameserver:
    - 1.1.1.1
```

映射逐项合并，普通列表整体替换。对 rules、proxies、proxy-groups 可使用 prepend- 或 append- 增补列表。末尾已有 MATCH 的规则集通常应使用 prepend-rules。内核设置页显式选择的值优先于覆盖文件，选择“跟随配置”可让文件中的对应值生效。

覆盖文件还支持代理与规则提供者、profile、experimental、interface、routing-mark、IPv6、统一延迟、TCP 保活和地理数据库配置。可用字段以 apps/desktop/src/kernel.rs 的 patch 函数为准。只加载可信文件，提供者和数据库配置可能触发外部下载。控制器、入站监听、TUN 设备和模式由应用管理。
