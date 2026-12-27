# brunt

[English](../README.md) | **简体中文** | [日本語](README.ja.md) | [한국어](README.ko.md)

**在终端里直接压测你的 Bruno（OpenCollection YAML）HTTP 请求——默认开启协调遗漏修正、内置 CI 回归门禁，并支持原地查看、编辑与重发失败请求。**

![brunt 终端实时看板、脱敏失败检视与原地编辑重发演示](assets/demo.gif)

## 为什么选择 `brunt`？

如果你的 API 请求已经以 [Bruno](https://www.usebruno.com/)（OpenCollection YAML）格式保存在 Git 仓库里，做一次接口压测不该逼着你把登录和下单流程再重写成一套独立的 JavaScript 脚本。

`brunt` 用单个 Rust 二进制和同一套 HTTP/1.1 & HTTP/2（`hyper` + `rustls`）传输层同时解决单次调试和并发压测：

- **复用现有 HTTP 请求**：直接运行单个 OpenCollection YAML 请求、目录式集合、`curl` 命令、直连 URL，或 `brunt.yml` 多步骤场景（每个 VU 独立执行且不计入统计的 `setup` 登录步骤、集合/目录级认证继承、声明式 `runtime.actions` 与 `assertions`，以及静态翻译常见 `bru.setVar` 脚本）。压测前先跑 `brunt check`，即可一眼区分哪些请求已就绪、哪些仅缺本地变量、哪些用到了暂不支持的特性。
- **可信的延迟数据**：支持固定并发（`-c`）与固定到达率（`--rate`），**默认开启协调遗漏（Coordinated Omission）修正**，基于 `HdrHistogram` 聚合分位数，具备 VU 级变量/Cookie 隔离、预热排除与客户端瓶颈告警。
- **原地失败调试**：内置 `ratatui` 实时终端看板，直接显示吞吐、延迟分布和 `--fail-if` 判定结果；按 `Enter` 查看按原因归组、自动脱敏的失败请求/响应样本，按 `e` 直接用 `$EDITOR` 打开请求 YAML 修改并立刻重发验证，按 `+`/`-` 动态调整并发 VU 数。
- **开箱即用的 CI 回归门禁**：管道输出或 CI 环境自动关闭 TUI；支持导出结构化 JSON 报告（`--json` 或 `-o report.json`）、基线对比（`brunt compare`）与 `--fail-if` 阈值判断（退出码：`0` 通过、`1` 触发阈值、`2` 参数/配置错误）。
- **默认安全**：默认禁止对非本机远端主机发起压测，必须显式通过 `--allow-host` 或 `brunt.yml` 中的 `allow_hosts` 放行；默认对敏感请求头、Token、查询参数与密钥变量进行脱敏。

## 安装

### 从源码安装（`cargo`）

需要 Rust 1.85+（2024 edition）：

```bash
cargo install --git https://github.com/clairebennett0822/brunt brunt
```

### 预编译二进制

可从 [GitHub Releases](https://github.com/clairebennett0822/brunt/releases) 下载 Linux（`x86_64`）、macOS（`aarch64` / `x86_64`）与 Windows（`x86_64`）压缩包，并附带 `SHA256SUMS.txt` 校验文件。

> **macOS 提示**：预编译的 macOS 二进制尚未经过代码签名或 Apple 公证。通过浏览器下载时可能会被 Gatekeeper 拦截；解压后可执行 `xattr -d com.apple.quarantine ./brunt` 解除隔离，或使用 `cargo` 从源码安装。

## 快速开始

可以直接使用仓库自带的多步骤 OpenCollection 示例集合 [`examples/shop/`](../examples/shop/)。请先启动它的演示服务器（只需要 Node.js）：

```bash
node examples/shop/server.mjs
```

然后在另一个终端中运行：

```bash
# 从单个 OpenCollection YAML 请求开始
brunt check examples/shop/auth/login.yml --env local
brunt send examples/shop/auth/login.yml --env local
brunt load examples/shop/auth/login.yml --env local -c 10 -d 5s

# 通过 --var 补充缺失的本地变量或密钥
brunt check examples/shop/orders/list.yml --env local --var token=demo-token

# 预检并压测多步骤场景（绝不静默跳过不支持的脚本，直接标出文件与行号）
brunt check examples/shop --scenario checkout
brunt load examples/shop --scenario checkout

# 直接通过 curl 命令对演示服务器发起压测
brunt load 'curl -H "Authorization: Bearer demo-token" http://127.0.0.1:8080/orders' -c 20 -d 15s

# 固定到达率压测（默认启用协调遗漏修正，最多使用 20 个 VU）
brunt load examples/shop --scenario checkout --rate 50 -c 20 -d 10s

# 保留实时 TUI 或文本摘要的同时写出 JSON 基线报告
brunt load examples/shop --scenario checkout -o main.json

# CI 回归对比与阈值门禁
brunt load examples/shop --scenario checkout --baseline main.json -o now.json --fail-if 'p99 > +20%' --fail-if 'error_rate > 1%'
brunt compare main.json now.json
```

### 针对自有集合的常用命令

```bash
# 无需集合文件，直接发送任意 URL
brunt send https://httpbin.org/get

# 压测单个 OpenCollection YAML 请求或整个集合目录
brunt load users/list.yml -c 50 -d 30s

# 显式放行远端主机执行压测（默认出于安全禁止对非本机发压）
brunt load --scenario checkout --allow-host staging.example.com
```

### 交互式 TUI 快捷键

在交互式终端中，`brunt load` 会自动启动实时看板（管道输出、指定 `--json` 或处于 CI 环境时自动切换为纯文本报告）：

- `Enter` — 打开脱敏失败检视器，失败按步骤和原因归组
- `↑` / `↓` 和 `←` / `→` — 选择失败原因，以及该原因下的样本
- `e` — 用 `$VISUAL` / `$EDITOR` 打开失败请求 YAML 并原地重发
- `+` / `-` — 运行中动态增减虚拟用户数
- `q` / `Ctrl-C` — 提前停止并输出最终汇总报告

## 支持范围

`brunt` 面向 Bruno 目录式 OpenCollection YAML 的声明式 HTTP 子集；遇到不支持的特性时会快速失败并标出精确文件路径和行号，绝不静默跳过。

**当前支持：**

- **输入格式**：目录式 OpenCollection YAML 集合（`opencollection.yml`、`folder.yml`、单请求 `.yml`、`environments/*.yml`）、单个请求 `.yml` 文件、`curl` 命令、直连 HTTP/HTTPS URL 以及可选的 `brunt.yml` 场景配置。
- **HTTP 与认证**：HTTP/1.1 & HTTP/2、路径/查询参数、JSON/文本/XML/SPARQL/表单/Multipart 请求体，以及 `none` / `bearer` / `basic` / `apikey` 认证及其集合/目录继承。
- **变量与运行时**：`{{var}}` 与 `{{process.env.NAME}}` 模板、内置动态占位符（`{{$guid}}`、`{{$timestamp}}`、`{{$randomInt}}` 等）、声明式 `runtime.actions`（`set-variable`）与 `runtime.assertions`，以及简单 `bru.setVar` / `bru.setEnvVar` 赋值的静态翻译。
- **压测模型**：固定并发（`-c`）与固定到达率（`--rate`），默认启用协调遗漏修正并排除预热期。

**暂不支持：**

- 任意 JavaScript 脚本（`pre-request`、`post-response`、`tests` 或 visualization 中超出简单 `bru.setVar` / `bru.setEnvVar` 的逻辑）。
- 非 HTTP 协议请求（`gRPC`、`WebSocket`、`GraphQL`）。
- 单文件打包式 OpenCollection 导出（`bundled: true` / 内联 `items:`）以及旧版 Bruno `.bru` / `bruno.json` 集合。
- OAuth 2.0 / AWS SigV4 认证流、分阶段阶梯加压（ramp-up）以及 CSV/外部测试数据源。

压测前运行 `brunt check <集合或文件>`：标记为 `[VARS]` 的请求说明特性本身完全支持，只需补上 `--env <环境名>` 或 `--var KEY=VALUE`；标记为 `[FAIL]` 的请求则会列出不支持的具体位置和行号。

## 性能与精度基准

使用 `./scripts/bench.sh 10 50` 针对确定性本地服务端可复现测试（Apple Silicon `arm64`，macOS，`oha 1.17.0`，`wrk 4.2.0`）：

**吞吐测试（50 并发，10 秒，零延迟服务端）**

| 工具 | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` | 233,199 | 0.207 | 0.296 | 0.388 |
| `oha` | 226,306 | 0.216 | 0.272 | 0.357 |
| `wrk` | 255,068 | 0.145 | 0.221 | 0.289 |

**固定到达率协调遗漏修正测试（20 req/s，1 连接，20 ms 基线 + 每 50 请求 1 秒卡顿）**

| 工具 | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt`（默认开启 CO 修正） | 19 | 263.935 | 889.343 | 1001.983 |
| `oha --latency-correction` | 19 | 262.902 | 888.155 | 1001.898 |
| `oha`（未修正） | 19 | 21.923 | 22.025 | 1001.690 |

完整测试方法、注意事项与复现命令见 [`docs/benchmarks.md`](benchmarks.md)。

## 架构与开发

核心 crate 结构与设计约束见 [ARCHITECTURE.md](../ARCHITECTURE.md)，版本变更记录见 [CHANGELOG.md](../CHANGELOG.md)。

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`brunt` 的部分代码在 AI 编程助手协助下完成。测试在 CI 中运行；基准测试由人工执行，可通过 `scripts/bench.sh` 复现。

## 许可证

本项目采用双许可证，你可任选其一使用：

- Apache License, Version 2.0（[LICENSE-APACHE](../LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](../LICENSE-MIT)）
