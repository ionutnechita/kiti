// SPDX-License-Identifier: Apache-2.0
//! Template-visible objects: `.Files`, `.Capabilities.KubeVersion`,
//! `.Capabilities.APIVersions`.

use std::sync::Arc;

use base64::Engine as _;
use kiti_gotmpl::{Map, Object, Value};

use crate::chart::File;
use crate::ignore::glob_regex;

/// `.Files`: the chart's non-template files.
#[derive(Debug, Clone)]
pub(crate) struct Files {
    all: Arc<Vec<File>>,
    /// Indices into `all`, sorted by name.
    sel: Vec<usize>,
}

impl Files {
    pub(crate) fn new(all: Arc<Vec<File>>) -> Self {
        let mut sel: Vec<usize> = (0..all.len()).collect();
        sel.sort_by(|a, b| all[*a].name.cmp(&all[*b].name));
        Self { all, sel }
    }

    fn iter(&self) -> impl Iterator<Item = &File> {
        self.sel.iter().map(|&i| &self.all[i])
    }

    fn find(&self, name: &str) -> Option<&File> {
        self.iter().find(|f| f.name == name)
    }

    fn base_map(&self, f: impl Fn(&[u8]) -> String) -> Value {
        let m: Map = self
            .iter()
            .map(|file| {
                let base = file
                    .name
                    .rsplit('/')
                    .next()
                    .unwrap_or(&file.name)
                    .to_string();
                (base, Value::from(f(&file.data)))
            })
            .collect();
        Value::from(m)
    }
}

fn bytes_value(d: &[u8]) -> Value {
    Value::from(
        d.iter()
            .map(|b| Value::Int(i64::from(*b)))
            .collect::<Vec<_>>(),
    )
}

fn arg(args: &[Value], i: usize) -> String {
    match args.get(i) {
        Some(Value::String(s)) => s.to_string(),
        Some(v) => kiti_gotmpl::gofmt::sprint_value(v),
        None => String::new(),
    }
}

impl Object for Files {
    fn type_name(&self) -> String {
        "engine.files".into()
    }

    fn has_method(&self, name: &str) -> bool {
        matches!(
            name,
            "Get" | "GetBytes" | "Glob" | "Lines" | "AsConfig" | "AsSecrets"
        )
    }

    fn call_method(&self, name: &str, args: &[Value]) -> Result<Value, String> {
        let want = |n: usize| {
            if args.len() == n {
                Ok(())
            } else {
                Err(format!(
                    "wrong number of args for {name}: want {n} got {}",
                    args.len()
                ))
            }
        };
        match name {
            "Get" => {
                want(1)?;
                Ok(Value::from(
                    self.find(&arg(args, 0))
                        .map(|f| String::from_utf8_lossy(&f.data).into_owned())
                        .unwrap_or_default(),
                ))
            }
            "GetBytes" => {
                want(1)?;
                Ok(self
                    .find(&arg(args, 0))
                    .map_or_else(|| Value::from(Vec::new()), |f| bytes_value(&f.data)))
            }
            "Glob" => {
                want(1)?;
                let pattern = arg(args, 0);
                let Ok(re) = glob_regex(&pattern) else {
                    return Ok(Value::object(Self {
                        all: self.all.clone(),
                        sel: Vec::new(),
                    }));
                };
                let sel = self
                    .sel
                    .iter()
                    .copied()
                    .filter(|&i| re.is_match(&self.all[i].name))
                    .collect();
                Ok(Value::object(Self {
                    all: self.all.clone(),
                    sel,
                }))
            }
            "Lines" => {
                want(1)?;
                let Some(f) = self.find(&arg(args, 0)) else {
                    return Ok(Value::from(Vec::new()));
                };
                let mut s = String::from_utf8_lossy(&f.data).into_owned();
                if s.ends_with('\n') {
                    s.pop();
                }
                Ok(Value::from(
                    s.split('\n').map(Value::from).collect::<Vec<_>>(),
                ))
            }
            "AsConfig" => {
                want(0)?;
                let m = self.base_map(|d| String::from_utf8_lossy(d).into_owned());
                Ok(Value::from(crate::render::to_yaml_trimmed(&m)))
            }
            "AsSecrets" => {
                want(0)?;
                let m = self.base_map(|d| base64::engine::general_purpose::STANDARD.encode(d));
                Ok(Value::from(crate::render::to_yaml_trimmed(&m)))
            }
            _ => Err(format!("can't evaluate field {name} in type engine.files")),
        }
    }

    fn data(&self) -> Option<Value> {
        Some(Value::from(
            self.iter()
                .map(|f| (f.name.clone(), bytes_value(&f.data)))
                .collect::<Map>(),
        ))
    }

    fn format(&self) -> String {
        kiti_gotmpl::gofmt::sprint_value(&self.data().unwrap_or_default())
    }

    fn kind(&self) -> &'static str {
        "map"
    }
}

/// `.Capabilities.KubeVersion`.
#[derive(Debug, Clone)]
pub(crate) struct KubeVersion {
    pub version: String,
    pub major: String,
    pub minor: String,
}

impl Object for KubeVersion {
    fn type_name(&self) -> String {
        "*chartutil.KubeVersion".into()
    }

    fn field(&self, name: &str) -> Option<Value> {
        match name {
            "Version" => Some(Value::from(self.version.as_str())),
            "Major" => Some(Value::from(self.major.as_str())),
            "Minor" => Some(Value::from(self.minor.as_str())),
            _ => None,
        }
    }

    fn has_method(&self, name: &str) -> bool {
        matches!(name, "String" | "GitVersion")
    }

    fn call_method(&self, name: &str, _args: &[Value]) -> Result<Value, String> {
        match name {
            "String" | "GitVersion" => Ok(Value::from(self.version.as_str())),
            _ => Err(format!(
                "can't evaluate field {name} in type *chartutil.KubeVersion"
            )),
        }
    }

    fn data(&self) -> Option<Value> {
        let mut m = Map::new();
        m.insert("Version".into(), Value::from(self.version.as_str()));
        m.insert("Major".into(), Value::from(self.major.as_str()));
        m.insert("Minor".into(), Value::from(self.minor.as_str()));
        Some(Value::from(m))
    }

    fn format(&self) -> String {
        self.version.clone()
    }

    fn kind(&self) -> &'static str {
        "struct"
    }
}

/// `.Capabilities.APIVersions`.
#[derive(Debug, Clone)]
pub(crate) struct VersionSet(pub Vec<String>);

impl Object for VersionSet {
    fn type_name(&self) -> String {
        "chartutil.VersionSet".into()
    }

    fn has_method(&self, name: &str) -> bool {
        name == "Has"
    }

    fn call_method(&self, name: &str, args: &[Value]) -> Result<Value, String> {
        if name != "Has" {
            return Err(format!(
                "can't evaluate field {name} in type chartutil.VersionSet"
            ));
        }
        if args.len() != 1 {
            return Err(format!(
                "wrong number of args for Has: want 1 got {}",
                args.len()
            ));
        }
        let want = arg(args, 0);
        Ok(Value::Bool(self.0.contains(&want)))
    }

    fn data(&self) -> Option<Value> {
        Some(Value::from(
            self.0
                .iter()
                .map(|s| Value::from(s.as_str()))
                .collect::<Vec<_>>(),
        ))
    }

    fn format(&self) -> String {
        format!("[{}]", self.0.join(" "))
    }

    fn kind(&self) -> &'static str {
        "slice"
    }
}
