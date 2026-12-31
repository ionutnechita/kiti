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
    /// The revision of the etcd that runs; snapshots are at 42.
    pub(crate) revision: Mutex<Option<i64>>,
    /// The revision of the snapshot being restored.
    pub(crate) snapshot: Mutex<Option<i64>>,
    /// Bytes free on its disk.
    pub(crate) free: Option<u64>,
    /// Of the control plane's manifests, only etcd's gets back.
    pub(crate) half_unpark: bool,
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

    /// Move a file, or a directory with what is in it.
    pub(crate) fn rename(&self, from: &str, to: &str) {
        assert!(!self.has(to), "{to} exists");
        let mut files = self.files.lock().unwrap();
        let dir = format!("{from}/");
        let moved: Vec<String> = files
            .keys()
            .filter(|k| *k == from || k.starts_with(&dir))
            .cloned()
            .collect();
        assert!(!moved.is_empty(), "{from} is missing");
        for k in moved {
            let v = files.remove(&k).unwrap();
            files.insert(format!("{to}{}", &k[from.len()..]), v);
        }
    }

    /// Whether a command containing `text` ran since the last call.
    pub(crate) fn ran(&self, text: &str) -> bool {
        std::mem::take(&mut *self.log.lock().unwrap())
            .iter()
            .any(|l| l.contains(text))
    }

    fn revision(&self) -> i64 {
        self.revision.lock().unwrap().unwrap_or(42)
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
            // A pod's sandbox is there as long as its manifest.
            [
                "env",
                _,
                "crictl",
                ..,
                "pods",
                "--label",
                label,
                "--state",
                "Ready",
                "-q",
            ] => {
                let name = label.strip_prefix("component=").unwrap();
                let up = self.has(&format!("/etc/kubernetes/manifests/{name}.yaml"));
                exit(0, if up { "p1\n" } else { "" })
            }
            ["df", ..] => exit(
                0,
                &self.free.map_or(String::new(), |f| format!("Avail\n{f}\n")),
            ),
            [
                "find",
                "-H",
                dir,
                ..,
                "-name",
                "kiti-restore.*",
                "-exec",
                "rm",
                "-rf",
                "--",
                "{}",
                "+",
            ] => {
                let stage = format!("{dir}/kiti-restore.");
                let mut files = self.files.lock().unwrap();
                files.retain(|k, _| !k.starts_with(&stage));
                test(true)
            }
            ["mktemp", "-d", "--", t] => {
                let dir = t.replace("XXXXXXXXXX", "a1");
                assert!(!self.has(&dir));
                exit(0, &format!("{dir}\n"))
            }
            ["env", _, "ctr", .., "status", p] => {
                assert!(self.has(p));
                exit(
                    0,
                    &format!(
                        r#"{{"hash":1,"revision":{}}}"#,
                        self.snapshot.lock().unwrap().unwrap_or(42)
                    ),
                )
            }
            ["env", _, "ctr", .., "--mark-compacted"] => {
                let mut files = self.files.lock().unwrap();
                let dir = argv.iter().find_map(|a| a.strip_prefix("--data-dir="));
                assert!(files.keys().any(|k| k.ends_with("/snapshot.db")));
                files.insert(format!("{}/member/new", dir.unwrap()), (Vec::new(), 0o600));
                test(true)
            }
            ["mv", "-T", "--", from, to] => {
                self.rename(from, to);
                test(true)
            }
            ["mv", "-t", dir, "--", etcd, ..]
                if self.half_unpark && dir.ends_with("/manifests") =>
            {
                self.rename(etcd, &format!("{dir}/etcd.yaml"));
                test(false)
            }
            ["mv", "-t", dir, "--", from @ ..] => {
                for f in from {
                    let name = f.rsplit('/').next().unwrap();
                    self.rename(f, &format!("{dir}/{name}"));
                }
                test(true)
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
                exit(0, &format!(r#"{{"hash":1,"revision":{}}}"#, 42))
            }
            ["env", _, "crictl", .., "endpoint", "status"] => {
                let r = self.revision();
                exit(
                    0,
                    &serde_json::json!([{"Status": {"header": {"revision": r}}}]).to_string(),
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
