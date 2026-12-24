# kiti

kiti (kit integrator) builds edge Kubernetes sites from a single
declarative file, the **kit**. A kit names the Day-0 host kiti runs on, the
machines that become nodes, the cluster provider, the services to install and
optional node features. kiti then:

- prepares the Day-0 host: a workspace, a private CA and a local TLS registry
  that mirrors every image and artifact the site needs, so nodes never reach
  the internet;
- installs the operating system on bare-metal machines through their BMCs;
- builds the cluster: KIND for development, RKE2 or kubeadm over SSH, or
  Cluster API + Metal3 on bare metal;
- deploys services from Helm charts rendered natively, pinned by digest;
- runs workflows that chain all of the above, resumable and parallel where
  possible.

Every download is verified by a pinned digest, SSH host keys are always
verified and secrets are resolved only when they are used.

Start with [Getting started](getting-started.md); the kit format is described
in [Kit configuration](configuration.md).
