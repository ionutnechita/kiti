// SPDX-License-Identifier: Apache-2.0
//! Chart model and loading from a directory or a `.tgz` archive.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use kiti_gotmpl::Value;
use regex::Regex;

use crate::error::{Error, Result};
use crate::ignore::Rules;
use crate::yaml;

/// Largest decompressed chart accepted (Helm's limit).
pub const MAX_CHART_SIZE: u64 = 100 * 1024 * 1024;
/// Largest single file accepted (Helm's limit).
pub const MAX_FILE_SIZE: u64 = 5 * 1024 * 1024;
const MAX_ENTRIES: usize = 50_000;
const MAX_NESTING: usize = 32;

/// A file of a chart, named by its slash-separated path in the chart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub data: Vec<u8>,
}

/// A chart maintainer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Maintainer {
    pub name: String,
    pub email: String,
    pub url: String,
}

/// A declared dependency (`Chart.yaml` `dependencies`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dependency {
    pub name: String,
    pub version: String,
    pub repository: String,
    pub condition: String,
    pub tags: Vec<String>,
    pub enabled: bool,
    /// Entries are strings or `{child, parent}` maps.
    pub import_values: Vec<serde_json::Value>,
    pub alias: String,
}

/// `Chart.yaml`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Metadata {
    pub name: String,
    pub home: String,
    pub sources: Vec<String>,
    pub version: String,
    pub description: String,
    pub keywords: Vec<String>,
    pub maintainers: Vec<Maintainer>,
    pub icon: String,
    pub api_version: String,
    pub condition: String,
    pub tags: String,
    pub app_version: String,
    pub deprecated: bool,
    pub annotations: BTreeMap<String, String>,
    pub kube_version: String,
    pub dependencies: Vec<Dependency>,
    pub chart_type: String,
}

/// A loaded chart with its subcharts.
#[derive(Debug, Clone)]
pub struct Chart {
    pub metadata: Metadata,
    /// `values.yaml`, numbers as `f64` (as Helm reads them).
    pub values: serde_json::Value,
    /// `values.schema.json`, if present (not enforced; see crate docs).
    pub schema: Option<Vec<u8>>,
    /// Files under `templates/`.
    pub templates: Arc<Vec<File>>,
    /// Every other file (exposed as `.Files`), including `crds/`.
    pub files: Arc<Vec<File>>,
    /// Subcharts from `charts/`, sorted by directory or archive name.
    pub dependencies: Vec<Chart>,
}

impl Chart {
    /// Load a chart from a directory or a (gzipped) tar archive.
    pub fn load(path: impl AsRef<Path>) -> Result<Chart> {
        let path = path.as_ref();
        let meta = fs::metadata(path).map_err(|e| io_err(path, e))?;
        if meta.is_dir() {
            load_dir(path)
        } else {
            let data = fs::read(path).map_err(|e| io_err(path, e))?;
            load_archive(&data)
        }
    }

    /// Load a chart from archive bytes (`.tgz`).
    pub fn from_archive(data: &[u8]) -> Result<Chart> {
        load_archive(data)
    }

    /// Build a chart from in-memory files (paths relative to the chart root).
    pub fn from_files(files: Vec<File>) -> Result<Chart> {
        load_files(files, 0)
    }

    pub fn name(&self) -> &str {
        &self.metadata.name
    }

    /// Whether this is a library chart.
    pub fn is_library(&self) -> bool {
        self.metadata.chart_type == "library"
    }
}

fn io_err(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn trim_bom(mut data: Vec<u8>) -> Vec<u8> {
    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        data.drain(..3);
    }
    data
}

fn load_dir(top: &Path) -> Result<Chart> {
    let root = top.canonicalize().map_err(|e| io_err(top, e))?;
    let mut rules = Rules::default();
    let ignore_file = root.join(".helmignore");
    if ignore_file.is_file() {
        let text = fs::read(&ignore_file).map_err(|e| io_err(&ignore_file, e))?;
        rules = Rules::parse(&String::from_utf8_lossy(&trim_bom(text))).map_err(Error::load)?;
    }
    rules.add_defaults();
    let mut files = Vec::new();
    let mut total = 0u64;
    walk(&root, &root, "", &rules, &mut files, &mut total, 0)?;
    load_files(files, 0)
}

fn walk(
    root: &Path,
    dir: &Path,
    prefix: &str,
    rules: &Rules,
    out: &mut Vec<File>,
    total: &mut u64,
    depth: usize,
) -> Result<()> {
    if depth > MAX_NESTING * 4 {
        return Err(Error::load(format!(
            "chart directory {} is nested too deeply",
            dir.display()
        )));
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| io_err(dir, e))?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()
        .map_err(|e| io_err(dir, e))?;
    entries.sort();
    for path in entries {
        let Some(base) = path.file_name().and_then(|n| n.to_str()) else {
            return Err(Error::load(format!(
                "file name {} is not valid UTF-8",
                path.display()
            )));
        };
        let rel = if prefix.is_empty() {
            base.to_string()
        } else {
            format!("{prefix}/{base}")
        };
        // Symlinks are followed, but must stay inside the chart.
        let meta = fs::metadata(&path).map_err(|e| io_err(&path, e))?;
        let real = path.canonicalize().map_err(|e| io_err(&path, e))?;
        if !real.starts_with(root) {
            return Err(Error::load(format!(
                "{} links outside the chart directory",
                path.display()
            )));
        }
        if meta.is_dir() {
            if rules.ignore(&rel, true) {
                continue;
            }
            walk(root, &path, &rel, rules, out, total, depth + 1)?;
            continue;
        }
        if rules.ignore(&rel, false) {
            continue;
        }
        if !meta.is_file() {
            return Err(Error::load(format!(
                "cannot load irregular file {} as it has file mode type bits set",
                path.display()
            )));
        }
        if meta.len() > MAX_FILE_SIZE {
            return Err(Error::load(format!(
                "chart file {rel:?} is larger than the maximum file size {MAX_FILE_SIZE}"
            )));
        }
        *total += meta.len();
        if *total > MAX_CHART_SIZE || out.len() >= MAX_ENTRIES {
            return Err(Error::load("chart directory is too large"));
        }
        let data = fs::read(&path).map_err(|e| io_err(&path, e))?;
        out.push(File {
            name: rel,
            data: trim_bom(data),
        });
    }
    Ok(())
}

static DRIVE_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z]:/").expect("regex"));

/// Clean a slash path like Go's `path.Clean`.
pub(crate) fn clean_path(p: &str) -> String {
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".into()
    } else {
        joined
    }
}

fn archive_files(data: &[u8], depth: usize) -> Result<Vec<File>> {
    if depth > MAX_NESTING {
        return Err(Error::load("chart archives are nested too deeply"));
    }
    let gz = flate2::read::MultiGzDecoder::new(data);
    let mut archive = tar::Archive::new(gz);
    let mut files = Vec::new();
    let mut remaining = MAX_CHART_SIZE;
    let entries = archive
        .entries()
        .map_err(|e| Error::load(format!("reading chart archive: {e}")))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| Error::load(format!("reading chart archive: {e}")))?;
        if files.len() >= MAX_ENTRIES {
            return Err(Error::load("chart archive has too many entries"));
        }
        let kind = entry.header().entry_type();
        if kind.is_dir() || kind.is_pax_global_extensions() || kind.is_pax_local_extensions() {
            continue;
        }
        let raw = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        if !(kind.is_file() || kind.is_contiguous()) {
            return Err(Error::load(format!(
                "chart archive entry {raw:?} is not a regular file"
            )));
        }
        let delim = if raw.contains('\\') { '\\' } else { '/' };
        let parts: Vec<&str> = raw.split(delim).collect();
        let n = parts[1..].join("/");
        if n.starts_with('/') {
            return Err(Error::load("chart illegally contains absolute paths"));
        }
        let n = clean_path(&n);
        if n == "." {
            return Err(Error::load(
                "chart illegally contains content outside the base directory",
            ));
        }
        if n.starts_with("..") {
            return Err(Error::load("chart illegally references parent directory"));
        }
        if DRIVE_PATH.is_match(&n) {
            return Err(Error::load("chart contains illegally named files"));
        }
        if parts[0] == "Chart.yaml" {
            return Err(Error::load("chart yaml not in base directory"));
        }
        let size = entry.size();
        if size > remaining {
            return Err(Error::load(format!(
                "decompressed chart is larger than the maximum file size {MAX_CHART_SIZE}"
            )));
        }
        if size > MAX_FILE_SIZE {
            return Err(Error::load(format!(
                "decompressed chart file {n:?} is larger than the maximum file size {MAX_FILE_SIZE}"
            )));
        }
        let mut buf = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        entry
            .by_ref()
            .take(remaining.min(MAX_FILE_SIZE) + 1)
            .read_to_end(&mut buf)
            .map_err(|e| Error::load(format!("reading chart archive: {e}")))?;
        remaining = remaining.saturating_sub(buf.len() as u64);
        if remaining == 0 {
            return Err(Error::load(format!(
                "decompressed chart is larger than the maximum file size {MAX_CHART_SIZE}"
            )));
        }
        files.push(File {
            name: n,
            data: trim_bom(buf),
        });
    }
    if files.is_empty() {
        return Err(Error::load("no files in chart archive"));
    }
    Ok(files)
}

fn load_archive(data: &[u8]) -> Result<Chart> {
    load_archive_at(data, 0)
}

fn load_archive_at(data: &[u8], depth: usize) -> Result<Chart> {
    let files = archive_files(data, depth)?;
    load_files(files, depth)
}

fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

fn sanitize(s: &str) -> String {
    s.chars()
        .filter_map(|c| {
            if c.is_whitespace() {
                Some(' ')
            } else if kiti_gotmpl::gofmt::is_print(c) {
                Some(c)
            } else {
                None
            }
        })
        .collect()
}

fn str_field(m: &Value, key: &str, file: &str) -> Result<String> {
    match m.get(key) {
        None | Some(Value::Nil) => Ok(String::new()),
        Some(Value::String(ref s)) => Ok(s.to_string()),
        Some(other) => Err(Error::metadata(format!(
            "cannot load {file}: error unmarshaling JSON: json: cannot unmarshal {} into Go struct field .{key} of type string",
            json_kind(&other)
        ))),
    }
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::List(_) => "array",
        Value::String(_) => "string",
        Value::Bool(_) => "bool",
        Value::Float(_) | Value::Int(_) => "number",
        _ => "object",
    }
}

fn str_list(m: &Value, key: &str, file: &str) -> Result<Vec<String>> {
    match m.get(key) {
        None | Some(Value::Nil) => Ok(Vec::new()),
        Some(Value::List(ref l)) => l
            .iter()
            .map(|v| match v {
                Value::String(s) => Ok(s.to_string()),
                other => Err(Error::metadata(format!(
                    "cannot load {file}: json: cannot unmarshal {} into Go struct field .{key} of type string",
                    json_kind(other)
                ))),
            })
            .collect(),
        Some(other) => Err(Error::metadata(format!(
            "cannot load {file}: json: cannot unmarshal {} into Go struct field .{key} of type []string",
            json_kind(&other)
        ))),
    }
}

fn list_of_maps(m: &Value, key: &str, file: &str) -> Result<Vec<Value>> {
    match m.get(key) {
        None | Some(Value::Nil) => Ok(Vec::new()),
        Some(Value::List(ref l)) => Ok(l.iter().cloned().collect()),
        Some(other) => Err(Error::metadata(format!(
            "cannot load {file}: json: cannot unmarshal {} into Go struct field .{key} of type array",
            json_kind(&other)
        ))),
    }
}

static ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-zA-Z0-9_-]+$").expect("regex"));

fn parse_dependencies(v: &Value, file: &str) -> Result<Vec<Dependency>> {
    list_of_maps(v, "dependencies", file)?
        .iter()
        .map(|d| {
            if d.is_nil() {
                return Err(Error::metadata(
                    "validation: dependencies must not contain empty or null nodes",
                ));
            }
            let enabled = matches!(d.get("enabled"), Some(Value::Bool(true)));
            let import_values = list_of_maps(d, "import-values", file)?
                .iter()
                .map(Value::to_json)
                .collect();
            let dep = Dependency {
                name: sanitize(&str_field(d, "name", file)?),
                version: sanitize(&str_field(d, "version", file)?),
                repository: sanitize(&str_field(d, "repository", file)?),
                condition: sanitize(&str_field(d, "condition", file)?),
                tags: str_list(d, "tags", file)?
                    .iter()
                    .map(|t| sanitize(t))
                    .collect(),
                enabled,
                import_values,
                alias: str_field(d, "alias", file)?,
            };
            if !dep.alias.is_empty() && !ALIAS.is_match(&dep.alias) {
                return Err(Error::metadata(format!(
                    "validation: dependency {:?} has disallowed characters in the alias",
                    dep.name
                )));
            }
            Ok(dep)
        })
        .collect()
}

fn parse_metadata(data: &[u8], file: &str) -> Result<Metadata> {
    let v = yaml::from_yaml(&text(data))
        .map_err(|e| Error::metadata(format!("cannot load {file}: {e}")))?;
    let v = if v.is_nil() { Value::new_map() } else { v };
    if v.as_map().is_none() {
        return Err(Error::metadata(format!(
            "cannot load {file}: error unmarshaling JSON: json: cannot unmarshal {} into Go value of type chart.Metadata",
            json_kind(&v)
        )));
    }
    let maintainers = list_of_maps(&v, "maintainers", file)?
        .iter()
        .map(|m| {
            if m.is_nil() {
                return Err(Error::metadata(
                    "validation: maintainers must not contain empty or null nodes",
                ));
            }
            Ok(Maintainer {
                name: sanitize(&str_field(m, "name", file)?),
                email: sanitize(&str_field(m, "email", file)?),
                url: sanitize(&str_field(m, "url", file)?),
            })
        })
        .collect::<Result<_>>()?;
    let annotations = match v.get("annotations") {
        Some(Value::Map(ref m)) => m
            .borrow()
            .iter()
            .map(|(k, a)| match a {
                Value::String(s) => Ok((k.clone(), s.to_string())),
                other => Err(Error::metadata(format!(
                    "cannot load {file}: json: cannot unmarshal {} into Go struct field Metadata.annotations of type string",
                    json_kind(other)
                ))),
            })
            .collect::<Result<_>>()?,
        _ => BTreeMap::new(),
    };
    Ok(Metadata {
        name: sanitize(&str_field(&v, "name", file)?),
        home: sanitize(&str_field(&v, "home", file)?),
        sources: str_list(&v, "sources", file)?
            .iter()
            .map(|s| sanitize(s))
            .collect(),
        version: str_field(&v, "version", file)?,
        description: sanitize(&str_field(&v, "description", file)?),
        keywords: str_list(&v, "keywords", file)?
            .iter()
            .map(|s| sanitize(s))
            .collect(),
        maintainers,
        icon: sanitize(&str_field(&v, "icon", file)?),
        api_version: str_field(&v, "apiVersion", file)?,
        condition: sanitize(&str_field(&v, "condition", file)?),
        tags: sanitize(&str_field(&v, "tags", file)?),
        app_version: sanitize(&str_field(&v, "appVersion", file)?),
        deprecated: matches!(v.get("deprecated"), Some(Value::Bool(true))),
        annotations,
        kube_version: sanitize(&str_field(&v, "kubeVersion", file)?),
        dependencies: parse_dependencies(&v, file)?,
        chart_type: str_field(&v, "type", file)?,
    })
}

fn validate(md: &Metadata) -> Result<()> {
    let fail = |m: String| Err(Error::metadata(format!("validation: {m}")));
    if md.api_version.is_empty() {
        return fail("chart.metadata.apiVersion is required".into());
    }
    if md.name.is_empty() {
        return fail("chart.metadata.name is required".into());
    }
    if md.name.contains('/') || md.name == "." || md.name == ".." {
        return fail(format!("chart.metadata.name {:?} is invalid", md.name));
    }
    if md.version.is_empty() {
        return fail("chart.metadata.version is required".into());
    }
    if kiti_gotmpl::semver::Version::parse(&md.version).is_err() {
        return fail(format!(
            "chart.metadata.version {:?} is invalid",
            md.version
        ));
    }
    if !matches!(md.chart_type.as_str(), "" | "application" | "library") {
        return fail("chart.metadata.type must be application or library".into());
    }
    let mut seen = std::collections::HashSet::new();
    for d in &md.dependencies {
        let key = if d.alias.is_empty() {
            &d.name
        } else {
            &d.alias
        };
        if !seen.insert(key.clone()) {
            return fail(format!(
                "more than one dependency with name or alias {key:?}"
            ));
        }
    }
    Ok(())
}

fn load_files(files: Vec<File>, depth: usize) -> Result<Chart> {
    let mut metadata: Option<Metadata> = None;
    if let Some(f) = files.iter().find(|f| f.name == "Chart.yaml") {
        let mut md = parse_metadata(&f.data, "Chart.yaml")?;
        if md.api_version.is_empty() {
            md.api_version = "v1".into();
        }
        metadata = Some(md);
    }
    let mut values = serde_json::Value::Object(serde_json::Map::new());
    let mut schema = None;
    let mut templates = Vec::new();
    let mut other = Vec::new();
    let mut subcharts: BTreeMap<String, Vec<File>> = BTreeMap::new();
    for f in files {
        match f.name.as_str() {
            "Chart.yaml" | "Chart.lock" | "requirements.lock" => {}
            "values.yaml" => {
                let v = yaml::from_yaml_map(&text(&f.data))
                    .map_err(|e| Error::values(format!("cannot load values.yaml: {e}")))?;
                values = v.to_json();
            }
            "values.schema.json" => schema = Some(f.data),
            "requirements.yaml" => {
                let md = metadata.get_or_insert_with(Metadata::default);
                let req = parse_metadata(&f.data, "requirements.yaml")?;
                md.dependencies = req.dependencies;
                if md.api_version == "v1" {
                    other.push(f);
                }
            }
            n if n.starts_with("templates/") => templates.push(f),
            n if n.starts_with("charts/") => {
                if Path::new(n).extension().is_some_and(|e| e == "prov") {
                    other.push(f);
                    continue;
                }
                let fname = n["charts/".len()..].to_string();
                let cname = fname.split('/').next().unwrap_or_default().to_string();
                subcharts.entry(cname).or_default().push(File {
                    name: fname,
                    data: f.data,
                });
            }
            _ => other.push(f),
        }
    }
    let Some(metadata) = metadata else {
        return Err(Error::metadata("Chart.yaml file is missing"));
    };
    validate(&metadata)?;
    let mut dependencies = Vec::new();
    for (n, files) in subcharts {
        if n.starts_with(['_', '.']) {
            continue;
        }
        let wrap = |e: Error| {
            Error::load(format!(
                "error unpacking subchart {n} in {}: {e}",
                metadata.name
            ))
        };
        let sc = if Path::new(&n).extension().is_some_and(|e| e == "tgz") {
            let file = &files[0];
            if file.name != n {
                return Err(Error::load(format!(
                    "error unpacking subchart tar in {}: expected {n}, got {}",
                    metadata.name, file.name
                )));
            }
            load_archive_at(&file.data, depth + 1).map_err(wrap)?
        } else {
            if depth > MAX_NESTING {
                return Err(Error::load("subcharts are nested too deeply"));
            }
            let buff = files
                .into_iter()
                .filter_map(|f| {
                    f.name.split_once('/').map(|(_, rest)| File {
                        name: rest.to_string(),
                        data: f.data,
                    })
                })
                .collect();
            load_files(buff, depth + 1).map_err(wrap)?
        };
        dependencies.push(sc);
    }
    Ok(Chart {
        metadata,
        values: normalize_numbers(values),
        schema,
        templates: Arc::new(templates),
        files: Arc::new(other),
        dependencies,
    })
}

/// Convert every number to `f64`, as Helm's JSON round trip does.
pub(crate) fn normalize_numbers(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        J::Number(n) => n
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map_or(J::Null, J::Number),
        J::Array(a) => J::Array(a.into_iter().map(normalize_numbers).collect()),
        J::Object(o) => J::Object(
            o.into_iter()
                .map(|(k, v)| (k, normalize_numbers(v)))
                .collect(),
        ),
        other => other,
    }
}
