# External plugins

Workflow steps can use plugins that are separate executables, written in any
language. kiti runs a plugin only when the workflow declares it and its
SHA-256 matches. A step then uses it exactly like a built-in plugin: templated
inputs, `needs`, retries, timeouts and resume all work the same way. The same
protocol also builds clusters: see
[Cluster plugins](clusters.md#cluster-plugins-provider-plugin).

```yaml
spec:
  plugins:
    - path: ../plugins/python/wordcount.py   # relative to this file
      sha256: a63df29a68fca057de8ea56f8e989127c57b2012654207583a923c7134727dc1
  steps:
    - id: greet
      uses: core.echo
      with: {text: "hello\nworld"}
    - id: count
      uses: pyacme.wordcount
      with: {text: "{{ steps.greet.outputs.text }}"}
```

```sh
kiti plugin list -w wf.yaml            # built-ins plus wf.yaml's plugins, with their source
kiti plugin show pyacme.wordcount -w wf.yaml
kiti workflow validate wf.yaml         # starts each plugin once to ask what it provides
kiti workflow run wf.yaml
```

Examples:
[`examples/plugins/acme`](https://github.com/ionutnechita/kiti/tree/main/examples/plugins/acme)
(Rust, with the SDK),
[`examples/plugins/python`](https://github.com/ionutnechita/kiti/tree/main/examples/plugins/python)
(Python standard library) and
[`examples/workflows/plugin.yaml`](https://github.com/ionutnechita/kiti/blob/main/examples/workflows/plugin.yaml).

## Trust model

A plugin is code you run, with your user's rights. The pinned digest decides
*which* code that is:

- **Explicit only.** kiti starts nothing that is not listed in
  `spec.plugins`. It never searches `PATH` or plugin directories.
- **Pinned.** Before *every* start (describe, validate, each run), kiti hashes
  the file and refuses to start it on a mismatch (`workflow.plugin-digest`).
  After changing a plugin, review the change, then update the pin
  (`sha256sum FILE`).
- **Reserved names.** External plugins cannot use the built-in namespaces
  `core`, `day0`, `executor`, `cluster`, `service`, `os` and `kiti`, and
  cannot share a name with another plugin.
- **Small environment.** The process gets a cleared environment: only `PATH`,
  `HOME`, `LANG`, `LC_*` and `TMPDIR` are passed on, plus
  `KITI_PLUGIN_PROTOCOL`, `KITI_WORKFLOW` and `KITI_STEP`. Its working
  directory is `.kiti/run/plugins/<workflow>/<step>` in the workspace (mode
  0700), never your current directory.
- **No secret values.** The kit is passed with its references
  (`{env: NAME}`, `{file: path}`), and inline values are sent as `***`. A
  plugin that needs a secret reads it itself, the same way kiti would.
- **Not a sandbox.** The process can still read and write anything your user
  can. The digest is checked right before the process starts, so someone who
  can write the file during that short window could swap it. Keep plugin
  files where only you can write them.

## Protocol (version 1)

The executable reads JSON-RPC 2.0 messages from stdin and writes them to
stdout, **one message per line** (UTF-8, at most 16 MiB). Stdout carries only
protocol messages. Anything written to stderr goes to kiti's log (lines cut at
4 KiB, at most 1000 lines per call).

kiti starts a **new process for each call**: it sends one request, waits for
the answer, then closes stdin. The process should exit when stdin closes;
5 s later it is killed. No state carries over between calls.

### `describe`: what the executable provides

Sent when the workflow is loaded (`validate`, `run`, `plugin list -w`).

```json
→ {"jsonrpc":"2.0","id":1,"method":"describe","params":{"protocol":1}}
← {"jsonrpc":"2.0","id":1,"result":{"protocol":1,"plugins":[
    {"name":"pyacme.wordcount",
     "description":"Count the lines, words and characters of a text.",
     "input":{"type":"object","properties":{"text":{"type":"string"}},
              "required":["text"],"additionalProperties":false},
     "output":{"type":"object"},
     "reusable":true}]}}
```

- `name`: `<namespace>.<name>`, made of lowercase letters, digits, `-` and
  `_`.
- `input`, `output`: JSON Schemas. The default is `true` (anything goes). kiti
  checks every input against `input` itself, at validation time and before
  every run. `$ref`s must point inside the schema; nothing is fetched.
- `reusable` (default `true`): set it to `false` for plugins that look at the
  outside world, so they run every time instead of reusing an old result. A
  result is only reused while the input and the kit are unchanged; files the
  kit points to are not looked at.
- `protocol` must be `1`.

### `validate`: the plugin's own checks

Sent while the workflow is checked, for steps whose input has no templates
(other inputs are checked against the schema before the step runs).

```json
→ {"jsonrpc":"2.0","id":1,"method":"validate","params":{"plugin":"acme.render","input":{"dest":"../x"}}}
← {"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"dest must be a relative path inside the workspace","data":{"kind":"invalidInput"}}}
```

Answer `"result": null` when the input is fine.

### `run`: do the work

```json
→ {"jsonrpc":"2.0","id":1,"method":"run","params":{
     "plugin":"pyacme.wordcount",
     "input":{"text":"hello\nworld"},
     "context":{
       "workflow":"plugin-example", "step":"count",
       "workDir":"/w/.kiti/run/plugins/plugin-example/count",
       "workspace":"/w", "cacheDir":"/w/.kiti/cache",
       "baseDir":"/w/examples/workflows",
       "kit":null}}}
← {"jsonrpc":"2.0","method":"log","params":{"level":"info","message":"11 chars"}}
← {"jsonrpc":"2.0","method":"progress","params":{"message":"counting","fraction":0.5}}
← {"jsonrpc":"2.0","id":1,"result":{"lines":2,"words":2,"chars":11}}
```

- `workDir`: private to this step, kept between runs, and also the process's
  working directory.
- `workspace`: where files the user should see belong.
- `baseDir`: the workflow's directory; resolve paths of existing input files
  against it.
- `kit`: the merged kit when the workflow runs with `-k`, otherwise `null`.
- `result` is the step's output (`steps.<id>.outputs`).

Ignore context fields you don't know; later versions may add more.

### Notifications from the plugin

| Method | Params | Effect |
|---|---|---|
| `log` | `level` (`error`, `warn`, `info`, `debug`, `trace`), `message` | a line in kiti's log |
| `progress` | `message`, `fraction` (0–1, optional) | a line in kiti's log |

Plugins must not send requests to kiti.

### Errors

Answer with a JSON-RPC error. `data.kind` tells kiti what to do:

| `data.kind` | Code (used when `kind` is missing) | kiti |
|---|---|---|
| `invalidInput` | -32602 | fails the step, never retried |
| `retryable` | -32001 | retried if the step has `retries` |
| `fatal` | -32000 (or any other code) | fails the step |

```json
← {"jsonrpc":"2.0","id":1,"error":{"code":-32001,"message":"mirror busy","data":{"kind":"retryable"}}}
```

The message is shown to the user, so it must not contain secrets. Output that
is not JSON-RPC, an answer to the wrong id, or exiting without an answer is a
fatal protocol error; kiti reports the exit status and the last stderr line.

### Cancellation and timeouts

On Ctrl-C, or when the step's `timeout` expires, kiti sends

```json
→ {"jsonrpc":"2.0","method":"cancel"}
```

The plugin should stop, clean up and answer the request (with an error).
After 5 s kiti ends the process and the processes it started: SIGTERM, then
SIGKILL half a second later. What runs as root through `sudo`, or detached
itself, may go on; kiti warns when it sees such a process. `describe` and
`validate` must answer within 30 s.

For `run`, kiti starts the plugin with SIGINT ignored, so the terminal's
Ctrl-C reaches it only as `cancel`. The programs the plugin starts inherit
this: end them yourself when `cancel` arrives. A shell script cannot `trap` an
ignored SIGINT. When kiti itself is killed, stdin closes without `cancel`:
stop then, too.

## Writing a plugin in Rust

Use the `kiti-plugin-sdk` crate, which depends only on serde, serde_json and
schemars:

```toml
[dependencies]
kiti-plugin-sdk = "0.1"
schemars = "1"
serde = { version = "1", features = ["derive"] }
```

```rust,ignore
use kiti_plugin_sdk::{Context, Error, Plugin, Server};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input { name: String }

#[derive(Serialize, JsonSchema)]
struct Output { greeting: String }

struct Hello;

impl Plugin for Hello {
    type Input = Input;
    type Output = Output;
    const NAME: &'static str = "acme.hello";
    const DESCRIPTION: &'static str = "Greet someone.";

    fn run(&self, ctx: &Context, input: Input) -> Result<Output, Error> {
        ctx.info(format!("greeting {} in step {}", input.name, ctx.step()));
        Ok(Output { greeting: format!("hello {}", input.name) })
    }
}

fn main() -> std::process::ExitCode {
    Server::new().plugin(Hello).serve()
}
```

- The JSON Schemas in `describe` come from the input and output types; reject
  unknown fields with `deny_unknown_fields`.
- Override `Plugin::validate` for checks beyond the type. It runs for
  `validate` and before every `run`.
- Return `Error::invalid_input`, `Error::retryable` or `Error::fatal`.
- Set `const REUSABLE: bool = false` for probes.
- `Context` gives `work_dir()`, `workspace()`, `cache_dir()`,
  `base_dir()`/`resolve()`, `kit()`, `log`/`info`/`warn`/`debug`,
  `progress` and `is_cancelled()`. Check `is_cancelled()` in long loops.
- One executable can serve several plugins: `.plugin(A).plugin(B)`.

Build it, then pin it:

```sh
cargo build --release
sha256sum target/release/my-plugin      # → spec.plugins[].sha256
```

## Writing a plugin in another language

Any language that can read lines from stdin and write JSON works.
[`examples/plugins/python/wordcount.py`](https://github.com/ionutnechita/kiti/blob/main/examples/plugins/python/wordcount.py)
is a complete plugin in Python, using only the standard library. Its core:

```python
for line in sys.stdin:
    req = json.loads(line)
    if req.get("id") is None:
        continue                      # notifications, e.g. cancel
    if req["method"] == "describe":
        send({"id": req["id"], "result": {"protocol": 1, "plugins": PLUGINS}})
    elif req["method"] == "run":
        text = req["params"]["input"]["text"]
        send({"id": req["id"], "result": {"words": len(text.split())}})
    else:
        send({"id": req["id"], "error": {"code": -32601, "message": "unknown method"}})
```

Checklist:

- Make the file executable, with a shebang. Only `PATH` from kiti's
  environment is passed on, so `#!/usr/bin/env python3` works.
- Flush stdout after every message.
- Write diagnostics to stderr, never to stdout.
- Exit when stdin closes.
