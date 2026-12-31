// SPDX-License-Identifier: Apache-2.0
//! An in-memory node for tests: a file map and the commands it was asked
//! to run.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use kiti_api::v1alpha1::{Node, Role};
use kiti_exec::{Cmd, ExecError, Output, Transport};
use kiti_nodes::{ClusterNode, Remote};

#[derive(Debug, Default)]
pub(crate) struct Fake {
    pub(crate) files: Mutex<BTreeMap<String, (Vec<u8>, u32)>>,
    pub(crate) log: Mutex<Vec<String>>,
    /// Units that are active.
    pub(crate) active: Mutex<BTreeSet<String>>,
    /// The connection drops on commands containing this text.
    pub(crate) drop_on: Mutex<Option<String>>,
}

fn exit(code: i32, stdout: &str) -> Output {
    Output {
        code: Some(code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

impl Fake {
    pub(crate) fn touch(&self, path: &str) {
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), (Vec::new(), 0o644));
    }

    /// Whether `path` is a file or a directory holding one.
    pub(crate) fn has(&self, path: &str) -> bool {
        let dir = format!("{path}/");
        self.files
            .lock()
            .unwrap()
            .keys()
            .any(|k| k == path || k.starts_with(&dir))
    }

    /// Whether a command containing `text` ran since the last call.
    pub(crate) fn ran(&self, text: &str) -> bool {
        std::mem::take(&mut *self.log.lock().unwrap())
            .iter()
            .any(|l| l.contains(text))
    }

    pub(crate) fn node(self: &Arc<Self>, name: &str, role: Role) -> ClusterNode {
        ClusterNode {
            node: Node {
                name: name.into(),
                address: "10.0.0.1".parse().unwrap(),
                mac: None,
                roles: [role].into(),
                ssh: None,
                bmc: None,
                labels: BTreeMap::new(),
            },
            remote: Remote::new(name, Arc::clone(self) as Arc<dyn Transport>),
        }
    }
}

#[async_trait]
impl Transport for Fake {
    fn target(&self) -> &'static str {
        "fake"
    }

    async fn exec(&self, cmd: &Cmd) -> Result<Output, ExecError> {
        let argv: Vec<&str> = cmd.argv.iter().map(String::as_str).collect();
        let line = argv.join(" ");
        self.log.lock().unwrap().push(line.clone());
        if let Some(t) = &*self.drop_on.lock().unwrap()
            && line.contains(t.as_str())
        {
            return Err(ExecError::Empty {
                target: "connection lost".into(),
            });
        }
        let test = |yes: bool| exit(i32::from(!yes), "");
        Ok(match argv.as_slice() {
            ["test", "-e", p] => test(self.has(p)),
            ["sh", "-c", script, "sh", p] if script.contains("[ -e ") => {
                exit(0, if self.has(p) { "yes\n" } else { "no\n" })
            }
            ["uname", "-m"] => exit(0, "x86_64\n"),
            ["tar", "-tzf", _] => exit(0, "bin/\nbin/rke2\nbin/rke2-uninstall.sh\n"),
            ["sha256sum", "--", p] => match self.files.lock().unwrap().get(*p) {
                Some((d, _)) => exit(
                    0,
                    kiti_artifact::Digest::compute(kiti_artifact::Algorithm::Sha256, d).hex(),
                ),
                None => test(false),
            },
            ["stat", "-c", "%a", "--", p] => match self.files.lock().unwrap().get(*p) {
                Some((_, m)) => exit(0, &format!("{m:o}\n")),
                None => test(false),
            },
            ["rm", "-rf", "--", paths @ ..] => {
                self.files.lock().unwrap().retain(|k, _| {
                    !paths
                        .iter()
                        .any(|p| k == p || k.starts_with(&format!("{p}/")))
                });
                test(true)
            }
            ["systemctl", "is-active", "--quiet", unit] => {
                test(self.active.lock().unwrap().contains(*unit))
            }
            _ => test(true),
        })
    }

    async fn put(&self, data: &[u8], dst: &Path, mode: u32, _: bool) -> Result<(), ExecError> {
        let p = dst.to_string_lossy().into_owned();
        self.log.lock().unwrap().push(format!("put {p}"));
        self.files.lock().unwrap().insert(p, (data.to_vec(), mode));
        Ok(())
    }

    async fn get(&self, src: &Path, _: bool) -> Result<Vec<u8>, ExecError> {
        Ok(self.files.lock().unwrap()[&*src.to_string_lossy()]
            .0
            .clone())
    }

    async fn get_file(&self, _: &Path, _: &Path, _: bool) -> Result<(), ExecError> {
        unimplemented!("not used here")
    }
}
