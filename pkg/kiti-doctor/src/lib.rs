// SPDX-License-Identifier: Apache-2.0
//! Read-only diagnostics of a kit and its Day-0 host.
//!
//! - [`run`] (`kiti doctor`): is everything ready *before* anything runs?
//!   Host (container runtime, disk, memory), kit (loads, validates, catalogs
//!   pinned), workspace and PKI expiry, registry port and probe, and per node
//!   TCP, SSH with the pinned or known host key, sudo, architecture and
//!   clock skew; for bare metal the provisioning interface, DHCP range and
//!   each BMC. Every check has a stable [`ids`] entry and a
//!   [`CheckStatus`]; independent checks run concurrently with deadlines.
//! - [`status`] (`kiti status`): what exists right now: Day-0 registry and
//!   certificates, provisioned nodes, the cluster and its nodes, Cluster API
//!   hosts and Machines, deployed service sets against the kit's selection,
//!   and the last workflow runs.
//!
//! Neither starts, writes, generates or trusts anything: unknown SSH host
//! keys are failures, never recorded.

mod check;
mod doctor;
mod status;

pub use check::{
    CERT_WARN_DAYS, Check, CheckStatus, DISK_FAIL_BELOW, DISK_WARN_BELOW, DoctorReport,
    MEMORY_FAIL_BELOW, MEMORY_WARN_BELOW, MEMORY_WARN_BELOW_LOCAL_CLUSTER, SKEW_FAIL, SKEW_WARN,
    Summary, bytes, ids,
};
pub use doctor::run;
pub use status::{
    CapiStatus, CertificateStatus, ClusterStatus, Day0Status, NodeStatus, OsNodeStatus, OsStatus,
    RegistryStatus, ServicesStatus, SetKind, SetStatus, StatusReport, WorkflowStatus,
    WorkflowStepStatus, status,
};
