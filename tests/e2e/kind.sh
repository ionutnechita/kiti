#!/usr/bin/env bash
# End-to-end on KIND: Day-0 host, cluster, services with a kiti-ca
# certificate, status, removal of a service, then teardown. Used by CI;
# runs locally as well:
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
# Every step also logs to a file: it must stay free of terminal colours.
export KITI_LOG_FILE="$work/kiti.log" KITI_LOG=info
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

# A second deploy creates, configures and prunes nothing. Deselecting
# metrics-server removes it and its certificate's Secret (owned by the
# Certificate), though its namespace (kube-system) stays; deploying again
# changes nothing.
"$kiti" -o json service deploy -k kit.yaml > second.json
sed -i '/- name: metrics-server/,$d' kit.yaml
"$kiti" -o json service deploy -k kit.yaml > third.json
"$kiti" -o json service deploy -k kit.yaml > fourth.json
python3 - "$("$kiti" cluster kubeconfig -k kit.yaml)" <<'PY'
import base64, json, re, ssl, sys, tempfile, urllib.error, urllib.request
keys = ("created", "configured", "pruned")
for f in ("second.json", "fourth.json"):
    r = json.load(open(f))
    assert not r["removed"] and not any(d[k] for d in r["deployed"] for k in keys), (f, r)
assert json.load(open("third.json"))["removed"] == ["metrics-server"]
kc, tmp = open(sys.argv[1]).read(), tempfile.mkdtemp(dir=".")
def get(key):
    return re.search(rf"{key}: (\S+)", kc).group(1)
def file(key):
    open(f"{tmp}/{key}", "wb").write(base64.b64decode(get(key)))
    return f"{tmp}/{key}"
ctx = ssl.create_default_context(cafile=file("certificate-authority-data"))
ctx.load_cert_chain(file("client-certificate-data"), file("client-key-data"))
try:
    urllib.request.urlopen(f"{get('server')}/api/v1/namespaces/kube-system/secrets/e2e-tls", context=ctx)
    sys.exit("Secret e2e-tls is still there")
except urllib.error.HTTPError as e:
    assert e.code == 404, e
print("deploy: idempotent; removal took the certificate's Secret")
PY

# A chart's `crds/` and what was made from them survive the service, which
# adopts them when it comes back. An object that cannot be changed is replaced
# when the service changes, if it is named after `.Release.Revision`.
mkdir -p widgets/crds widgets/templates
printf 'apiVersion: v2\nname: widgets\nversion: 0.1.0\n' > widgets/Chart.yaml
cat > widgets/crds/widgets.yaml <<'CRD'
apiVersion: apiextensions.k8s.io/v1
kind: CustomResourceDefinition
metadata: {name: widgets.e2e.local}
spec:
  group: e2e.local
  scope: Namespaced
  names: {kind: Widget, plural: widgets}
  versions:
    - name: v1
      served: true
      storage: true
      schema: {openAPIV3Schema: {type: object}}
CRD
cat > widgets/templates/fixed.yaml <<'CM'
apiVersion: v1
kind: ConfigMap
metadata: {name: "fixed-{{ .Release.Revision }}"}
immutable: true
data: {size: "{{ .Values.size }}"}
CM
cat > catalog.yaml <<'CATALOG'
apiVersion: kiti.dev/v1alpha1
kind: ServiceCatalog
metadata: {name: e2e}
spec:
  services:
    - {name: widgets, version: 0.1.0, namespace: widgets, chart: {path: widgets}}
CATALOG
cp kit.yaml without.yaml
with() { { cat without.yaml; printf '      - name: widgets\n        values: {size: "%s"}\n    catalogs: [catalog.yaml]\n' "$1"; } > kit.yaml; }
kubectl() { docker exec -i e2e-kind-control-plane kubectl --kubeconfig /etc/kubernetes/admin.conf "$@"; }
fixed() { kubectl -n widgets get cm -o name | grep fixed | xargs; }
with 1
step service deploy -k kit.yaml
step service deploy -k kit.yaml
test "$(fixed)" = configmap/fixed-1
with 2
step service deploy -k kit.yaml
test "$(fixed)" = configmap/fixed-2
printf 'apiVersion: e2e.local/v1\nkind: Widget\nmetadata: {name: mine}\n' | kubectl apply -f -
step service remove -k kit.yaml widgets
kubectl get widget mine
test -z "$(kubectl get ns widgets --ignore-not-found)"
with 2
step service deploy -k kit.yaml
kubectl get widget mine
"$kiti" -o json service deploy -k kit.yaml > again.json
python3 - <<'PY'
import json
for d in json.load(open("again.json"))["deployed"]:
    assert not (d["created"] or d["configured"] or d["pruned"]), d
print("crds/ kept and adopted again; revisions count changes")
PY

step cluster remove -k kit.yaml
step deinit -k kit.yaml --purge
test -s "$KITI_LOG_FILE"
if grep -q $'\x1b\[' "$KITI_LOG_FILE"; then
  echo "log file contains ANSI escapes" >&2
  exit 1
fi
echo "e2e: ok (${root##*/})"
