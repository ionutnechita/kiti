// SPDX-License-Identifier: Apache-2.0
//! Error messages match `helm template` (Helm 3.19.0).

use std::fmt::Write as _;

use kiti_helm::{Chart, Error, File, ReleaseOptions, render};

fn chart(template: &str) -> Chart {
    let f = |name: &str, data: &str| File {
        name: name.into(),
        data: data.as_bytes().to_vec(),
    };
    Chart::from_files(vec![
        f("Chart.yaml", "apiVersion: v2\nname: errs\nversion: 0.1.0\n"),
        f("values.yaml", "a: {b: 1}\ns: \"\"\n"),
        f("templates/t.yaml", &format!("{template}\n")),
    ])
    .expect("chart")
}

fn err(template: &str) -> String {
    render(&chart(template), &ReleaseOptions::new("r", "default"))
        .expect_err("render should fail")
        .to_string()
}

#[test]
fn required_and_fail() {
    assert_eq!(
        err(r#"x: {{ required "value s is required" .Values.s }}"#),
        "execution error at (errs/templates/t.yaml:1:6): value s is required"
    );
    assert_eq!(
        err(r#"x: {{ fail "custom failure" }}"#),
        "execution error at (errs/templates/t.yaml:1:6): custom failure"
    );
    assert_eq!(
        err(r#"x: {{ tpl "{{ fail \"in tpl\" }}" . }}"#),
        "execution error at (errs/templates/t.yaml:1:6): in tpl"
    );
    assert_eq!(
        err(
            r#"x: {{ include "inc" . }}{{ define "inc" }}{{ required "inner req" .Values.zz }}{{ end }}"#
        ),
        "execution error at (errs/templates/t.yaml:1:6): inner req"
    );
    assert!(matches!(
        render(&chart(r#"{{ fail "x" }}"#), &ReleaseOptions::default()),
        Err(Error::Fail { .. })
    ));
}

#[test]
fn execution_errors() {
    assert_eq!(
        err("x: {{ .Values.missing.deep }}"),
        r#"template: errs/templates/t.yaml:1:13: executing "errs/templates/t.yaml" at <.Values.missing.deep>: nil pointer evaluating interface {}.deep"#
    );
    assert_eq!(
        err(r#"x: {{ include "nope" . }}"#),
        r#"template: errs/templates/t.yaml:1:6: executing "errs/templates/t.yaml" at <include "nope" .>: error calling include: template: no template "nope" associated with template "gotpl""#
    );
    assert_eq!(
        err("x: {{ .Values.a.b.c }}"),
        r#"template: errs/templates/t.yaml:1:13: executing "errs/templates/t.yaml" at <.Values.a.b.c>: can't evaluate field c in type interface {}"#
    );
    assert_eq!(
        err(r#"x: {{ tpl "{{ .Values.q.w }}" . }}"#),
        r#"template: errs/templates/t.yaml:1:6: executing "errs/templates/t.yaml" at <tpl "{{ .Values.q.w }}" .>: error calling tpl: error during tpl function execution for "{{ .Values.q.w }}": template: gotpl:1:10: executing "gotpl" at <.Values.q.w>: nil pointer evaluating interface {}.w"#
    );
    assert_eq!(
        err("x: {{ toYaml }}"),
        r#"template: errs/templates/t.yaml:1:6: executing "errs/templates/t.yaml" at <toYaml>: wrong number of args for toYaml: want 1 got 0"#
    );
    assert_eq!(
        err(r#"x: {{ index .Values.a "b" "c" }}"#),
        r#"template: errs/templates/t.yaml:1:6: executing "errs/templates/t.yaml" at <index .Values.a "b" "c">: error calling index: can't index item of type float64"#
    );
}

/// Each of these used to end the process with a stack overflow.
#[test]
fn hostile_nesting_is_an_error() {
    let (open, close) = ("{{if true}}".repeat(190), "{{end}}".repeat(190));
    let cyclic = r#"{{$x := dict}}{{$_ := set $x "a" $x}}{{$_ := set $x "b" $x}}"#;
    let recursive =
        |body: &str| format!(r#"{{{{define "r"}}}}{body}{{{{end}}}}{{{{template "r" .}}}}"#);
    let parens = format!(
        "{{{{{}include \"r\" .{}}}}}",
        "print (".repeat(190),
        ")".repeat(190)
    );
    for t in [
        recursive(&format!(r#"{open}{{{{template "r" .}}}}{close}"#)),
        recursive(&parens),
        format!("{cyclic}{{{{$x}}}}"),
        format!("{cyclic}{{{{toJson $x}}}}"),
        format!("{cyclic}{{{{toYaml $x}}}}"),
        format!("{cyclic}{{{{toToml $x}}}}"),
        format!("{cyclic}{{{{deepCopy $x}}}}"),
        format!("{cyclic}{{{{quote $x}}}}"),
        format!(r#"{cyclic}{{{{$y := dict}}}}{{{{$_ := set $y "a" $y}}}}{{{{merge $x $y}}}}"#),
        r#"{{$x := dict}}{{range until 100000}}{{$x = dict "a" $x}}{{end}}{{toJson $x}}"#.into(),
    ] {
        let e = err(&t);
        assert!(
            e.contains("nested too deeply"),
            "{}",
            &e[..e.len().min(300)]
        );
    }
    let blocks = (0..5000).map(|i| format!(r#"{{{{block "b{i}" .}}}}"#));
    let t = blocks.collect::<String>() + &"{{end}}".repeat(5000);
    assert!(err(&t).contains("max expression depth exceeded"));
}

#[test]
fn harmless_nesting_renders() {
    // A value that contains itself is fine until something descends into it,
    // and a deep one is freed without recursion.
    let t = r#"{{$x := dict "n" 7}}{{$_ := set $x "self" $x -}}
        {{$y := dict}}{{range until 100000}}{{$y = dict "a" $y}}{{end -}}
        a: {{$x.self.self.n}}"#;
    let r = render(&chart(t), &ReleaseOptions::new("r", "default")).unwrap();
    assert!(r.manifests[0].content.contains("a: 7"), "{r:?}");
}

#[test]
fn yaml_aliases_cannot_nest_without_end() {
    let (open, close) = ("[".repeat(150), "]".repeat(150));
    let mut doc = format!("a0: &a0 {open}1{close}\n");
    for i in 1..40 {
        writeln!(doc, "a{i}: &a{i} {open}*a{}{close}", i - 1).unwrap();
    }
    let e = kiti_helm::yaml::from_yaml(&doc).unwrap_err();
    assert!(e.to_string().contains("max depth"), "{e}");
    // The failure does not stay behind.
    kiti_helm::yaml::from_yaml("a: &a [1]\nb: *a\n").unwrap();
}

#[test]
fn parse_errors() {
    assert_eq!(
        err("x: {{ if }}"),
        "parse error at (errs/templates/t.yaml:1): missing value for if"
    );
    assert_eq!(
        err("x: {{ end }}"),
        "parse error at (errs/templates/t.yaml:1): unexpected {{end}}"
    );
    assert_eq!(
        err("x: {{ nosuchfunc 1 }}"),
        r#"parse error at (errs/templates/t.yaml:1): function "nosuchfunc" not defined"#
    );
}

#[test]
fn manifest_errors() {
    let e = err("x: [unclosed");
    assert!(
        e.starts_with("YAML parse error on errs/templates/t.yaml: error converting YAML to JSON: yaml: line 1: "),
        "{e}"
    );
}

#[test]
fn notes_and_hooks() {
    let f = |name: &str, data: &str| File {
        name: name.into(),
        data: data.as_bytes().to_vec(),
    };
    let c = Chart::from_files(vec![
        f("Chart.yaml", "apiVersion: v2\nname: notes\nversion: 0.1.0\n"),
        f("templates/NOTES.txt", "Hello {{ .Release.Name }}"),
        f(
            "templates/hook.yaml",
            "kind: Job\nmetadata:\n  name: j\n  annotations:\n    helm.sh/hook: post-install\n    helm.sh/hook-weight: \"3\"\n",
        ),
    ])
    .unwrap();
    let out = render(&c, &ReleaseOptions::new("rel", "ns")).unwrap();
    assert_eq!(out.notes.as_deref(), Some("Hello rel"));
    assert!(out.manifests.is_empty());
    assert_eq!(out.hooks.len(), 1);
    assert_eq!(out.hooks[0].events, vec!["post-install"]);
    assert_eq!(out.hooks[0].weight, 3);
}

#[test]
fn lookup_hook() {
    let mut o = ReleaseOptions::new("rel", "ns");
    o.lookup = Some(std::sync::Arc::new(|api, kind, ns, name| {
        Ok(
            serde_json::json!({"apiVersion": api, "kind": kind, "metadata": {"namespace": ns, "name": name}, "n": 1}),
        )
    }));
    let out = render(&chart(r#"x: {{ (lookup "v1" "Secret" "ns" "s").metadata.name }} {{ (lookup "v1" "Secret" "ns" "s").n }}"#), &o).unwrap();
    assert_eq!(out.manifests[0].content, "x: s 1");
}

#[test]
fn unsafe_archives_are_rejected() {
    use std::io::Write as _;
    let mut tar = tar::Builder::new(Vec::new());
    let data = b"apiVersion: v2\nname: x\nversion: 0.1.0\n";
    let mut h = tar::Header::new_gnu();
    h.set_size(data.len() as u64);
    h.set_mode(0o644);
    h.set_cksum();
    tar.append_data(&mut h, "x/Chart.yaml", &data[..]).unwrap();
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Symlink);
    h.set_size(0);
    h.set_cksum();
    tar.append_link(&mut h, "x/templates/link.yaml", "/etc/passwd")
        .unwrap();
    let raw = tar.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&raw).unwrap();
    let e = Chart::from_archive(&gz.finish().unwrap()).unwrap_err();
    assert!(e.to_string().contains("not a regular file"), "{e}");
}

#[test]
fn schema_validation() {
    // Messages as printed by `helm template` for the same values.
    let chart = Chart::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/charts/cert-manager-v1.22.0.tgz"
    ))
    .unwrap();
    let head = "values don't meet the specifications of the schema(s) in the following chart(s):\ncert-manager:\n";
    let mut o = ReleaseOptions::new("c", "cert-manager");
    o.values = serde_json::json!({"replicaCount": "two"});
    assert_eq!(
        render(&chart, &o).unwrap_err().to_string(),
        format!("{head}- at '/replicaCount': got string, want number\n")
    );
    o.values = serde_json::json!({"bogusKey": 1});
    assert_eq!(
        render(&chart, &o).unwrap_err().to_string(),
        format!("{head}- at '': additional properties 'bogusKey' not allowed\n")
    );
    o.skip_schema_validation = true;
    assert!(render(&chart, &o).is_ok());
}

#[test]
fn runaway_recursion_is_an_error() {
    let e = err(r#"{{ define "r" }}{{ include "r" . }}{{ end }}x: {{ include "r" . }}"#);
    assert!(e.contains("exceeded maximum template depth"), "{e}");
    let e = err(
        r#"{{ define "t" }}{{ tpl "{{ include \"t\" . }}" . }}{{ end }}x: {{ include "t" . }}"#,
    );
    assert!(e.contains("exceeded maximum template depth"), "{e}");
}
