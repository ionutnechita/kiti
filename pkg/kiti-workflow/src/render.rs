// SPDX-License-Identifier: Apache-2.0
//! Rendering step inputs.

use kiti_template::{Engine, TemplateError};
use serde_json::Value;

/// Whether `s` contains template syntax.
pub(crate) fn is_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

/// If `s` is exactly one `{{ expression }}`, the expression.
fn single_expression(s: &str) -> Option<&str> {
    let inner = s.trim().strip_prefix("{{")?.strip_suffix("}}")?;
    let inner = inner.strip_prefix('-').unwrap_or(inner);
    let inner = inner.strip_suffix('-').unwrap_or(inner);
    (!inner.contains("{{") && !inner.contains("}}") && !inner.contains("{%")).then(|| inner.trim())
}

/// Render every string in `v`. A string that is a single expression keeps
/// the expression's type; other templated strings render to strings.
pub(crate) fn render_value(
    engine: &Engine,
    name: &str,
    v: &Value,
    ctx: &Value,
) -> Result<Value, TemplateError> {
    Ok(match v {
        Value::String(s) if is_template(s) => match single_expression(s) {
            Some(expr) => engine.eval_value(name, expr, ctx)?,
            None => Value::String(engine.render(name, s, ctx)?),
        },
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|v| render_value(engine, name, v, ctx))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| Ok((k.clone(), render_value(engine, name, v, ctx)?)))
                .collect::<Result<_, TemplateError>>()?,
        ),
        other => other.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_types_of_single_expressions() {
        let e = Engine::new();
        let ctx = json!({"steps": {"a": {"outputs": {"n": 3, "list": [1, 2], "s": "x"}}}});
        let input = json!({
            "n": "{{ steps.a.outputs.n }}",
            "list": "{{- steps.a.outputs.list -}}",
            "text": "n={{ steps.a.outputs.n }}",
            "nested": [{"s": "{{ steps.a.outputs.s }}"}, true, 1],
            "plain": "no templates",
        });
        assert_eq!(
            render_value(&e, "t", &input, &ctx).unwrap(),
            json!({
                "n": 3, "list": [1, 2], "text": "n=3",
                "nested": [{"s": "x"}, true, 1], "plain": "no templates",
            })
        );
        assert!(render_value(&e, "t", &json!("{{ steps.b.outputs }}"), &ctx).is_err());
    }

    #[test]
    fn two_expressions_are_a_string() {
        assert_eq!(single_expression("{{ a }}-{{ b }}"), None);
        assert_eq!(single_expression(" {{ a.b }} "), Some("a.b"));
    }
}
