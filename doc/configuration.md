# Kit configuration (`kiti.dev/v1alpha1`)

A **kit** is one YAML document describing everything kiti builds. The full
machine-readable reference is the JSON Schema in
[`data/schemas/kit.v1alpha1.schema.json`](https://github.com/ionutnechita/kiti/blob/main/data/schemas/kit.v1alpha1.schema.json)
(also printed by `kiti kit schema`; point your editor's YAML language server at it).

```yaml
apiVersion: kiti.dev/v1alpha1
kind: Kit
imports: [layers/common.yaml]   # optional, see "Layering"
metadata:
  name: edge-rke2               # DNS-1123 label
  description: …
  labels: { site: plant-3 }
spec:
  host: …        # Day-0 host: address, containerRuntime, proxy, dns, ntp
  registry: …    # backend zot (default) | harbor | external
  nodes: […]     # machines: name, address, mac, roles, ssh, bmc, labels
  os: …          # optional OS provisioning (provider: pxe)
  cluster: …     # provider: kind | rke2 | kubeadm | capi
  services: …    # catalogs + selected services
  extensions: …  # cpuManager, sriov
```

Unknown fields are errors everywhere: a typo never silently does nothing.

## Processing pipeline

1. **Render** the file with minijinja (strict: an undefined variable is an error).
2. **Parse** YAML and check `apiVersion` / `kind`.
3. **Load imports** (recursively, depth ≤ 16, cycles rejected) and merge them in order,
   then merge this file on top.
4. **Deserialize** into the typed model (errors name the field path).
5. **Validate** semantic rules (`kiti kit validate`).

## Templating

Available in every kit file:

| Name | Kind | Meaning |
|---|---|---|
| `kit_dir` | variable | absolute directory of the file being rendered |
| `kit_file` | variable | absolute path of the file being rendered |
| `env(name)` / `env(name, default)` | function | environment variable; error if unset without default |
| `to_yaml`, `tojson` | filter | serialize a value |
| `b64encode`, `b64decode` | filter | base64 |
| `sha256` | filter | hex digest of a string |

Output is not auto-escaped; quote with `| tojson` when interpolating arbitrary strings.
Block tags trim their trailing newline and leading indentation, so `{% for %}` loops can
generate list items cleanly (see `data/kits/rke2.yaml`).

## Layering (`imports`)

`imports` lists files that sit *below* the current one. Merge rules, overlay wins:

1. mapping + mapping → merged key by key, recursively;
2. list + list where **every** item on both sides is a mapping with a string `name`
   (nodes, services, SR-IOV policies, …) → merged by `name`: matching items are merged
   recursively, new items are appended in overlay order;
3. anything else (scalars, plain lists) → replaced;
4. `null` replaces too — use it to clear an inherited value.

To drop an inherited service, set `enabled: false` on it in the upper layer.

## Secrets

Any secret field takes a reference with exactly one key:

```yaml
password: { env: KITI_REGISTRY_PASSWORD }
key:      { file: "{{ kit_dir }}/keys/id_ed25519" }   # one trailing newline stripped
token:    { value: inline }                           # works, but validation warns
```

Relative `file:` paths resolve against the directory of the top-level kit file; use
`{{ kit_dir }}` to make a layer self-relative. Secrets are resolved only when used and are
redacted by `kiti kit render`.

## Clusters

| `provider` | Nodes | Notes |
|---|---|---|
| `kind` | ignored | `controlPlanes`, `workers`, `portMappings` (bind `127.0.0.1` unless `listenAddress`) |
| `rke2` | required, SSH | `version` (`v1.34.1+rke2r1`), `cni` (canal/calico/cilium/none), `token`, extra `config` |
| `kubeadm` | required, SSH | `controlPlaneEndpoint` required with >1 control plane |
| `capi` | required, BMC + MAC | `controlPlaneEndpoint` (free VIP), `infrastructure.provider: metal3` with verified `image` |

All providers accept `version` and `network.{podCidr,serviceCidr}`.

## Registry

`spec.registry.backend` picks the registry every image is mirrored into; `kiti init`
starts a local one on the Day-0 host and verifies it end to end (TLS against the kiti CA,
anonymous `/v2/` refused, the configured login accepted).

| `backend` | Runs as | Notes |
|---|---|---|
| `zot` (default) | one container (Docker or Podman) | pinned by digest, read-only rootfs, no capabilities, htpasswd auth |
| `harbor` | Docker Compose project `kiti-harbor-<workspace-id>` | needs Docker and Compose ≥ 2.24; Podman is refused |
| `external` | — | `url` required; `caFile` for a private CA |

Both local backends serve HTTPS with the kiti registry certificate on `host.address:port`
(`port`, default 9000). The password comes from `password` (a secret reference) or is
generated into `.kiti/secrets/registry-password` (0600).

**Harbor** (v2.16.0). kiti writes `.kiti/registry/harbor/harbor.yml` (0600) itself:
`hostname` is the host address (`localhost` for a loopback address, which Harbor refuses),
the admin is always `admin` (`username` must be `admin`), and the internal database password
is generated into `.kiti/secrets/harbor-db-password`. Harbor's pinned `prepare` image renders
the Compose project with only the files it needs mounted (no host root, no privileged mode,
no network), and kiti adds `compose.override.yml`, which

- pins every Harbor image by digest,
- names the containers `kiti-harbor-<workspace-id>-<service>`, so several workspaces coexist,
- publishes **only HTTPS**, on `host.address:port`. Harbor's mandatory HTTP listener only
  redirects to HTTPS and stays inside the Compose network; no HTTP port is opened on the host,
- sends container logs to Docker's `local` driver (`docker logs`) instead of a fixed syslog
  port on the host.

Data (database, blobs) lives in `.kiti/registry/harbor/data`, logs in `.../logs`. A re-run with
the same configuration and a healthy project reports `unchanged`; a changed configuration or
a reissued certificate re-runs `prepare` and recreates the containers. Harbor applies its
admin password only on first start: to change `password` later, change it in Harbor too, or
`kiti deinit --purge` and start over. `kiti deinit` runs `docker compose down` for the
project; `--purge` also deletes Harbor's files, which its containers own as other users
(postgres 999, Harbor 10000), from a short-lived helper container — no `sudo` needed.

## Validation codes

`kiti kit validate` reports every finding at once; `--strict` makes warnings fatal;
`-o json` emits a machine-readable report.

| Code | Severity | Rule |
|---|---|---|
| `api-version` | error | `apiVersion` must be `kiti.dev/v1alpha1` |
| `name`, `node.name` | error | DNS-1123 label |
| `node.duplicate-name`, `node.duplicate-address` | error | unique per kit |
| `node.roles` | error | at least one role |
| `node.mac` | error | `aa:bb:cc:dd:ee:ff` |
| `node.ssh` | error | SSH required by rke2/kubeadm |
| `port` | error | ports must not be 0 |
| `registry.url` | error | required for `external`, forbidden otherwise |
| `registry.ca` | warning | `caFile` ignored for local registries |
| `registry.harbor-user` | error | `username` must be `admin` for `harbor` |
| `cluster.version` | error | `vMAJOR.MINOR.PATCH[+suffix]` |
| `cluster.control-plane` | error | ≥1 control-plane node for node-based providers |
| `cluster.quorum` | warning | even number of control planes |
| `nodes.ignored` | warning | nodes given to `kind` |
| `kind.control-planes` | error | ≥1 |
| `kubeadm.endpoint` | error | endpoint required for HA |
| `capi.endpoint` | error | VIP must not be a node address |
| `metal3.bmc`, `metal3.mac` | error | every node needs BMC and MAC |
| `image.checksum` | error | `sha256:<64 hex>` |
| `os.mac` | error | MAC required for OS provisioning |
| `range.family`, `range.order` | error | DHCP ranges |
| `cidr`, `cidr.overlap` | error | pod/service CIDRs |
| `service.duplicate` | error | service selected twice |
| `sriov.num-vfs`, `sriov.selector`, `sriov.resource` | error | SR-IOV policies and networks |
| `host.ntp` | warning | multi-node cluster without NTP |
| `secret.inline` | warning | inline secret value |
| `bmc.insecure` | warning | BMC TLS verification disabled |
