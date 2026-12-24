# Glossary

**Apply set.** The objects kiti applied for one service or extension
(`svc-<name>`, `ext-<name>`), tracked so that objects that are gone in a new
version are pruned.

**BMC.** Baseboard management controller: the out-of-band controller (Redfish,
IPMI) kiti uses to power and network-boot bare-metal machines.

**Catalog.** A file of services kiti can install (`kind: ServiceCatalog`), each
pinned by digest. kiti ships a built-in one.

**Day-0 host.** The machine kiti runs on. It holds the workspace, the CA and the
local registry, and drives every install.

**Extension.** An optional node feature (`spec.extensions`): SR-IOV, GPU, Node
Feature Discovery, CPU manager. Extensions may bring services with them.

**Finding.** A validation or doctor result with a stable code (for example
`metal3.bmc` or `node.ssh`).

**Kit.** The declarative file describing a site (`kind: Kit`): host, registry,
nodes, OS, cluster, services and extensions.

**Layer.** A kit imported by another kit (`imports:`) and merged into it.

**Management cluster.** The local KIND cluster that runs the Cluster API
controllers for a `capi` kit.

**Mirror.** The copy of an upstream image or chart in the Day-0 registry,
under `<registry>/<source-host>/<repo>`, with the same digest.

**Plugin.** A unit of work a workflow step runs: built in, or an external
executable pinned by SHA-256.

**Provider.** What builds the cluster (`kind`, `rke2`, `kubeadm`, `capi`) or
installs the OS (`pxe`).

**SecretRef.** A reference to a secret (`{env: NAME}`, `{file: path}`), resolved
only when it is used and never logged.

**Workflow.** A graph of plugin steps (`kind: Workflow`), run in parallel where
possible and resumable.

**Workspace.** The `.kiti/` directory next to the kit: state, PKI, secrets,
cache and run files.
