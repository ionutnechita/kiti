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
| `existing` | ignored | `kubeconfig` (secret reference), optional `context`, `version`: a cluster kiti did not build |

All providers accept `version` and `network.{podCidr,serviceCidr}`.

## Host

### Proxy (`spec.host.proxy`)

`http` and `https` are the proxies for `http://` and `https://` targets. A
login goes in `username` and `password` (a secret reference), never in the
URL. kiti uses the proxy for every download and image copy from the Day-0
host, passes it to KIND nodes, and writes it on RKE2, kubeadm and Cluster API
nodes as systemd drop-ins for containerd, the kubelet and RKE2 (0600; on
Cluster API through a Secret). On PXE nodes it is used for packages, unless it
has a login. Besides the kit's own entries, `noProxy` always holds localhost,
`.svc`, `.cluster.local`, the Day-0 host and registry, every node address, the
pod and service CIDRs and the control-plane endpoint. Without
`spec.host.proxy`, kiti honours `HTTPS_PROXY`/`HTTP_PROXY`/`NO_PROXY`. The
Docker daemon's own pulls use the daemon's proxy settings.

### NTP (`spec.host.ntp`)

The servers are applied on every node: chrony (or systemd-timesyncd, or
chrony installed if neither exists) on RKE2 and kubeadm nodes, and cloud-init
on PXE and Cluster API nodes. Each entry is an IP address or a host name,
without port or options.

### Your own CA (`spec.host.pki`)

```yaml
host:
  pki:
    ca: {cert: pki/ca.crt, key: {file: pki/ca.key}}
    registry: {cert: pki/registry.crt, key: {file: pki/registry.key}}   # optional
    issuer: {cert: pki/issuer.crt, key: {file: pki/issuer.key}}         # optional
```

`kiti init` imports this CA instead of generating one. It must be a CA that
can sign certificates, match its key and be valid now; an intermediate is
fine. The registry certificate must be signed by it and should name the Day-0
address. Certificates are listed and rotated with `kiti pki` (see
[Operations](operations.md)).

`issuer` is the intermediate CA that cert-manager's `kiti-ca` ClusterIssuer
signs service certificates with, used instead of one kiti issues from the CA
(see [Services](services.md#service-certificates)). `key` is a secret
reference. You need it when the CA allows no intermediate CAs (path length
0): have a CA without that limit, usually the organisation's root, issue the
intermediate, and put that root after the CA in the `ca.cert` file so that
nodes trust it as well. The intermediate must be a CA, be valid now, and chain
to the CA file, directly or through certificates that follow it in either
file. `kiti kit validate` checks the chain (error `pki.issuer`). It also warns
(`pki.issuer`) when cert-manager is selected and the CA has path length 0 but
no issuer is given. `issuer` requires `ca`, and is ignored without
cert-manager.

`algorithm: ecdsa-p256 | ecdsa-p384` sets the key algorithm of a CA kiti
generates (at `kiti init`, or by `kiti pki rotate --ca`); the default is
ECDSA P-384. Certificates kiti issues follow the CA's key algorithm. An existing
CA keeps its key until it is rotated (a different `algorithm` is a warning), and
`algorithm` is ignored when the kit brings its own `ca` (warning
`pki.algorithm`).

## Nodes

### Node defaults

`spec.nodeDefaults.ssh` (`user`, `port`, `key`, `password`, `jump`) is
inherited by every node:

```yaml
spec:
  nodeDefaults:
    ssh: {user: kiti, key: {file: ~/.ssh/kiti_ed25519}, jump: {node: bastion}}
  nodes:
    - {name: bastion, address: 203.0.113.10, roles: [control-plane, etcd]}
    - {name: w-1, address: 10.0.0.21, roles: [worker], ssh: {port: 2222}}
    - {name: lab, address: 10.0.0.99, roles: [worker], ssh: {user: root, password: {env: LAB_PW}}}
```

A node without `ssh` gets the defaults whole; a node with `ssh` gets the fields
it leaves out. `key` and `password` count as one setting (a node that sets
either inherits neither), `jump` is taken whole, and the node a default
`jump.node` names does not jump through itself. `ssh: null` opts a node out.
Host keys (`hostKey`) are per node and have no default. `kit render` shows the
merged nodes.

### Node fields

- `ssh.jump`: `{node: <name>}` or `{address, port, user, key|password,
  hostKey}`. One hop. The jump host's key must be pinned or already in
  `known_hosts`, and kiti never trusts it on first use, even with
  `--accept-new-host-keys`.
- `bmc.protocol`: `redfish`, `redfish-virtualmedia`, `idrac-redfish`,
  `idrac-virtualmedia`, `ilo5-redfish`, `irmc`, `ipmi`. `bmc.caFile` is the
  PEM CA of the BMC: doctor and Ironic trust only it. The Bare Metal Operator
  has no per-host CA, so for Cluster API it serves doctor only.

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

kiti sends a registry's login only to the scheme, host and port the kit names (and to the
token server that registry names). When an upload or a redirect continues on another
`https://` host, kiti follows it without the login; if that host asks for one, the error is
`kiti::oci::other_origin`. A registry behind a proxy must therefore answer with the name used
in `url`, and with `https://`: moving an upload from HTTPS to `http://` is refused
(`kiti::oci::insecure_upload`), while the download of a blob may be redirected there, since its
digest is checked. Passing on `Host` and `X-Forwarded-Proto` is usually enough.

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
`kiti deinit --purge` and start over. Harbor's setup passes that password through an env
file, so before the first start kiti refuses one with white space at an end, ` #`, control
characters or `$`, or with a quote at the start (`kiti::registry::harbor_password`). `kiti deinit` runs `docker compose down` for the
project; `--purge` also deletes Harbor's files, which its containers own as other users
(postgres 999, Harbor 10000), from a short-lived helper container — no `sudo` needed.

### Source-registry logins (`spec.registry.upstream`)

```yaml
registry:
  upstream:
    - {host: docker.io, username: me, password: {env: DOCKERHUB_TOKEN}}
```

Mirroring also reads static logins from `$REGISTRY_AUTH_FILE`, else
`$DOCKER_CONFIG/config.json`, else `~/.docker/config.json` (entries made by
`docker login` or `podman login`). Kit entries win. Credential helpers
(`credsStore`, `credHelpers`) are not run: use a static login or the kit.

With `backend: harbor`, kiti creates a private project per source registry
(`docker.io`, `registry.k8s.io`, …) before pushing.

`registry: {backend: harbor, trivy: true}` adds Trivy vulnerability scanning
(the `trivy-adapter` service, pinned by digest, becomes Harbor's default
scanner); `trivy` is a warning (`registry.trivy`) with other backends. Trivy
scans offline: `kiti init` mirrors its vulnerability and Java databases (OCI
artifacts pinned by digest) into the registry and unpacks them into the
scanner's cache, and the adapter runs with `skip_update` and `offline_scan`, so
it never reaches the internet. Expect about 5 GB of disk (registry copy plus
unpacked databases). The databases age: to refresh them, set newer digests and
run `kiti init` again (only changed pins are fetched):

```yaml
registry:
  backend: harbor
  trivy: true
  trivyDb: ghcr.io/aquasecurity/trivy-db:2@sha256:<digest>          # default: kiti's built-in pin
  trivyJavaDb: ghcr.io/aquasecurity/trivy-java-db:1@sha256:<digest>
```

The current digest is the `Docker-Content-Digest` of the tag, e.g.
`skopeo inspect --format '{{.Digest}}' docker://ghcr.io/aquasecurity/trivy-db:2`.
A Day-0 host without internet can receive both artifacts with
`kiti image import`. A database that is not pinned by digest is an error
(`registry.trivy-db`).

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
| `cluster.version-unsupported` | error | the provider has no pinned release for `version` (`kit validate`) |
| `cluster.control-plane` | error | ≥1 control-plane node for node-based providers |
| `cluster.quorum` | warning | even number of control planes |
| `nodes.ignored` | warning | nodes given to `kind` |
| `kind.control-planes` | error | ≥1 |
| `kubeadm.endpoint` | error | endpoint required for HA |
| `capi.endpoint` | error | VIP must not be a node address |
| `metal3.bmc`, `metal3.mac` | error | every node needs BMC and MAC |
| `os.bmc.protocol`, `metal3.bmc.protocol` | error | `irmc` is refused: the bundled Ironic has no iRMC driver (use `redfish`) |
| `image.checksum` | error | `sha256:<64 hex>` |
| `os.mac` | error | MAC required for OS provisioning |
| `range.family`, `range.order` | error | DHCP ranges |
| `cidr` | error | pod/service CIDRs |
| `cidr.overlap` | error, warning | the pod and service networks are the same (error) or share addresses (warning) |
| `service.duplicate` | error | service selected twice |
| `sriov.num-vfs`, `sriov.selector`, `sriov.resource` | error | SR-IOV policies and networks |
| `host.ntp` | warning | multi-node cluster without NTP |
| `host.ntp.server` | error | each NTP server is an IP address or a host name |
| `secret.inline` | warning | inline secret value |
| `bmc.insecure` | warning | BMC TLS verification disabled |
| `rke2.version`, `rke2.roles`, `rke2.config-reserved`, `kubeadm.token`, `kubeadm.etcd`, `kubeadm.reserved`, `kubeadm.preflight` | error | provider settings: pinned version, roles, keys kiti owns, token format, etcd topology, preflight names |
| `capi.version`, `capi.control-planes`, `capi.roles`, `capi.os` | error | Cluster API: pinned RKE2 version, odd number of control planes, roles, no `spec.os` with `capi` |
| `metal3.address-range`, `metal3.network`, `metal3.duplicate-mac`, `metal3.root-device` | error | Metal3: node addresses in the network and outside the DHCP range, unique MACs, root device path |
| `os.bmc.manual` | warning | a PXE node without `bmc` is powered on and off by hand |
| `os.node-images` | error | `spec.os.nodeImages` names an unknown node |
| `ironic.ports` | error / warning | error: an Ironic port is 0, or both are equal; warning: one equals the registry port |
| `capi.login` | warning | a Cluster API node without `ssh.user` and `ssh.key` gets no login |
| `plugin.sha256`, `plugin.namespace` | error | cluster plugin: a SHA-256 pin and a valid namespace |
| `pki.algorithm` | warning | `algorithm` is ignored with your own `ca` |
| `registry.trivy` | warning | `trivy` needs `backend: harbor` |
| `registry.trivy-db` | error | `trivyDb`/`trivyJavaDb` must be pinned by digest |
| `os.ssh`, `os.ssh.key`, `os.ssh.user`, `os.bmc.address`, `os.address`, `os.address.range`, `os.network.prefix`, `os.network.range` | error | PXE: SSH access, BMC address per protocol, static address in the network and outside the DHCP range |
| `os.ssh.host-key` | error | PXE nodes must not pin `ssh.hostKey`: kiti generates and pins it |
| `kind.label` | error | `ingress-ready` is set by kiti |
| `kind.mount` | error | `extraMounts` paths absolute without `..`; not over `/etc/containerd/certs.d` |
| `kind.patch` | error | kubeadm patches: a YAML mapping with `kind`, no `KubeletConfiguration`, no `ClusterConfiguration.networking`; containerd patches: no registry configuration |
| `os.package-mirror.snapshot`, `os.package-mirror.package` | error | `packageMirror`: a `YYYYMMDDTHHMMSSZ` snapshot, package names (`name` or `name=version`) |
| `os.package-mirror.unused`, `os.package-mirror.user-data` | warning | `packageMirror` without `packages`; `userData.apt` is merged over kiti's apt sources |
| `os.root-device`, `os.kernel-args`, `os.packages`, `os.user-data` | error | PXE customisation: device path, argument and package syntax, `userData` must not set keys kiti owns |
| `node.labels` | error | node labels must not override kiti's own labels |
| `ssh.jump` | error | jump host: one hop, a known node or a complete address |
| `ssh.jump.host-key` | warning | the jump host's key is not pinned (it must then be in `known_hosts`) |
| `bmc.ca` | warning | `bmc.caFile` with Cluster API serves `kiti doctor` only |
| `pki.registry` | warning | the imported registry certificate does not name the Day-0 address |
| `pki.issuer` | error / warning | error: `issuer` without `ca`, or it does not chain to the CA; warning: cert-manager selected with a path-length-0 CA and no `issuer`, or `issuer` set without cert-manager |
| `host.proxy.url`, `host.proxy.login` | error | proxy URLs are http(s) with a host and no login; a password needs a username |
| `registry.upstream.host`, `registry.upstream.duplicate` | error | source-registry logins: a host name, once each |
| `service.unknown`, `service.version`, `service.provider`, `service.catalog`, `service.resolve` | error | selections resolve against the catalogs: known service and version, offered on this provider |
| `service.dependency`, `service.cycle`, `service.extension` | error | dependencies exist and have no cycle; services an extension needs are not disabled |
| `service.tls-cert-manager`, `service.tls-name`, `service.tls-duplicate`, `service.tls-san`, `service.tls-dns`, `service.tls-duration` | error | `tls:` needs cert-manager, valid unique Secret names, at least one valid SAN, a duration of at least 1h |
| `service.values-secret` | error | a `kitiSecret` placeholder must be the only key of its map |
| `cpu-manager.reserved`, `cpu-manager.cpus`, `cpu-manager.reserved-resource`, `cpu-manager.policy-options` | error | static policy needs reserved CPUs; CPU lists, resource quantities and option values are well formed |
| `cpu-manager.policy-option` | warning | an unknown static-policy option |
| `gpu.empty` | warning | `gpu` with no vendor set |
| `gpu.shared-dev-num` | error | at least 1 |
| `sriov.policies`, `sriov.name`, `sriov.duplicate`, `sriov.resource-name`, `sriov.num-vfs`, `sriov.selector`, `sriov.resource`, `sriov.vlan`, `sriov.ipam` | error | SR-IOV: at least one policy, DNS-1123 names, unique, resource names `[A-Za-z0-9_]`, VFs > 0, a NIC selector, networks name a policy's resource, VLAN 0–4094, a well-formed IPAM |
