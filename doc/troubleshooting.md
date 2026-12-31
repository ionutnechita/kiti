# Troubleshooting

Start with the two read-only commands:

- `kiti doctor -k kit.yaml` checks the Day-0 host, the kit and every node it
  can reach, and prints a hint under each warning and failure.
- `kiti status -k kit.yaml` shows what exists now: workspace, registry,
  cluster nodes and deployed services.

Every error has a code (`kiti::<area>::<name>`) and usually a `help:` line.
[Error codes](errors.md) lists them all; `kiti kit validate` findings are in
[Validation codes](configuration.md#validation-codes). Add `-v` (or `-vv`) for
more log detail and `--log-file PATH` to keep it. Secrets never appear in
logs, so a log can be attached to a bug report.

## Day-0 host

| Symptom | Code or check | What to do |
|---|---|---|
| no container runtime | `kiti::container::no_runtime`, `host.runtime` | start Docker or Podman, or point `DOCKER_HOST` at it; for rootless Podman `systemctl --user start podman.socket` |
| registry port already in use | `registry.port` | another process holds `spec.registry.port`: stop it or pick another port |
| DHCP, TFTP or Ironic ports in use | `host.ports` | stop the other DHCP/TFTP server on the provisioning interface |
| not enough disk | `host.disk` | every image and chart is mirrored into the workspace; free space or move the workspace |
| a download fails behind a proxy | `kiti::artifact::transport` | set `spec.host.proxy`; with a TLS-inspecting proxy, add its CA to the system trust store |
| `digest mismatch` | `kiti::artifact::digest_mismatch` | the file changed upstream or in transit and was not used; retry, and if it persists report it: never edit the pinned digest by hand |

## Nodes over SSH

| Symptom | Code or check | What to do |
|---|---|---|
| unknown host key | `kiti::ssh::host_key_unknown`, `node.ssh` | read the node's fingerprint out of band (console, cloud metadata) and pin it as `ssh.hostKey`, or add it to `known_hosts` |
| host key mismatch | `kiti::ssh::host_key_mismatch` | the node was reinstalled, or something is in the way. Check before you update the pin |
| sudo asks for a password | `node.sudo` | give the SSH user passwordless sudo |
| jump host unreachable | `kiti::ssh::jump`, `node.jump` | the jump host must accept TCP on its SSH port and have its own pinned key |
| kubeadm preflight fails on swap | `node.swap` | set `disableSwap: true`, or turn swap off on the node |
| clock skew | `node.time` | configure `spec.host.ntp`; certificates fail with a skew of a minute or more |

## Bare metal

| Symptom | Code or check | What to do |
|---|---|---|
| BMC refuses the login or TLS | `kiti::os::bmc`, `node.bmc` | check the credentials; for a BMC with its own CA set `bmc.caFile` |
| a node never PXE-boots | `kiti::ironic::timeout` | check the BMC boot order and that nothing else answers DHCP on the provisioning network; the Ironic log is in `docker logs` of the `kiti-ironic-…` container (`docker ps --filter name=kiti-ironic`) |
| provisioning fails on the image | `kiti::ironic::checksum` | the OS image does not match its pinned digest |
| Ironic has to restart but may still need nodes | `kiti::ironic::in_use` | see [Restarting Ironic](os.md#restarting-ironic) |
| kernel arguments not applied | `kiti::os::kernel_args` | the image needs `grubby` or `update-grub`; see [OS provisioning](os.md) |

## Services

| Symptom | Code | What to do |
|---|---|---|
| a selection does not resolve | `service.unknown`, `service.version` | list what the catalogs offer: `kiti service list -k kit.yaml` |
| deploy waits and times out | `kiti::kube::wait_timeout` | the message names the object that is not ready; `kiti status` shows the set; check its pods' events |
| certificate not issued | `kiti::service::tls` | cert-manager must be Ready; a CA with path length 0 needs `spec.host.pki.issuer`, and a workspace CA from an older kiti needs `kiti pki rotate --ca` (`kiti::pki::ca_path_len`) |
| a value references a missing secret | `kiti::service::values_secret` | the `kitiSecret` reference is resolved only at deploy time: set the variable or file it names |
