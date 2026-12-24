// SPDX-License-Identifier: Apache-2.0
//! Go `text/template` semantics (expected outputs are Go 1.24's).

use kiti_gotmpl::{MissingKey, Templates, Value};
use serde_json::json;

fn run_with(t: &mut Templates, src: &str, data: &serde_json::Value) -> Result<String, String> {
    t.parse("t", src).map_err(|e| e.to_string())?;
    t.execute("t", &Value::from_json(data))
        .map_err(|e| e.to_string())
}

#[allow(clippy::needless_pass_by_value)]
fn run(src: &str, data: serde_json::Value) -> String {
    run_with(&mut Templates::new(), src, &data).unwrap_or_else(|e| panic!("{src}: {e}"))
}

#[allow(clippy::needless_pass_by_value)]
fn fail(src: &str, data: serde_json::Value) -> String {
    run_with(&mut Templates::new(), src, &data).expect_err(src)
}

#[test]
fn text_and_trim() {
    assert_eq!(run("a {{- \" b \" -}} c", json!({})), "a b c");
    assert_eq!(run("a\n  {{- /* comment */ -}}\n  b", json!({})), "ab");
    assert_eq!(run("{{/* c */}}x", json!({})), "x");
    assert_eq!(run("{{ `raw\\n` }}", json!({})), "raw\\n");
}

#[test]
fn fields_and_missing_keys() {
    let d = json!({"a": {"b": 1}, "n": null});
    assert_eq!(
        run("{{ .a.b }} {{ .x }} {{ .a.x }} {{ .n }}", d.clone()),
        "1 <no value> <no value> <no value>"
    );
    let mut t = Templates::new();
    t.set_missing_key(MissingKey::Zero);
    assert_eq!(run_with(&mut t, "{{ .x }}", &d).unwrap(), "<no value>");
    let mut t = Templates::new();
    t.set_missing_key(MissingKey::Error);
    assert_eq!(
        run_with(&mut t, "{{ .x }}", &d).unwrap_err(),
        "template: t:1:3: executing \"t\" at <.x>: map has no entry for key \"x\""
    );
    assert_eq!(run("{{ .x.y }}", d.clone()), "<no value>");
    let mut t = Templates::new();
    t.set_missing_key(MissingKey::Zero);
    assert_eq!(
        run_with(&mut t, "{{ .x.y }}", &d).unwrap_err(),
        "template: t:1:5: executing \"t\" at <.x.y>: nil pointer evaluating interface {}.y"
    );
}

#[test]
fn control_flow() {
    let d = json!({"l": [1, 2, 3], "m": {"b": 2, "a": 1}, "e": [], "s": "x"});
    assert_eq!(
        run(
            "{{ range $i, $v := .l }}{{ $i }}{{ $v }},{{ end }}",
            d.clone()
        ),
        "01,12,23,"
    );
    assert_eq!(
        run(
            "{{ range $k, $v := .m }}{{ $k }}={{ $v }};{{ end }}",
            d.clone()
        ),
        "a=1;b=2;"
    );
    assert_eq!(
        run("{{ range .e }}x{{ else }}empty{{ end }}", d.clone()),
        "empty"
    );
    assert_eq!(run("{{ range 3 }}{{ . }}{{ end }}", d.clone()), "012");
    assert_eq!(
        run(
            "{{ range .l }}{{ if eq . 2 }}{{ continue }}{{ end }}{{ if eq . 3 }}{{ break }}{{ end }}{{ . }}{{ end }}",
            d.clone()
        ),
        "1"
    );
    assert_eq!(
        run(
            "{{ if .e }}a{{ else if .s }}b{{ else }}c{{ end }}",
            d.clone()
        ),
        "b"
    );
    assert_eq!(
        run(
            "{{ with .s }}{{ . }}{{ else with .l }}l{{ end }}",
            d.clone()
        ),
        "x"
    );
    assert_eq!(run("{{ with .nope }}y{{ else }}n{{ end }}", d.clone()), "n");
    assert_eq!(
        run(
            "{{ $x := 1 }}{{ if true }}{{ $x = 2 }}{{ end }}{{ $x }}",
            d.clone()
        ),
        "2"
    );
    assert_eq!(run("{{ range .l }}{{ $.s }}{{ end }}", d), "xxx");
}

#[test]
fn templates_and_blocks() {
    let src = r#"{{ define "a" }}A{{ . }}{{ end }}{{ template "a" 1 }}{{ block "b" . }}B{{ end }}"#;
    assert_eq!(run(src, json!({})), "A1B");
    let mut t = Templates::new();
    t.parse("base", r#"[{{ block "x" . }}default{{ end }}]"#)
        .unwrap();
    t.parse("override", r#"{{ define "x" }}custom{{ end }}"#)
        .unwrap();
    assert_eq!(t.execute("base", &Value::Nil).unwrap(), "[custom]");
    // An empty redefinition does not replace a template.
    t.parse("empty", r#"{{ define "x" }}{{ end }}"#).unwrap();
    assert_eq!(t.execute("base", &Value::Nil).unwrap(), "[custom]");
    assert!(
        t.execute("nope", &Value::Nil)
            .unwrap_err()
            .to_string()
            .contains("no template \"nope\"")
    );
}

#[test]
fn builtins() {
    let d = json!({"l": [1, 2, 3], "m": {"k": "v"}, "f": 1.5, "s": "héllo"});
    assert_eq!(
        run("{{ and 1 0 2 }} {{ or 0 \"\" 3 }} {{ not 1 }}", d.clone()),
        "0 3 false"
    );
    assert_eq!(
        run(
            "{{ len .l }} {{ len .s }} {{ index .l 1 }} {{ index .m \"k\" }}",
            d.clone()
        ),
        "3 6 2 v"
    );
    assert_eq!(
        run("{{ slice .l 1 2 }} {{ slice .s 1 }}", d.clone()),
        "[2] éllo"
    );
    assert_eq!(
        run(
            "{{ print 1 2 \"a\" \"b\" }}|{{ println 1 }}|{{ printf \"%5.1f|%-3d|%q\" .f 7 \"x\" }}",
            d.clone()
        ),
        "1 2ab|1\n|  1.5|7  |\"x\""
    );
    assert_eq!(
        run(
            "{{ eq 1 1 2 }} {{ ne \"a\" \"b\" }} {{ lt 1 2 }} {{ ge 2.5 2.5 }}",
            d.clone()
        ),
        "true true true true"
    );
    assert_eq!(
        run(
            "{{ html \"<a&'>\" }} {{ js \"a'b\" }} {{ urlquery \"a b\" }}",
            d.clone()
        ),
        "&lt;a&amp;&#39;&gt; a\\'b a+b"
    );
    assert_eq!(
        run(
            "{{ .l }} {{ .m }} {{ 1e6 }} {{ 0x10 }} {{ 'a' }}",
            d.clone()
        ),
        "[1 2 3] map[k:v] 1e+06 16 97"
    );
    assert_eq!(
        fail("{{ lt 1 1.5 }}", d.clone()),
        "template: t:1:3: executing \"t\" at <lt 1 1.5>: error calling lt: incompatible types for comparison"
    );
    assert_eq!(
        fail("{{ nope }}", d),
        "template: t:1: function \"nope\" not defined"
    );
}

#[test]
fn parse_errors() {
    assert_eq!(
        fail("{{ if }}", json!({})),
        "template: t:1: missing value for if"
    );
    assert_eq!(
        fail("{{ end }}", json!({})),
        "template: t:1: unexpected {{end}}"
    );
    assert_eq!(
        fail("{{ range .x }}", json!({})),
        "template: t:1: unexpected EOF"
    );
    assert_eq!(
        fail("a\n{{ \"x }}", json!({})),
        "template: t:2: unterminated quoted string"
    );
    assert_eq!(
        fail("{{ $x }}", json!({})),
        "template: t:1: undefined variable \"$x\""
    );
}

#[test]
fn sprig_and_custom_functions() {
    let mut t = Templates::with_sprig();
    t.add_func("twice", |_, a| Ok(Value::from(format!("{0}{0}", a[0]))));
    t.add_func("call_t", |ctx, a| {
        let name = a[0].as_str().unwrap_or_default().to_string();
        Ok(Value::from(ctx.execute_template(&name, &a[1])?))
    });
    let src = r#"{{ define "inner" }}<{{ . }}>{{ end }}{{ "a" | twice | upper }} {{ call_t "inner" 5 }} {{ list 1 2 | toJson }} {{ dict "b" 1 "a" 2 | keys | sortAlpha }} {{ "1.2.3" | semver | toString }}"#;
    assert_eq!(
        run_with(&mut t, src, &json!({})).unwrap(),
        "AA <5> [1,2] [a b] 1.2.3"
    );
    // Parse once, execute many.
    for i in 0..3 {
        assert_eq!(
            t.execute("t", &Value::from(i)).unwrap(),
            "AA <5> [1,2] [a b] 1.2.3"
        );
    }
}

#[test]
fn hostile_templates_fail_cleanly() {
    let deep = format!("{{{{ {}1{} }}}}", "(".repeat(100_000), ")".repeat(100_000));
    assert!(Templates::new().parse("t", &deep).is_err());
    let nested = format!(
        "{}x{}",
        "{{ if true }}".repeat(100_000),
        "{{ end }}".repeat(100_000)
    );
    assert!(Templates::new().parse("t", &nested).is_err());
    // Nesting below the limit parses and runs.
    let ok = format!("{{{{ {}1{} }}}}", "(".repeat(150), ")".repeat(150));
    assert_eq!(run(&ok, json!({})), "1");
    let ok = format!(
        "{}x{}",
        "{{ if true }}".repeat(150),
        "{{ end }}".repeat(150)
    );
    assert_eq!(run(&ok, json!({})), "x");
}
