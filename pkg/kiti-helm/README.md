# kiti-helm

Native Helm chart loading and rendering. Output is byte-identical to
`helm template` (Helm 3.19) for the charts under `tests/charts/`, including
three upstream charts (podinfo, ingress-nginx, cert-manager).

```rust,no_run
use kiti_helm::{Chart, ReleaseOptions, render};

let chart = Chart::load("podinfo-7.1.0.tgz")?;           // directory or .tgz
let mut opts = ReleaseOptions::new("web", "apps");
opts.values = serde_json::json!({"replicaCount": 2});    // user values
let out = render(&chart, &opts)?;
print!("{}", out.to_template_output());                  // `helm template` text
# Ok::<(), kiti_helm::Error>(())
```

The template language lives in `kiti-gotmpl` (Go `text/template` plus the
sprig library).

## Supported

- **Loading**: chart directories (with `.helmignore`, symlinks followed only
  inside the chart) and `.tgz` archives read in memory. Archives are
  untrusted: absolute paths, `..`, drive letters, links and other non-regular
  entries are refused; per-file (5 MiB), total (100 MiB), entry-count and
  nesting limits apply. UTF-8 BOMs are stripped.
- **Chart files**: `Chart.yaml` (v2; v1 with `requirements.yaml`
  tolerated), validation as Helm does it, `values.yaml`, `values.schema.json`,
  `templates/`, `crds/`, `charts/` (directories and archives, `_`/`.`
  prefixed entries skipped), library charts (only `_` templates).
- **Values**: YAML 1.1 resolution as Helm reads it (`yes`/`on`/`y` are
  booleans, `0755` is octal, `1_000`, merge keys, anchors, all numbers
  `float64`), coalescing with chart defaults (`null` deletes a key),
  subchart scoping, `global` propagation, `condition`, `tags`, `alias`,
  `import-values` (string and `child`/`parent` forms), version-range
  matching of declared dependencies.
- **Schema**: `values.schema.json` of every chart is checked against its
  section of the values, with Helm's report format. Keywords: `type`,
  `enum`, `const`, numeric and length bounds, `pattern`, `items`/
  `prefixItems`/`additionalItems`, `contains`, `uniqueItems`, `required`,
  `properties`, `patternProperties`, `additionalProperties`,
  `propertyNames`, `dependencies`/`dependentRequired`, `allOf`/`anyOf`/
  `oneOf`/`not`, `if`/`then`/`else`, local `$ref`.
- **Rendering objects**: `.Values`, `.Release` (`Name`, `Namespace`,
  `IsInstall`, `IsUpgrade`, `Revision`, `Service`), `.Chart` (all metadata
  fields plus `IsRoot`), `.Subcharts`, `.Capabilities` (`KubeVersion` with
  `Version`/`Major`/`Minor`/`GitVersion`, `APIVersions.Has` with Helm's
  default list plus extra versions, `HelmVersion`), `.Template` (`Name`,
  `BasePath`), `.Files` (`Get`, `GetBytes`, `Glob`, `Lines`, `AsConfig`,
  `AsSecrets`, ranging).
- **Functions**: all of sprig except `env`/`expandenv`, plus `include`,
  `tpl`, `required`, `fail`, `toYaml`, `toYamlPretty`, `fromYaml`,
  `fromYamlArray`, `toJson`, `fromJson`, `fromJsonArray`, `toToml`,
  `lookup` (empty map, or a caller-supplied [`LookupFn`]) and
  `getHostByName` (always `""`).
- **Output**: Helm's template parse order (so later definitions override as
  in Helm), `missingkey=zero`, `<no value>` removal, `NOTES.txt` of the root
  chart returned separately, partials and empty files dropped, document
  splitting, hooks (`helm.sh/hook`, weight, delete policy; unknown events
  skipped), install-order sorting, `# Source:` headers, CRDs on request.
- **Errors**: Helm's messages (`execution error at (file:line:col): msg`,
  `parse error at (...)`, Go template errors) as `miette` diagnostics with
  `kiti::helm::*` codes and template source spans.

## Known gaps

- YAML syntax error texts come from the `granit-parser` scanner, not from
  go-yaml; the error kind and line match, the wording may not.
- `fromToml` is not implemented (returns an `Error` entry); `toToml` follows
  the BurntSushi encoder for maps, scalars and arrays of tables but is not
  verified byte for byte.
- `toYamlPretty` indents sequences like Helm's yaml.v3 encoder but keeps the
  quoting rules of the default encoder.
- Date functions always use UTC; Helm uses the local time zone of the host.
- `duration` accepts any integer; Go's sprig only converts strings and
  `int64` values (literals and `float64` values yield `0s` in Helm).
- `genPrivateKey "dsa"` is not supported.
- `include`/`template` nesting is limited to 200 levels (Helm: 1000
  repetitions of one name).
- Schema validation ignores `format`, remote `$ref`s and vocabularies
  beyond the keywords listed above; messages for rarer keywords may differ.
- Post-renderers, `--show-only`, `--output-dir` and `.Capabilities` from a
  live cluster are out of scope; `lookup` needs a caller-supplied function.
