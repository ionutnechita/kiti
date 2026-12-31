# Executor specs (`kind: Executor`)

An executor spec is an ordered list of steps. Each step selects targets, may filter them
with an expression, and runs typed commands on each target. Run it with:

```sh
kiti exec run spec.yaml -k kit.yaml [--var name=value]... [--dry-run] [--accept-new-host-keys]
```

Schema: [`data/schemas/executor.v1alpha1.schema.json`](https://github.com/ionutnechita/kiti/blob/main/data/schemas/executor.v1alpha1.schema.json).

```yaml
apiVersion: kiti.dev/v1alpha1
kind: Executor
metadata:
  name: example
spec:
  concurrency: 8          # targets worked on at once within a step
  timeout: 2m             # default per-command timeout
  steps:
    - name: prepare
      targets: { roles: [worker], excludeRoles: [control-plane] }
      when: node.labels.gpu is defined and node.labels.gpu == "true"
      continueOnError: false
      commands:
        - { type: run, argv: [modprobe, vfio-pci], sudo: true }
        - type: script
          sudo: true
          script: |
            echo "configuring {{ node.name }}"
        - { type: put, dst: /etc/example.conf, content: "id={{ target }}\n", mode: "0644", sudo: true }
        - { type: put, dst: /usr/local/bin/tool, src: files/tool, mode: "0755", sudo: true }
        - { type: fetch, src: /var/log/example.log, dst: "logs/{{ target }}.log" }
```

## Targets

| Field | Meaning |
|---|---|
| *(none)* | every node of the kit |
| `day0: true` | the Day-0 host only (cannot be combined with node fields) |
| `roles: [...]` | nodes having at least one of these roles |
| `nodes: [...]` | nodes by name (unknown names are errors) |
| `excludeRoles: [...]` | drop nodes having any of these roles |
| `first: true` | only the first selected node, in kit order |
| `optional: true` | selecting nothing is allowed (otherwise an error) |

All selectors are resolved **before** the first step runs, so a typo in a late step never
leaves machines half-configured.

## Commands

| `type` | Fields | Notes |
|---|---|---|
| `run` | `argv`, `sudo`, `env`, `timeout` | no shell; each element is one argument |
| `script` | `script`, `sudo`, `env`, `timeout` | runs `sh -euc <script>` (errors and unset variables abort) |
| `put` | `dst`, `content` \| `src`, `mode`, `sudo` | atomic write; `src` is relative to the spec file |
| `fetch` | `src`, `dst`, `sudo` | copies to the Day-0 host; `dst` relative to the spec file, written with mode 0600 (readable by the user running kiti only) |
| `pushImage` | `archive` or `localImage`, `image`, `sudo` | `archive`: copies an image archive (`docker save`, `podman save` or an OCI layout tarball, one image) from the target; `localImage` (Day-0 steps only): exports an image from the Day-0 host's Docker or Podman, e.g. after a local `docker build`. Either way it is pushed into the Day-0 registry as `image`; the target needs no registry credentials |
| `pushFile` | `src`, `artifact`, `sudo` | pushes the target's file `src` into the Day-0 registry as the OCI artifact `<registry>/files/<artifact>` (`name[:tag]`), see [Files in the registry](operations.md#files-in-the-registry); a node's file is copied to `.kiti/cache` on the Day-0 host first (and deleted afterwards), so the node needs no registry credentials. Give `src` as an absolute path: a relative one is taken from the login directory on a node, and on Day-0 from the directory kiti was started in, not the spec's (use `{{ workspace }}/…`) |

`sudo` uses `sudo -n` (never prompts). Over SSH, arguments are quoted so that values reach
the program unchanged; nothing is concatenated into a shell line.

`env` works the same with and without `sudo`. Its values can be seen in the target's process
list while the command runs (and in sudo's log): give a secret to a command as a file, written
with `put` and `mode: "0600"`, not in `env`.

## Templating

`argv` elements, `script`, `content`, `dst`/`src` (fetch), `src`/`artifact` (pushFile) and `env` values are minijinja
templates rendered per target, with strict undefined variables. Context:

| Name | Value |
|---|---|
| `target` | target name (`day0` for the Day-0 host) |
| `node.name`, `node.address`, `node.roles`, `node.labels` | the node (absent on Day-0) |
| `vars.<name>` | values passed with `--var name=value` |
| `kit` | the merged kit, secrets as references |
| `host.address` | the Day-0 host address |
| `registry.host`, `registry.port`, `registry.caFile` | the Day-0 registry |
| `workspace` | the workspace directory (null before `kiti init`) |

`when` is a minijinja expression with the same context. Every command takes
`when` as well: the command is skipped on targets where it is false (a dry run
lists it as skipped).

## Execution and results

Steps run in order; within a step, targets run concurrently up to `concurrency`, and the
commands for one target run in order, stopping at the first failure. A step that failed on
any target stops the run unless `continueOnError: true`. The report lists every target of
every executed step as `ok`, `skipped`, `failed` (with the error and stderr tail) or, in a
dry run, `plan` with the rendered commands. Exit code 1 when anything failed;
`-o json` prints the report as JSON.

Ctrl-C, SIGTERM or a closed terminal ends `kiti exec run` at once: it deletes what it staged
in `.kiti/cache` and ends by that signal (a shell reports 128 plus its number), so a script
that calls kiti stops too. Running local commands are not killed; Ctrl-C reaches them too, so
a script can clean up in a `trap`.

A command that reaches its `timeout` on the Day-0 host gets SIGTERM, and SIGKILL 5 seconds
later, together with the processes it started. kiti cannot end everything:

- With `sudo`, only `sudo` can be signalled; it passes SIGTERM on to its command. What a
  `script` run as root had started, or a root command that ignores SIGTERM, may go on.
- Processes that detached themselves (a daemon) are not found.

The error then names what is `still running`, as far as kiti can see it: check these processes
before you run the step again. To limit a long root command inside a script, use
`timeout 60 command`, which runs as root itself. On a node, kiti closes the SSH channel at the
timeout; whether that ends the command depends on the command and the server.

## SSH

Nodes are reached with their kit `ssh` settings: `key` (a secret reference) or `password`,
otherwise the SSH agent. Host keys are verified against `hostKey` when set, else against
`~/.ssh/known_hosts`; unknown hosts are rejected unless `--accept-new-host-keys` is given
(which records them; a changed key is always rejected).
