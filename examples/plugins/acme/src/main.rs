// SPDX-License-Identifier: Apache-2.0
//! An example third-party kiti plugin executable built with
//! `kiti-plugin-sdk`. It serves two plugins:
//!
//! - `acme.render` writes a file below the workspace from a template with
//!   `${name}` placeholders;
//! - `acme.checksum` reports the SHA-256 and size of a file.
//!
//! Build it, pin its digest in a workflow and use it like a built-in:
//!
//! ```yaml
//! spec:
//!   plugins:
//!     - path: ../../target/release/acme-plugin
//!       sha256: <output of `sha256sum target/release/acme-plugin`>
//!   steps:
//!     - id: render
//!       uses: acme.render
//!       with: {template: "hello ${who}", values: {who: world}, dest: out/hello.txt}
//! ```

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use kiti_plugin_sdk::{Context, Error, Plugin, Server};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenderInput {
    /// Text with `${name}` placeholders; `$$` is a literal `$`.
    template: String,
    /// Placeholder values.
    #[serde(default)]
    values: BTreeMap<String, String>,
    /// Where to write, relative to the workspace root (no `..`).
    dest: PathBuf,
}

/// A file the plugin wrote or looked at.
#[derive(Debug, Serialize, JsonSchema)]
struct FileInfo {
    path: PathBuf,
    sha256: String,
    bytes: u64,
}

fn render(template: &str, values: &BTreeMap<String, String>) -> Result<String, Error> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix('$') {
            out.push('$');
            rest = r;
        } else if let Some(r) = rest.strip_prefix('{') {
            let end = r
                .find('}')
                .ok_or_else(|| Error::invalid_input("template: unterminated `${`"))?;
            let name = &r[..end];
            let v = values
                .get(name)
                .ok_or_else(|| Error::invalid_input(format!("template: no value for `{name}`")))?;
            out.push_str(v);
            rest = &r[end + 1..];
        } else {
            out.push('$');
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn file_info(path: PathBuf) -> Result<FileInfo, Error> {
    let data = std::fs::read(&path)
        .map_err(|e| Error::invalid_input(format!("{}: {e}", path.display())))?;
    Ok(FileInfo {
        sha256: hex::encode(Sha256::digest(&data)),
        bytes: data.len() as u64,
        path,
    })
}

struct Render;

impl Plugin for Render {
    type Input = RenderInput;
    type Output = FileInfo;
    const NAME: &'static str = "acme.render";
    const DESCRIPTION: &'static str = "Write a file below the workspace from a ${name} template.";

    fn validate(&self, input: &RenderInput) -> Result<(), Error> {
        let inside = input
            .dest
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !inside || input.dest.as_os_str().is_empty() {
            return Err(Error::invalid_input(
                "dest must be a relative path inside the workspace",
            ));
        }
        render(&input.template, &input.values).map(drop)
    }

    fn run(&self, ctx: &Context, input: RenderInput) -> Result<FileInfo, Error> {
        let text = render(&input.template, &input.values)?;
        let dest = ctx.workspace().join(&input.dest);
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| Error::fatal(format!("{}: {e}", dir.display())))?;
        }
        std::fs::write(&dest, text)
            .map_err(|e| Error::fatal(format!("{}: {e}", dest.display())))?;
        ctx.info(format!("wrote {}", dest.display()));
        file_info(dest)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChecksumInput {
    /// File to hash; relative paths resolve against the workflow's
    /// directory.
    path: PathBuf,
}

struct Checksum;

impl Plugin for Checksum {
    type Input = ChecksumInput;
    type Output = FileInfo;
    const NAME: &'static str = "acme.checksum";
    const DESCRIPTION: &'static str = "Report the SHA-256 and size of a file.";
    // Looks at the file as it is now: never reuse an old answer.
    const REUSABLE: bool = false;

    fn run(&self, ctx: &Context, input: ChecksumInput) -> Result<FileInfo, Error> {
        file_info(ctx.resolve(Path::new(&input.path)))
    }
}

fn main() -> ExitCode {
    Server::new().plugin(Render).plugin(Checksum).serve()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        let v = BTreeMap::from([("a".to_owned(), "x".to_owned())]);
        assert_eq!(render("${a}-$$-$b-${a}", &v).unwrap(), "x-$-$b-x");
        assert!(render("${b}", &v).is_err());
        assert!(render("${a", &v).is_err());
    }
}
