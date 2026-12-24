// SPDX-License-Identifier: Apache-2.0
//! Loading and checking catalogs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use kiti_api::v1alpha1::{API_VERSION, ArtifactSource, CatalogService, ServiceCatalog};
use kiti_config::LoadedKit;

use crate::ServiceError;

/// The catalog shipped with kiti.
pub const BUILTIN_CATALOG: &str = include_str!("../../../data/catalog/services.yaml");

/// Files the built-in catalog's `path` sources name, shipped in the
/// binary (`path` relative to `data/catalog/`).
const BUILTIN_FILES: &[(&str, &str)] = &[(
    "manifests/local-path-storage.yaml",
    include_str!("../../../data/catalog/manifests/local-path-storage.yaml"),
)];

/// The content of a built-in catalog file.
pub(crate) fn builtin_file(path: &Path) -> Option<&'static str> {
    BUILTIN_FILES
        .iter()
        .find(|(p, _)| Path::new(p) == path)
        .map(|(_, text)| *text)
}

/// A catalog and the directory its relative paths resolve against
/// (`None` for the built-in catalog).
#[derive(Clone, Debug)]
pub struct Catalog {
    pub origin: String,
    pub base_dir: Option<PathBuf>,
    pub catalog: ServiceCatalog,
}

fn parse(origin: &str, text: &str, base_dir: Option<PathBuf>) -> Result<Catalog, ServiceError> {
    let bad = |message: String| ServiceError::Catalog {
        origin: origin.to_owned(),
        message,
    };
    let de = serde_norway::Deserializer::from_str(text);
    let catalog: ServiceCatalog = serde_path_to_error::deserialize(de).map_err(|e| {
        let at = e.path().to_string();
        bad(format!("{at}: {}", e.into_inner()))
    })?;
    if catalog.api_version != API_VERSION {
        return Err(bad(format!("apiVersion must be `{API_VERSION}`")));
    }
    let mut seen = HashSet::new();
    for (i, s) in catalog.spec.services.iter().enumerate() {
        let at = format!("spec.services[{i}] ({} {})", s.name, s.version);
        if !seen.insert((s.name.as_str(), s.version.as_str())) {
            return Err(bad(format!("{at}: listed twice")));
        }
        check_entry(s).map_err(|m| bad(format!("{at}: {m}")))?;
    }
    Ok(Catalog {
        origin: origin.to_owned(),
        base_dir,
        catalog,
    })
}

fn check_entry(s: &CatalogService) -> Result<(), String> {
    let source = match (&s.chart, &s.manifests) {
        (Some(c), None) => c,
        (None, Some(m)) => m,
        (None, None) if s.executor.is_some() => return Ok(()),
        _ => return Err("needs exactly one of `chart`, `manifests` (or only `executor`)".into()),
    };
    check_source(source)
}

fn check_source(src: &ArtifactSource) -> Result<(), String> {
    let set = [src.oci.is_some(), src.url.is_some(), src.path.is_some()];
    if set.iter().filter(|b| **b).count() != 1 {
        return Err("a source needs exactly one of `oci`, `url`, `path`".into());
    }
    if let Some(r) = &src.oci
        && !r.contains("@sha256:")
    {
        return Err(format!("`{r}` must be pinned by digest (`…@sha256:<hex>`)"));
    }
    if src.url.is_some() != src.digest.is_some() {
        return Err("`url` and `digest` go together".into());
    }
    if let Some(d) = &src.digest {
        let hex = d.strip_prefix("sha256:").unwrap_or("");
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("`{d}` is not `sha256:<64 hex>`"));
        }
    }
    Ok(())
}

/// The built-in catalog followed by the kit's catalogs (later entries
/// win by name and version).
pub fn load_catalogs(loaded: &LoadedKit) -> Result<Vec<Catalog>, ServiceError> {
    let mut out = vec![parse("built-in", BUILTIN_CATALOG, None)?];
    for c in &loaded.kit.spec.services.catalogs {
        if c.starts_with("http://") || c.starts_with("https://") {
            return Err(ServiceError::RemoteCatalog(c.clone()));
        }
        let path = loaded.base_dir.join(c);
        let text = std::fs::read_to_string(&path).map_err(|source| ServiceError::Io {
            path: path.clone(),
            source,
        })?;
        let base = path.parent().map(Path::to_path_buf);
        out.push(parse(&path.display().to_string(), &text, base)?);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) fn parse_for_test(text: &str) -> Result<Catalog, ServiceError> {
    parse("test", text, Some(PathBuf::from("/cat")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_is_valid() {
        let c = parse("built-in", BUILTIN_CATALOG, None).unwrap();
        assert!(
            c.catalog
                .spec
                .services
                .iter()
                .any(|s| s.name == "ingress-nginx")
        );
    }

    #[test]
    fn builtin_path_sources_are_shipped() {
        let c = parse("built-in", BUILTIN_CATALOG, None).unwrap();
        for s in &c.catalog.spec.services {
            let src = s.chart.as_ref().or(s.manifests.as_ref()).unwrap();
            if let Some(p) = &src.path {
                assert!(
                    builtin_file(p).is_some(),
                    "{} needs {}",
                    s.name,
                    p.display()
                );
            }
        }
    }

    #[test]
    fn sources_must_be_pinned() {
        let entry = |src: &str| {
            format!(
                "apiVersion: kiti.dev/v1alpha1\nkind: ServiceCatalog\nmetadata: {{name: t}}\nspec:\n  services:\n    - {{name: a, version: '1', namespace: n, chart: {src}}}\n"
            )
        };
        assert!(parse_for_test(&entry("{oci: 'r/x:1'}")).is_err());
        assert!(parse_for_test(&entry("{url: 'https://x/y.tgz'}")).is_err());
        assert!(parse_for_test(&entry("{url: 'https://x/y.tgz', digest: 'sha256:00'}")).is_err());
        assert!(parse_for_test(&entry("{path: a, oci: 'r/x@sha256:0'}")).is_err());
        assert!(parse_for_test(&entry("{path: charts/a}")).is_ok());
        let d = format!("sha256:{}", "a".repeat(64));
        assert!(
            parse_for_test(&entry(&format!(
                "{{url: 'https://x/y.tgz', digest: '{d}'}}"
            )))
            .is_ok()
        );
    }
}
