// SPDX-License-Identifier: Apache-2.0
//! Byte-for-byte comparison with `helm template` (Helm 3.19.0) output.
//!
//! Goldens in `tests/golden/` were produced by the `helm` binary with the
//! arguments noted on each case; regenerate them the same way when charts
//! change.

use std::path::{Path, PathBuf};

use kiti_helm::{Chart, ReleaseOptions, render};
use serde_json::json;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// Mask output of random functions (`randAlphaNum` and friends) matched by
/// `random`, in both outputs.
fn mask(s: &str, random: &[&str]) -> String {
    random.iter().fold(s.to_string(), |acc, re| {
        regex::Regex::new(re)
            .expect("regex")
            .replace_all(&acc, "<random>")
            .into_owned()
    })
}

fn check(case: &str, chart: &str, opts: &ReleaseOptions) {
    check_masked(case, chart, opts, &[]);
}

fn check_masked(case: &str, chart: &str, opts: &ReleaseOptions, random: &[&str]) {
    let chart = Chart::load(dir().join("charts").join(chart)).expect("load chart");
    let out =
        render(&chart, opts).unwrap_or_else(|e| panic!("{case}: {:?}", miette::Report::new(e)));
    let got = mask(&out.to_template_output(), random);
    let want = mask(
        &std::fs::read_to_string(dir().join("golden").join(format!("{case}.yaml")))
            .expect("golden"),
        random,
    );
    if got != want {
        let scratch = std::env::var_os("KITI_HELM_GOLDEN_OUT");
        if let Some(d) = scratch {
            std::fs::write(Path::new(&d).join(format!("{case}.yaml")), &got).expect("write");
        }
        let line = got
            .lines()
            .zip(want.lines())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| got.lines().count().min(want.lines().count()));
        let ctx = |s: &str| {
            s.lines()
                .skip(line.saturating_sub(3))
                .take(7)
                .collect::<Vec<_>>()
                .join("\n")
        };
        panic!(
            "{case}: output differs from helm at line {}\n--- kiti\n{}\n--- helm\n{}",
            line + 1,
            ctx(&got),
            ctx(&want)
        );
    }
}

fn opts(name: &str, ns: &str) -> ReleaseOptions {
    ReleaseOptions::new(name, ns)
}

/// `helm template rel simple --namespace testns`
#[test]
fn simple() {
    check("simple", "simple", &opts("rel", "testns"));
}

/// `helm template other simple --namespace prod --include-crds
/// --kube-version 1.29.3 --api-versions foo/v1 --set replicaCount=5
/// --set image.tag=v9 --set nameOverride=renamed`
#[test]
fn simple_options() {
    let mut o = opts("other", "prod");
    o.include_crds = true;
    o.kube_version = Some("1.29.3".into());
    o.api_versions = vec!["foo/v1".into()];
    o.values = json!({"replicaCount": 5, "image": {"tag": "v9"}, "nameOverride": "renamed"});
    check("simple-options", "simple", &o);
}

/// `helm template rel umbrella --namespace ns`
#[test]
fn umbrella() {
    check("umbrella", "umbrella", &opts("rel", "ns"));
}

/// `helm template rel umbrella --namespace ns --set web.enabled=false
/// --set tags.extra=true --set backend.port=null`
#[test]
fn umbrella_options() {
    let mut o = opts("rel", "ns");
    o.values =
        json!({"web": {"enabled": false}, "tags": {"extra": true}, "backend": {"port": null}});
    check("umbrella-options", "umbrella", &o);
}

/// podinfo names its test pods with `randAlphaNum 5 | lower`.
const PODINFO_RANDOM: &[&str] = &[r"-test-[a-z0-9]{5}\b"];

/// `helm template podinfo podinfo-7.1.0.tgz --namespace apps`
#[test]
fn podinfo() {
    check_masked(
        "podinfo",
        "podinfo-7.1.0.tgz",
        &opts("podinfo", "apps"),
        PODINFO_RANDOM,
    );
}

/// `helm template podinfo podinfo-7.1.0.tgz --namespace apps
/// --set ingress.enabled=true --set hpa.enabled=true --set redis.enabled=true
/// --set serviceMonitor.enabled=true --set certificate.create=true`
#[test]
fn podinfo_options() {
    let mut o = opts("podinfo", "apps");
    o.values = json!({
        "ingress": {"enabled": true},
        "hpa": {"enabled": true},
        "redis": {"enabled": true},
        "serviceMonitor": {"enabled": true},
        "certificate": {"create": true},
    });
    check_masked("podinfo-options", "podinfo-7.1.0.tgz", &o, PODINFO_RANDOM);
}

/// `helm template ingress ingress-nginx-4.15.1.tgz --namespace ingress`
#[test]
fn ingress_nginx() {
    check(
        "ingress-nginx",
        "ingress-nginx-4.15.1.tgz",
        &opts("ingress", "ingress"),
    );
}

/// `helm template cm cert-manager-v1.22.0.tgz --namespace cert-manager`
#[test]
fn cert_manager() {
    check(
        "cert-manager",
        "cert-manager-v1.22.0.tgz",
        &opts("cm", "cert-manager"),
    );
}

/// `helm template cm cert-manager-v1.22.0.tgz --namespace cert-manager
/// --set crds.enabled=true --set prometheus.servicemonitor.enabled=true`
#[test]
fn cert_manager_options() {
    let mut o = opts("cm", "cert-manager");
    o.values =
        json!({"crds": {"enabled": true}, "prometheus": {"servicemonitor": {"enabled": true}}});
    check("cert-manager-options", "cert-manager-v1.22.0.tgz", &o);
}

/// Random and time-based functions are only checked for shape.
const FUNCS_RANDOM: &[&str] = &[r"(?m)^  misc: .*$", r"(?m)^  crypto: .*$"];

/// `helm template rel funcs --namespace fn`
#[test]
fn funcs() {
    check_masked("funcs", "funcs", &opts("rel", "fn"), FUNCS_RANDOM);
}

/// `helm template ingress ingress-nginx-4.15.1.tgz --namespace ingress
/// --set controller.kind=Both --set controller.metrics.enabled=true
/// --set controller.metrics.serviceMonitor.enabled=true
/// --set defaultBackend.enabled=true --set controller.autoscaling.enabled=true
/// --set controller.admissionWebhooks.certManager.enabled=true
/// --set tcp.8080=default/svc:8080
/// --set controller.config.use-forwarded-headers=true`
#[test]
fn ingress_nginx_options() {
    let mut o = opts("ingress", "ingress");
    o.values = json!({
        "controller": {
            "kind": "Both",
            "metrics": {"enabled": true, "serviceMonitor": {"enabled": true}},
            "autoscaling": {"enabled": true},
            "admissionWebhooks": {"certManager": {"enabled": true}},
            "config": {"use-forwarded-headers": true},
        },
        "defaultBackend": {"enabled": true},
        "tcp": {"8080": "default/svc:8080"},
    });
    check("ingress-nginx-options", "ingress-nginx-4.15.1.tgz", &o);
}

#[test]
fn funcs_random_shapes() {
    let chart = Chart::load(dir().join("charts/funcs")).expect("load chart");
    let out = render(&chart, &opts("rel", "fn"))
        .expect("render")
        .to_template_output();
    let want = std::fs::read_to_string(dir().join("golden/funcs.yaml")).expect("golden");
    let line = |s: &str, p: &str| {
        s.lines()
            .find(|l| l.trim_start().starts_with(p))
            .map(str::to_string)
    };
    // derivePassword and the hash are deterministic; uuid/rand only by length.
    assert_eq!(line(&out, "misc:"), line(&want, "misc:"));
    assert_eq!(line(&out, "crypto:"), line(&want, "crypto:"));
}
