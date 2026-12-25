# Tutorial: a sample app

`examples/apps/` holds a catalog of two small apps, both answering HTTP with
the request they got:

- `hello`: plain manifests in `hello.yaml.j2`, a kiti template that names the
  app after the kit (`{{ kit.metadata.name }}`);
- `hello-helm`: a Helm chart in `charts/hello-helm`, with its image set by the
  catalog entry and pinned by digest.

`kit.yaml` builds a one-node KIND cluster with ingress-nginx on port 8080 and
selects both apps from `catalogs: [catalog.yaml]`:

```sh
cd examples/apps
kiti init -k kit.yaml
kiti cluster build -k kit.yaml
kiti service build -k kit.yaml     # pins and mirrors every image
kiti service deploy -k kit.yaml
curl -H 'Host: hello.localtest.me' http://127.0.0.1:8080/        # Name: sample-apps-hello
curl -H 'Host: hello-helm.localtest.me' http://127.0.0.1:8080/   # Name: hello from Helm
kiti service remove -k kit.yaml hello
kiti cluster remove -k kit.yaml && kiti deinit -k kit.yaml --purge
```

To make your own catalog, copy the directory. A service is a `chart` (local
`path`, `url` plus `digest`, or `oci` with a digest) or `manifests`, with images
pinned by digest (see [Catalogs](services.md#catalogs)). Override chart values
per kit with `values:` (here `name`), and use kit context in `.j2` values files
and manifests (see [Selecting services](services.md#selecting-services)).
