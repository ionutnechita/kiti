# Workflows (`kind: Workflow`)

A workflow is a graph of **plugin** invocations. kiti checks the whole graph
before running anything, runs independent steps in parallel, records each
result, and on the next run continues where it stopped.

```sh
kiti workflow validate wf.yaml
kiti workflow run wf.yaml [-k kit.yaml] [--var name=value]... [--dry-run] [--fresh]
kiti plugin list
kiti plugin show core.download      # input/output JSON Schema
```

Schema: [`data/schemas/workflow.v1alpha1.schema.json`](https://github.com/ionutnechita/kiti/blob/main/data/schemas/workflow.v1alpha1.schema.json).
Examples: [`data/workflows/`](https://github.com/ionutnechita/kiti/tree/main/data/workflows).

```yaml
apiVersion: kiti.dev/v1alpha1
kind: Workflow
metadata:
  name: tool-install            # DNS label; names the state file
spec:
  concurrency: 4                # steps running at once (default 4)
  inputs:
    url: {description: Archive location}          # required
    dest: {default: tools}                         # optional
  steps:
    - id: fetch                 # lowercase letters, digits, `_`
      uses: core.download       # plugin
      retries: 3                # extra attempts after a retryable failure
      timeout: 10m
      with:
        url: "{{ vars.url }}"
        digest: sha256:…
    - id: unpack
      uses: core.extract
      with:
        archive: "{{ steps.fetch.outputs.path }}"   # implies: after fetch
        dest: "{{ vars.dest }}"
    - id: notify
      uses: core.echo
      needs: [unpack]           # explicit ordering without data
      if: vars.dest != "tools"  # skipped when false
```

## Dependencies and order

A step runs after the steps it lists in `needs` **and** after every step it
references as `steps.<id>` in `with` or `if`. Steps without a path between
them run concurrently. `--dry-run` prints the resulting groups.

## Templating

Strings in `with` are minijinja templates with strict undefined variables.
A string that is exactly one `{{ expression }}` keeps the expression's
type — numbers, booleans, lists and objects pass through unchanged; any
other templated string renders to a string. Context:

| Name | Value |
|---|---|
| `vars.<name>` | workflow inputs (`--var` values are strings; defaults keep their type) |
| `steps.<id>.status` | `ok`, `reused`, `skipped`, `FAILED` |
| `steps.<id>.outputs` | the step's output (successful steps) |
| `kit` | the merged kit, when run with `-k` |

`if` is an expression over the same context.

## Failures, retries, cancellation

- A plugin error is *retryable* (network, timeouts) or not (invalid input,
  digest mismatch, a failing command). Retryable errors are retried up to
  `retries` times with exponential backoff (1s, 2s, 4s … capped at 30s).
- After a failure no new step starts; running steps finish; the rest are
  reported as `not run`. Exit code 1.
- A step whose dependency was skipped is skipped too, unless it has its own
  `if` (which can test `steps.<id>.status`).
- Ctrl-C cancels: running plugins are told to stop and the state is saved. A `core.exec`
  command gets the Ctrl-C itself; 10 s after a Ctrl-C or the step's `timeout` it is ended with
  the processes it started, as far as possible (see
  [Execution and results](executor.md#execution-and-results)). A warning names what is left.

## State and resume

Each finished step, failed ones included, is recorded in
`.kiti/run/workflows/<name>.json` (mode 0600), and so is a run that did not
finish. The file is in the workspace: the kit's directory with `-k`, otherwise the
current directory. A later run **reuses** a step when its plugin and fully
rendered input are unchanged — so after fixing a failure, a re-run continues
at the failed step. Exceptions:

- of the built-in plugins only `core.echo`, `core.exec`, `core.download` and
  `core.extract` are reused; every other one runs each time, as its result
  depends on more than its input. `day0.init`, `cluster.build`,
  `cluster.join`, `os.provision`, `service.build` and `service.deploy` are
  made to be repeated: they only do what is missing. A spec run by
  `executor.run` has to be written that way. Steps that remove or replace
  something (`cluster.remove`, `os.deprovision`, `service.remove`,
  `day0.deinit`, `pki.rotate`) do it again on every run, so keep them in
  workflows of their own;
- external plugins are sent the kit, so a changed kit runs them again; those
  marked not `reusable` always run;
- `confidential: true` steps always run, and their outputs are never written
  to the state file or printed;
- `--fresh` ignores all recorded results.

kiti does not notice a changed file behind an unchanged input: the files of a
`core.exec` command, a local archive of `core.extract`, or, for external
plugins, files the kit points to (`valuesFiles`, `caFile`, secret files). Use
`--fresh` then.

Only one run per workflow and workspace at a time (file lock).

## Built-in plugins

| Name | Input | Output |
|---|---|---|
| `core.echo` | anything | the input |
| `core.assert` | `that` (bool), `message` | — |
| `core.exec` | `argv`, `env`, `stdin`, `sudo`, `timeout` (s), `allowFailure` | `code`, `stdout`, `stderr` (redacted: a secret cannot pass to the next step through them) |
| `core.download` | `url`, `digest` | `path` (in the cache), `digest` |
| `core.extract` | `archive`, `dest`, `stripComponents`, `allowLinks` | `dir`, `entries` |
| `day0.init` | — (needs `-k`) | the `kiti init` report |
| `executor.run` | `spec`, `vars`, `acceptNewHostKeys` (needs `-k`) | the executor report |
| `cluster.build` | `acceptNewHostKeys`, `downloadOnly` (needs `-k`) | the `kiti cluster build` report |
| `service.build` | `acceptNewHostKeys` (needs `-k`) | per service: objects, mirrored images |
| `service.deploy` | — (needs `-k`) | per service: apply counts, readiness; removed services |
| `day0.deinit` | `purge`, `force` (needs `-k`) | the `kiti deinit` report |
| `cluster.join` | `nodes`, `acceptNewHostKeys` (needs `-k`) | the cluster report |
| `cluster.remove` | `nodes` (empty: the whole cluster) (needs `-k`) | the cluster report |
| `os.provision` | `nodes` (default all) (needs `-k`) | the provisioning report |
| `os.deprovision` | `nodes` (needs `-k`) | the deprovisioning report |
| `service.remove` | `name` (needs `-k`) | the removal report |
| `service.list` | — (needs `-k`) | the service list |
| `cluster.kubeconfig` | `export` (path, relative to the workspace) (needs `-k`) | writes the admin kubeconfig (0600, context `kiti-<kit>`); without `export`, where kiti reads the cluster from |
| `image.import` | `files` (relative to the workflow), `localImages`, `name` (needs `-k`) | the import report |
| `pki.list` | — (needs `-k`) | the certificates |
| `pki.rotate` | `action: leaves\|ca\|finish`, `force` (needs `-k`) | the rotation report |
| `catalog.pin` | `repo`, `chart`, `version` | `url`, `digest` and the catalog `entry` |

Built-in plugins can show the person running the workflow a message
(`PluginContext::notify`); `kiti workflow run` prints it as
`!  <step>: <message>`.

Shipped workflows in `data/workflows/`: `day0`, `kind`, `rke2`, `kubeadm`,
`pxe`, `metal3` and `tool-install`. The node workflows take
`--var accept_new_host_keys=true` to trust the host keys of new nodes.

Paths of existing files (`archive`, `spec`) resolve against the workflow's
directory; places kiti creates (`dest`) resolve against the workspace.

## Writing a plugin

Plugins implement `kiti_plugin::TypedPlugin` with typed, schema-described
input and output, and are added to a `kiti_plugin::Registry`:

```rust
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Input { name: String }

#[derive(Debug)]
struct Hello;

#[async_trait]
impl TypedPlugin for Hello {
    type Input = Input;
    type Output = String;
    const NAME: &'static str = "example.hello";
    const DESCRIPTION: &'static str = "Greet someone.";

    async fn run(&self, ctx: &PluginContext, i: Input) -> Result<String, PluginError> {
        Ok(format!("hello {}", i.name))
    }
}

registry.register_typed(Hello)?;
```

Inputs are checked before the step runs (and at validation time when they
contain no templates). `PluginContext` carries the workspace, the kit, the
workflow directory and a cancellation token. Return
`PluginError::retryable` only for failures worth retrying. For tests,
`kiti_plugin::mock::Mock` records inputs and can fail, delay or answer with
fixed outputs; `Registry::replace` swaps it in for a real plugin.
External plugins (separate executables pinned by SHA-256, declared in
`spec.plugins`) are described in [External plugins](plugins.md).
