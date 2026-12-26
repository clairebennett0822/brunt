# Demo Shop Collection

A self-contained [OpenCollection YAML](https://www.usebruno.com/) example collection demonstrating:

- Collection-level Bearer authentication inherited by order requests (`opencollection.yml`)
- Per-environment variables with secret masking (`environments/local.yml`)
- Declarative token extraction (`auth/login.yml` -> `token`) and response assertions
- Dynamic placeholder generation (`{{$randomInt}}` in `orders/create.yml`)
- Multi-step load scenario with per-VU `setup` excluded from stats and CI `fail_if` gates (`brunt.yml`)

## Try it

Start the demo server, which needs [Node.js](https://nodejs.org/) 18 or later and nothing else. Run all commands from the root of the repository.

```bash
node examples/shop/server.mjs
```

Then run `brunt` in a second terminal:

```bash
# Pre-flight compatibility check (whole collection or named scenario)
brunt check examples/shop --env local
brunt check examples/shop --scenario checkout

# Send a single request (with secrets redacted by default)
brunt send examples/shop/auth/login.yml --env local

# Load test the checkout scenario
brunt load examples/shop --scenario checkout

# Save a JSON baseline and compare a subsequent run
brunt load examples/shop --scenario checkout -o baseline.json
brunt load examples/shop --scenario checkout --baseline baseline.json --fail-if 'p99 > +20%'
```

## Debug a failing request

1. Set `"qty": 0` in [`orders/create.yml`](orders/create.yml). The server rejects such orders.
2. Run `brunt load examples/shop --scenario checkout`. Half of the requests fail with status 422.
3. Press `Enter` to see why, and `e` to open the request in your editor.
4. Set `qty` back to `1`, save, and close the editor. `brunt` resends the request, and it succeeds.

## Use another port

If port 8080 is taken:

```bash
node examples/shop/server.mjs 8081
brunt load examples/shop --scenario checkout --var baseUrl=http://127.0.0.1:8081
```
