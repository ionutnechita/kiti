# Security operations

What an operator needs to know to run kiti safely: what is listening, where
the keys are, and how to rotate them. The design rules behind it are in
[Security](security.md).

## Network exposure

kiti opens these on the Day-0 host. Allow them from the nodes, and nothing
more:

| Port | Protocol | Service | When |
|---|---|---|---|
| `spec.registry.port` (9000) | HTTPS | local registry (zot, or Harbor on 8443) | after `kiti init` |
| 6385 (`ironicApiPort`) | HTTPS | Ironic API and OS images | `os: pxe`, `cluster: capi` |
| 6180 (`ironicHttpPort`) | **HTTP** | iPXE scripts, deploy kernel and ramdisk | `os: pxe`, `cluster: capi` |
| 67, 69 | UDP | DHCP and TFTP, on the provisioning interface only | `os: pxe`, `cluster: capi` |
| `portMappings` | TCP | KIND node ports, on loopback unless the kit says otherwise | `cluster: kind` |

Every TCP service except the iPXE server (6180) uses TLS with a certificate from the
workspace CA. The
registry refuses anonymous access. DHCP and TFTP are unauthenticated by
nature: keep the provisioning network isolated.

## Where the secrets are

Everything lives in the workspace's `.kiti/` directory (mode 0700). Secret
files are mode 0600:

| Path | Holds |
|---|---|
| `.kiti/pki/ca/` | the workspace CA key and certificate (the root key never leaves this host) |
| `.kiti/pki/<name>/` | leaf certificates and keys: `registry`, `http`, `ironic`, `harbor`; `cluster-issuer` is the intermediate behind the `kiti-ca` ClusterIssuer |
| `.kiti/secrets/` | generated credentials: registry and Harbor database passwords, RKE2 and kubeadm tokens, the kubeadm certificate key |
| `.kiti/run/*/kubeconfig` | cluster-admin kubeconfigs |

Credentials you supply (registry, BMC, SSH, proxy logins, `kitiSecret` values)
are references (`{env: …}` or `{file: …}`) read when used. kiti does not
copy them into the workspace, and does not log them. Where a value must reach
a cluster (registry login, proxy settings, service values) it is written as a
Kubernetes Secret.

Back up `.kiti/pki/` and `.kiti/secrets/` like any root credential: without
them the clusters cannot be extended or rebuilt with the same trust. `kiti
deinit --purge` deletes them.

## Certificate lifetimes and rotation

| Certificate | Valid for | Renewed by |
|---|---|---|
| workspace CA | 10 years | `kiti pki rotate --ca` |
| leaf certificates (registry, Ironic, …) | 1 year | `kiti pki rotate` |
| cluster issuer intermediate | 2 years | `kiti service deploy`, in its last 30 days |
| service certificates (`tls:`) | 90 days by default | cert-manager, automatically |

`kiti doctor` warns 30 days before a workspace certificate expires
(`pki.cert`). The procedure for replacing them is in
[Operations](operations.md#certificates-kiti-pki).

## Host keys and BMCs

kiti never connects to a node whose SSH host key it cannot verify. Pin it
as `ssh.hostKey`, or keep it in `known_hosts`. Nodes kiti installs itself
(`os: pxe`) get a generated host key that kiti pins. BMC connections verify
TLS. Set `bmc.caFile` for a BMC with a private CA rather than disabling
verification.

## Supply chain

Every download, chart and image is pinned by digest and checked before use;
a mismatch stops the run (`kiti::artifact::digest_mismatch`). Release
binaries come with `SHA256SUMS`, an SBOM and a build provenance attestation:
verify a download with `sha256sum -c --ignore-missing SHA256SUMS` and
`gh attestation verify kiti-*.tar.gz --repo ionutnechita/kiti`.
