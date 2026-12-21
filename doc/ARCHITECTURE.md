# clash-native 桌面端架构

桌面应用通过 Rust 库链接 clash-lib，发布时无需另带内核程序。下图中的模块都在同一个进程内。

```mermaid
flowchart TD
  UI["Rune 窗口 · State"] -->|mpsc 命令| Worker["后台线程 · Tokio"]
  Worker --> Store["config-store · 配置索引、覆盖和备份"]
  Worker -->|读取文件或 HTTPS 下载| Import["desktop/import.rs"]
  Import --> Pipeline["profile-engine · 解析 YAML、覆盖应用设置"]
  Pipeline -->|EffectiveConfig| Validate["core-clash · CoreValidator"]
  Validate -->|校验通过| Worker
  Worker -->|CoreController| Host["core-clash · InProcessCore"]
  Host -->|启动、热加载、停止| Core["内核线程 · clash-lib"]
  Host <-->|本地控制接口| Core
  Host -->|CoreEvent::State| UI
  Worker -->|AppHandle 更新配置名称和错误| UI
```

- **core-model** 定义各模块共享的配置、控制接口、事件及错误类型。
- **配置生命周期** 启动应用时优先从本机恢复已保存的配置，未保存时选择内置直连，等待用户启动内核。导入后保留一份当前配置。内核运行中先热加载，成功后再更新当前配置。重启内核沿用当前配置，退出应用后清除会话。
- **config-store** 写入前加锁并核对磁盘索引。新文件写完后原子替换 `profiles.yaml`，再清理旧文件。目录布局见[桌面端内核设置](desktop-settings.md)。
- **运行时文件** 内核使用持久化数据目录作为工作目录。Unix 使用会话临时目录内的套接字，Windows 使用命名管道。正常退出时先关闭内核，再释放临时目录。
- **导入限制** 支持本地 UTF-8 文件和直接返回 Clash YAML 的 HTTPS 链接。最大 8 MiB，下载超时 20 秒，不跟随重定向。只导入可信来源，配置中的外部资源可能触发额外网络请求。
