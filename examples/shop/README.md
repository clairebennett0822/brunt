# Demo Shop Collection

A self-contained [OpenCollection YAML](https://www.usebruno.com/) example collection demonstrating:

- Collection-level Bearer authentication inherited by order requests (`opencollection.yml`)
- Per-environment variables with secret masking (`environments/local.yml`)
- Declarative token extraction (`auth/login.yml` -> `token`) and response assertions
- Dynamic placeholder generation (`{{$randomInt}}` in `orders/create.yml`)
- Multi-step load scenario with per-VU `setup` excluded from stats and CI `fail_if` gates (`brunt.yml`)

## Commands

```bash
# Pre-flight compatibility check (whole collection or named scenario)
brunt check examples/shop --env local
brunt check examples/shop --scenario checkout

# Send a single request (with secrets redacted by default)
brunt send examples/shop/auth/login.yml --env local

# Run the checkout scenario against a local server on 127.0.0.1:8080
brunt load examples/shop --scenario checkout

# Save a JSON baseline and compare a subsequent run
brunt load examples/shop --scenario checkout --json > baseline.json
brunt load examples/shop --scenario checkout --baseline baseline.json --fail-if 'p99 > +20%'
```
