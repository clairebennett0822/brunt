# brunt

[English](../README.md) | **简体中文** | [日本語](README.ja.md) | [한국어](README.ko.md)

**在终端里直接对你的 Bruno（OpenCollection YAML）API 集合发起压测——一行不改——并原地查看、编辑和重发失败请求。**

![brunt 终端实时看板、脱敏失败检视与原地编辑重发演示](assets/demo.gif)

## 为什么选择 `brunt`？

如果你的 API 请求已经以 [Bruno](https://www.usebruno.com/)（OpenCollection YAML）格式保存在 Git 仓库里，做一次接口压测不该逼着你把登录和下单流程再重写成一套独立的 JavaScript 脚本。

`brunt` 用单个 Rust 二进制和同一套 HTTP/1.1 & HTTP/2（`hyper` + `rustls`）传输层同时解决单次调试和并发压测：

- **零迁移压测**：直接运行单个 OpenCollection YAML 请求、整个目录、`curl` 命令、直连 URL，或 `brunt.yml` 多步骤场景（每个 VU 独立执行且不计入统计的 `setup` 登录步骤、集合/目录级认证继承、声明式 `runtime.actions` 与 `assertions`，以及静态翻译常见 `bru.setVar` 脚本）。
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

## 快速开始

可以直接使用仓库自带的多步骤 OpenCollection 示例集合 [`examples/shop/`](../examples/shop/)。请先启动它的演示服务器（只需要 Node.js）：

```bash
node examples/shop/server.mjs
```

然后在另一个终端中运行：

```bash
# 压测前兼容性预检（绝不静默跳过不支持的脚本，直接标出文件与行号）
brunt check examples/shop --scenario checkout

# 发送单次请求，查看完整请求/响应（默认脱敏）与各阶段耗时
brunt send examples/shop/auth/login.yml --env local

# 压测示例中的多步骤场景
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

## 许可证

本项目采用双许可证，你可任选其一使用：

- Apache License, Version 2.0（[LICENSE-APACHE](../LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](../LICENSE-MIT)）
