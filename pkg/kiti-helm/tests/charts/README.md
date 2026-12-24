# Test charts

| Chart | Origin | License |
|---|---|---|
| `simple/` | written for these tests | Apache-2.0 |
| `umbrella/` (with `charts/common-0.2.0.tgz`) | written for these tests | Apache-2.0 |
| `funcs/` | written for these tests | Apache-2.0 |
| `podinfo-7.1.0.tgz` | <https://github.com/stefanprodan/podinfo> | Apache-2.0 |
| `ingress-nginx-4.15.1.tgz` | <https://github.com/kubernetes/ingress-nginx> | Apache-2.0 |
| `cert-manager-v1.22.0.tgz` | <https://github.com/cert-manager/cert-manager> | Apache-2.0 |

Upstream archives are vendored unmodified as published in their chart
repositories. `../golden/` holds the output of `helm template` (Helm v3.19.0,
`TZ=UTC`) for the cases listed in `../golden.rs`; the `helm` binary is only
used to produce these files and is not part of the repository.
