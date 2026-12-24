#!/usr/bin/env bash
# End-to-end on KIND: Day-0 host, cluster, services with a kiti-ca
# certificate, status, then teardown. Used by CI; runs locally as well:
#   tests/e2e/kind.sh [path/to/kiti]
set -euo pipefail

kiti=$(realpath "${1:-target/debug/kiti}")
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'cd "$work" && "$kiti" cluster remove -k kit.yaml >/dev/null 2>&1 || true;
      "$kiti" deinit -k kit.yaml --purge --force >/dev/null 2>&1 || true;
      rm -rf "$work"' EXIT

cat > "$work/kit.yaml" <<KIT
apiVersion: kiti.dev/v1alpha1
kind: Kit
metadata:
  name: e2e-kind
spec:
  registry:
    port: 9555
  cluster:
    provider: kind
    controlPlanes: 1
    workers: 0
  services:
    selected:
      - name: cert-manager
      - name: metrics-server
        values:
          args: [--kubelet-insecure-tls]
        tls:
          - secretName: e2e-tls
            dnsNames: [metrics.e2e.local]
KIT

cd "$work"
step() { echo "::group::$*"; "$kiti" "$@"; echo "::endgroup::"; }
step kit validate --strict kit.yaml
step init -k kit.yaml
step doctor -k kit.yaml
step cluster build -k kit.yaml
step service build -k kit.yaml
step service deploy -k kit.yaml
step status -k kit.yaml

# Every selected service (and kiti-ca) deployed and ready. `service deploy`
# only applies a service once its `tls:` certificates are Ready.
"$kiti" -o json status -k kit.yaml > status.json
python3 - status.json <<'PY'
import json, sys
st = json.load(open(sys.argv[1]))
sets = {s["name"]: s for s in st["services"]["sets"]}
for name in ("svc-cert-manager", "svc-metrics-server", "ext-kiti-ca"):
    assert name in sets and sets[name]["ready"], (name, sets.get(name))
assert not st["services"]["missing"], st["services"]["missing"]
assert all(n["ready"] for n in st["cluster"]["nodes"]), st["cluster"]["nodes"]
print("status: services and nodes ready")
PY

# A second deploy changes nothing.
"$kiti" -o json service deploy -k kit.yaml > second.json

step cluster remove -k kit.yaml
step deinit -k kit.yaml --purge
echo "e2e: ok (${root##*/})"
