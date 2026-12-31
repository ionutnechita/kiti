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

/// An etcd member; member `n` is `cp-n` at 10.0.0.n.
#[derive(Clone, Debug)]
pub(crate) struct FakeMember {
    pub(crate) id: u64,
    pub(crate) learner: bool,
    pub(crate) healthy: bool,
}

pub(crate) type Etcd = Arc<Mutex<Vec<FakeMember>>>;

/// `count` healthy voters.
pub(crate) fn etcd(count: u64) -> Etcd {
    let member = |id| FakeMember {
        id,
        learner: false,
        healthy: true,
    };
    Arc::new(Mutex::new((1..=count).map(member).collect()))
}

#[derive(Debug, Default)]
pub(crate) struct Fake {
    pub(crate) files: Mutex<BTreeMap<String, (Vec<u8>, u32)>>,
    pub(crate) log: Mutex<Vec<String>>,
    /// Units that are active.
    pub(crate) active: Mutex<BTreeSet<String>>,
    /// The connection drops on commands containing this text.
    pub(crate) drop_on: Mutex<Option<String>>,
    /// What `pgrep kubeadm` exits with; 1 (not running) when unset.
    pub(crate) pgrep: Mutex<Option<&'static str>>,
    /// Commands containing this text exit 1.
    pub(crate) fail_on: Mutex<Option<String>>,
    /// The cluster's etcd, and the member that runs here.
    pub(crate) etcd: Option<(Etcd, u64)>,
    /// Files arrive cut to this length.
    pub(crate) cut: Mutex<Option<usize>>,
    /// `sudo` refuses: every command exits 1.
    pub(crate) no_sudo: bool,
}

fn exit(code: i32, stdout: &str) -> Output {
    Output {
        code: Some(code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

/// A snapshot as etcd saves it: the database, then its SHA-256.
pub(crate) fn saved() -> Vec<u8> {
    let mut data = vec![7u8; 4096];
    let sha = kiti_artifact::Digest::compute(kiti_artifact::Algorithm::Sha256, &data);
    data.extend(hex::decode(sha.hex()).unwrap());
    data
}

impl Fake {
    /// A node holding empty files at `paths`.
    pub(crate) fn with(paths: &[&str]) -> Arc<Self> {
        let f = Self::default();
        for p in paths {
            f.touch(p);
        }
        Arc::new(f)
    }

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

    /// `etcdctl` in the container of member `id`.
    fn etcdctl(members: &Etcd, id: u64, argv: &[&str]) -> Output {
        let mut members = members.lock().unwrap();
        let voters = members.iter().filter(|m| !m.learner);
        let (voters, well) = voters.fold((0, 0), |(v, w), m| (v + 1, w + u32::from(m.healthy)));
        let learner = members.iter().any(|m| m.id == id && m.learner);
        match argv {
            [.., "endpoint", "health"] => {
                let health: Vec<_> = members
                    .iter()
                    .filter(|m| !m.learner)
                    .map(|m| {
                        serde_json::json!({
                            "endpoint": format!("https://10.0.0.{}:2379", m.id),
                            "health": m.healthy, "took": "1ms",
                        })
                    })
                    .collect();
                let code = i32::from(well < voters);
                exit(code, &serde_json::Value::from(health).to_string())
            }
            _ if learner || well * 2 <= voters => exit(1, ""),
            [.., "member", "list"] => {
                let list: Vec<_> = members
                    .iter()
                    .map(|m| {
                        let mut o = serde_json::json!({
                            "ID": m.id, "name": format!("cp-{}", m.id),
                            "peerURLs": [format!("https://10.0.0.{}:2380", m.id)],
                            "clientURLs": [format!("https://10.0.0.{}:2379", m.id)],
                        });
                        if m.learner {
                            o["isLearner"] = true.into();
                        }
                        o
                    })
                    .collect();
                exit(0, &serde_json::json!({"members": list}).to_string())
            }
            [.., "member", "remove", hex] => {
                let id = u64::from_str_radix(hex, 16).unwrap();
                members.retain(|m| m.id != id);
                exit(0, "{}")
            }
            _ => panic!("etcdctl {argv:?}"),
        }
    }

    /// The node at 10.0.0.n for a `name` ending in digit n.
    pub(crate) fn node(self: &Arc<Self>, name: &str, role: Role) -> ClusterNode {
        ClusterNode {
            node: Node {
                name: name.into(),
                address: format!("10.0.0.{}", &name[name.len() - 1..])
                    .parse()
                    .unwrap(),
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
        let fails = self.fail_on.lock().unwrap();
        if fails.as_deref().is_some_and(|t| line.contains(t)) {
            return Ok(exit(1, ""));
        }
        drop(fails);
        if self.no_sudo {
            return Ok(exit(1, ""));
        }
        let test = |yes: bool| exit(i32::from(!yes), "");
        Ok(match argv.as_slice() {
            ["test", "-e", p] => test(self.has(p)),
            ["sh", "-c", script, "sh", p] if script.contains("[ -e ") => {
                exit(0, if self.has(p) { "yes\n" } else { "no\n" })
            }
            ["sh", "-c", script] if script.starts_with("pgrep") => {
                exit(0, self.pgrep.lock().unwrap().unwrap_or("1"))
            }
            ["env", _, "crictl", .., "-q"] => {
                let runs = self.etcd.as_ref().is_some_and(|(e, id)| {
                    e.lock().unwrap().iter().any(|m| m.id == *id && m.healthy)
                });
                exit(0, if runs { "c1\n" } else { "" })
            }
            [
                "env",
                _,
                "crictl",
                ..,
                "etcdctl",
                _,
                _,
                _,
                _,
                "-w",
                "json",
                "snapshot",
                "save",
                p,
            ] => {
                let mut files = self.files.lock().unwrap();
                files.insert((*p).to_owned(), (saved(), 0o600));
                test(true)
            }
            [
                "env",
                _,
                "crictl",
                ..,
                "etcdutl",
                "-w",
                "json",
                "snapshot",
                "status",
                p,
            ] => {
                assert!(self.has(p));
                exit(
                    0,
                    r#"{"hash":1,"revision":42,"totalKey":9,"totalSize":4096,"version":"3.6.0"}"#,
                )
            }
            ["env", _, "crictl", .., "-w", "json", _, _]
            | ["env", _, "crictl", .., "remove", _] => {
                let (e, id) = self.etcd.as_ref().unwrap();
                Self::etcdctl(e, *id, &argv)
            }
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
        let mut data = self.files.lock().unwrap()[&*src.to_string_lossy()]
            .0
            .clone();
        data.truncate(self.cut.lock().unwrap().unwrap_or(usize::MAX));
        Ok(data)
    }

    async fn get_file(&self, src: &Path, dst: &Path, sudo: bool) -> Result<(), ExecError> {
        let data = self.get(src, sudo).await?;
        let mut file = kiti_exec::create_private(dst).unwrap();
        std::io::Write::write_all(&mut file, &data).unwrap();
        Ok(())
    }
}
