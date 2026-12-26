# brunt

[English](../README.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | **한국어**

**Bruno(OpenCollection YAML) 컬렉션을 단 한 줄도 수정하지 않고 터미널에서 바로 부하 테스트하고, 실패한 요청을 그 자리에서 확인·수정·재전송하세요.**

![brunt 실시간 TUI 대시보드, 민감 정보 마스킹 실패 인스펙터 및 즉시 수정 재전송 데모](assets/demo.gif)

## 왜 `brunt`인가요?

API 요청이 이미 [Bruno](https://www.usebruno.com/)(OpenCollection YAML) 형식으로 Git에 관리되고 있다면, 부하 테스트를 위해 로그인과 결제 플로우를 별도의 JavaScript 테스트 스위트로 다시 작성할 필요가 없습니다.

`brunt`는 단일 Rust 바이너리와 동일한 HTTP/1.1 & HTTP/2(`hyper` + `rustls`) 전송 계층으로 단건 디버깅과 부하 테스트를 모두 해결합니다.

- **마이그레이션 없는 부하 테스트** — 단일 OpenCollection YAML 파일, 전체 디렉터리, `curl` 명령어, URL 직접 지정 또는 `brunt.yml` 멀티스텝 시나리오(통계에서 제외되는 VU별 `setup`, 컬렉션/폴더 인증 상속, 선언적 `runtime.actions`·`assertions`, 단순 `bru.setVar` 정적 변환)를 그대로 실행합니다.
- **신뢰할 수 있는 지연 시간 측정** — 고정 동시성(`-c`)과 고정 도착률(`--rate`) 모델을 지원하며 **Coordinated Omission(조정 누락) 보정이 기본 활성화**되어 있습니다. `HdrHistogram` 백분위수, VU별 변수/쿠키 격리, 워밍업 제외, 클라이언트 병목 경고를 제공합니다.
- **실시간 실패 디버깅** — 처리량, 지연 시간 분포, `--fail-if` 판정을 보여주는 `ratatui` 라이브 대시보드에서 `[Enter]`로 원인별로 묶인, 민감 정보가 마스킹된 실패 요청/응답 샘플을 확인하고, `[e]`로 `$EDITOR`에서 YAML을 고쳐 즉시 재전송하며, `[+/-]`로 실행 중 VU 수를 조절할 수 있습니다.
- **CI 회귀 게이트 지원** — 파이프 출력이나 CI 환경에서는 TUI를 자동으로 비활성화하며, JSON 리포트 저장(`--json`, `-o report.json`), 기준선 비교(`brunt compare`), `--fail-if` 임계치 검증(종료 코드 `0` 통과, `1` 임계치 초과, `2` 사용/설정 오류)을 제공합니다.
- **기본 안전 설계** — `--allow-host` 또는 `brunt.yml`의 `allow_hosts`에 명시되지 않은 원격 호스트로의 부하 전송을 차단하며, 인증 헤더·토큰·쿼리 파라미터·시크릿 변수를 기본적으로 마스킹합니다.

## 설치

### 소스에서 설치 (`cargo`)

Rust 1.85 이상(edition 2024)이 필요합니다:

```bash
cargo install --git https://github.com/clairebennett0822/brunt brunt
```

### 사전 빌드 바이너리

[GitHub Releases](https://github.com/clairebennett0822/brunt/releases)에서 Linux(`x86_64`), macOS(`aarch64` / `x86_64`), Windows(`x86_64`) 아카이브와 `SHA256SUMS.txt`를 받을 수 있습니다.

## 빠른 시작

저장소에 포함된 멀티스텝 OpenCollection 예제 [`examples/shop/`](../examples/shop/)로 바로 시작할 수 있습니다. 먼저 데모 서버를 실행하세요(Node.js만 있으면 됩니다):

```bash
node examples/shop/server.mjs
```

그런 다음 다른 터미널에서 실행하세요:

```bash
# 예제 시나리오 호환성 사전 검사 (지원되지 않는 스크립트를 조용히 건너뛰지 않고 파일·줄 번호로 보고)
brunt check examples/shop --scenario checkout

# 단건 요청 전송 및 요청/응답 상세·단계별 타이밍 확인
brunt send examples/shop/auth/login.yml --env local

# 예제의 멀티스텝 시나리오 부하 테스트
brunt load examples/shop --scenario checkout

# 데모 서버를 대상으로 curl 명령어에서 바로 부하 테스트
brunt load 'curl -H "Authorization: Bearer demo-token" http://127.0.0.1:8080/orders' -c 20 -d 15s

# 고정 도착률 부하 테스트 (CO 보정 기본 활성, 최대 20 VU)
brunt load examples/shop --scenario checkout --rate 50 -c 20 -d 10s

# 라이브 TUI/텍스트 요약을 유지하면서 JSON 기준선 파일 저장
brunt load examples/shop --scenario checkout -o main.json

# 기준선 대비 CI 회귀 검증
brunt load examples/shop --scenario checkout --baseline main.json -o now.json --fail-if 'p99 > +20%' --fail-if 'error_rate > 1%'
brunt compare main.json now.json
```

### 내 컬렉션에서의 일반적인 사용법

```bash
# 컬렉션 파일 없이 임의의 URL 단건 전송
brunt send https://httpbin.org/get

# 단일 OpenCollection YAML 또는 컬렉션 디렉터리 부하 테스트
brunt load users/list.yml -c 50 -d 30s

# 원격 호스트를 명시적으로 허용해 부하 테스트 (안전상 기본 차단)
brunt load --scenario checkout --allow-host staging.example.com
```

### 라이브 TUI 단축키

- `Enter` — 마스킹된 실패 인스펙터 열기 (단계와 원인별로 그룹화)
- `↑` / `↓` 및 `←` / `→` — 실패 원인과 해당 샘플 선택
- `e` — `$VISUAL` / `$EDITOR`로 실패 요청 YAML 편집 후 즉시 재전송
- `+` / `-` — 실행 중 가상 사용자 수 증감
- `q` / `Ctrl-C` — 테스트 조기 종료 및 최종 요약 출력

## 벤치마크 및 정확도 검증

`./scripts/bench.sh 10 50`으로 로컬 재현 가능한 측정 결과(Apple Silicon `arm64`, macOS, `oha 1.17.0`, `wrk 4.2.0`):

**처리량 (50 동시 연결, 10초, 지연 없는 서버)**

| 도구 | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` | 233,199 | 0.207 | 0.296 | 0.388 |
| `oha` | 226,306 | 0.216 | 0.272 | 0.357 |
| `wrk` | 255,068 | 0.145 | 0.221 | 0.289 |

**고정 도착률 Coordinated Omission 검증 (20 req/s, 1 연결, 기본 20ms + 50번째마다 1초 지연)**

| 도구 | Requests/s | p50 (ms) | p90 (ms) | p99 (ms) |
| :--- | ---: | ---: | ---: | ---: |
| `brunt` (기본 CO 보정) | 19 | 263.935 | 889.343 | 1001.983 |
| `oha --latency-correction` | 19 | 262.902 | 888.155 | 1001.898 |
| `oha` (미보정) | 19 | 21.923 | 22.025 | 1001.690 |

자세한 측정 방법과 재현 절차는 [`docs/benchmarks.md`](benchmarks.md)를 참고하세요.

## 아키텍처 및 개발

설계 원칙은 [ARCHITECTURE.md](../ARCHITECTURE.md), 변경 내역은 [CHANGELOG.md](../CHANGELOG.md)에서 확인할 수 있습니다.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 라이선스

다음 두 라이선스 중 하나를 선택하여 사용할 수 있습니다:

- Apache License, Version 2.0 ([LICENSE-APACHE](../LICENSE-APACHE))
- MIT License ([LICENSE-MIT](../LICENSE-MIT))
