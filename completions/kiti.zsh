#compdef kiti

autoload -U is-at-least

_kiti() {
    typeset -A opt_args
    typeset -a _arguments_options
    local ret=1

    if is-at-least 5.2; then
        _arguments_options=(-s -S -C)
    else
        _arguments_options=(-s -C)
    fi

    local context curcontext="$curcontext" state line
    _arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti_commands" \
"*::: :->kiti" \
&& ret=0
    case $state in
    (kiti)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-command-$line[1]:"
        case $line[1] in
            (init)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(deinit)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--purge[Also delete the workspace state (PKI, registry data, secrets). Refused while a cluster, a management cluster or provisioned nodes are recorded]' \
'--force[Purge even then (their kubeconfigs, tokens and keys are lost)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(image)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__image_commands" \
"*::: :->image" \
&& ret=0

    case $state in
    (image)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-image-command-$line[1]:"
        case $line[1] in
            (import)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'*--local=[Image of the local Docker or Podman store to import, e.g. \`sensor\:1.4.0\` (repeatable)]:IMAGE:_default' \
'--name=[Image name (\`nginx\:1.27\`) for an archive holding one image whose archive does not name it fully]:IMAGE:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
'*::files -- Archives to import:_files' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__image__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-image-help-command-$line[1]:"
        case $line[1] in
            (import)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(artifact)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__artifact_commands" \
"*::: :->artifact" \
&& ret=0

    case $state in
    (artifact)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-artifact-command-$line[1]:"
        case $line[1] in
            (push)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
':path -- File to push:_files' \
':name -- Name in the registry, e.g. `fw/bios\:1.2` (tag `latest` if none is given):_default' \
&& ret=0
;;
(pull)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'--to=[Destination file (mode 0600), or an existing directory to put it in under the file name recorded when it was pushed]:PATH:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--force[Replace an existing file]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':name -- Name in the registry, or the reference `artifact push` printed:_default' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__artifact__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-artifact-help-command-$line[1]:"
        case $line[1] in
            (push)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(pull)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(exec)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__exec_commands" \
"*::: :->exec" \
&& ret=0

    case $state in
    (exec)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-exec-command-$line[1]:"
        case $line[1] in
            (run)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'*--var=[Template variable, \`name=value\` (repeatable). Available as \`vars.name\`]:NAME=VALUE:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--dry-run[Render and show the commands without running anything or connecting]' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':spec -- Executor spec file:_files' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__exec__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-exec-help-command-$line[1]:"
        case $line[1] in
            (run)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(os)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__os_commands" \
"*::: :->os" \
&& ret=0

    case $state in
    (os)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-os-command-$line[1]:"
        case $line[1] in
            (provision)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'*--node=[Node to act on (repeatable), as named in \`spec.nodes\`; default\: all]:NAME:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--download-only[Only download and cache the OS images, the deploy ramdisk and the package mirror, and mirror the service images; touch no node. A later provision then works with the Day-0 host offline]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(deprovision)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'*--node=[Node to act on (repeatable), as named in \`spec.nodes\`; default\: all]:NAME:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__os__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-os-help-command-$line[1]:"
        case $line[1] in
            (provision)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(deprovision)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(cluster)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__cluster_commands" \
"*::: :->cluster" \
&& ret=0

    case $state in
    (cluster)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-cluster-command-$line[1]:"
        case $line[1] in
            (build)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'--download-only[Only download and cache the provider'\''s artifacts and mirror its images (the KIND node image too); touch no node. A later build then works with the Day-0 host offline]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(join)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'*--node=[Node to join (repeatable), as named in \`spec.nodes\`]:NAME:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(remove)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'*--node=[Node to remove (repeatable); it must still be listed in \`spec.nodes\`]:NAME:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(snapshot)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'--to=[New file, or an existing directory to put it in; default\: \`.kiti/snapshots\`]:PATH:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(restore)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'--force[Really replace the state of the cluster]' \
'--other-cluster[Accept a snapshot of another cluster, or one without its \`.json\`]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
':snapshot -- File written by `cluster snapshot`, with its `.json` next to it:_files' \
&& ret=0
;;
(kubeconfig)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'(--merge)--export=[Write the kubeconfig to PATH (replaced, mode 0600)]:PATH:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--merge[Merge it into the first file of \`\$KUBECONFIG\`, else \`~/.kube/config\`, and make it the current context; other contexts are kept]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(join-command)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'--node=[Name the node registers with; its host name when omitted]:NAME:_default' \
'--ttl-hours=[Hours the kubeadm bootstrap token stays valid (with \`--control-plane\` at most 2\: the uploaded certificates expire then)]:HOURS:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--control-plane[Join as a control-plane node (etcd member) instead of a worker]' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (kubeadm \`--control-plane\` connects to a control plane)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__cluster__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-cluster-help-command-$line[1]:"
        case $line[1] in
            (build)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(join)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(remove)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(snapshot)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(restore)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(kubeconfig)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(join-command)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(service)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__service_commands" \
"*::: :->service" \
&& ret=0

    case $state in
    (service)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-service-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(build)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(deploy)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--dry-run[Validate against the cluster (server-side dry run); change nothing]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(remove)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':name -- Service name:_default' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__service__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-service-help-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(build)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(deploy)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(remove)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(catalog)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__catalog_commands" \
"*::: :->catalog" \
&& ret=0

    case $state in
    (catalog)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-catalog-command-$line[1]:"
        case $line[1] in
            (pin)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
':repo -- Helm repository URL (the directory holding `index.yaml`):_default' \
':chart -- Chart name:_default' \
':chart_version -- Chart version:_default' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__catalog__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-catalog-help-command-$line[1]:"
        case $line[1] in
            (pin)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(workflow)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__workflow_commands" \
"*::: :->workflow" \
&& ret=0

    case $state in
    (workflow)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-workflow-command-$line[1]:"
        case $line[1] in
            (run)
_arguments "${_arguments_options[@]}" : \
'-k+[Kit the workflow runs for; its directory is the workspace. Without it, the current directory is the workspace]:KIT:_files' \
'--kit=[Kit the workflow runs for; its directory is the workspace. Without it, the current directory is the workspace]:KIT:_files' \
'*--var=[Workflow input, \`name=value\` (repeatable). Available as \`vars.name\`]:NAME=VALUE:_default' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--dry-run[Show the plan (order, parallel groups, reusable steps) and stop]' \
'--fresh[Ignore results of earlier runs and run every step]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':file -- Workflow file:_files' \
&& ret=0
;;
(validate)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':file -- Workflow file:_files' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__workflow__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-workflow-help-command-$line[1]:"
        case $line[1] in
            (run)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(validate)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(plugin)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__plugin_commands" \
"*::: :->plugin" \
&& ret=0

    case $state in
    (plugin)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-plugin-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
'-w+[Also load the external plugins declared in this workflow]:WORKFLOW:_files' \
'--workflow=[Also load the external plugins declared in this workflow]:WORKFLOW:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(show)
_arguments "${_arguments_options[@]}" : \
'-w+[Also load the external plugins declared in this workflow]:WORKFLOW:_files' \
'--workflow=[Also load the external plugins declared in this workflow]:WORKFLOW:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':name -- Plugin name, e.g. `core.download`:_default' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__plugin__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-plugin-help-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(show)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(kit)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__kit_commands" \
"*::: :->kit" \
&& ret=0

    case $state in
    (kit)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-kit-command-$line[1]:"
        case $line[1] in
            (validate)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--strict[Treat warnings as errors]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
'::file -- Path to the kit file:_files' \
&& ret=0
;;
(render)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'--strict[Treat warnings as errors]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
'::file -- Path to the kit file:_files' \
&& ret=0
;;
(schema)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__kit__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-kit-help-command-$line[1]:"
        case $line[1] in
            (validate)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(render)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(schema)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(doctor)
_arguments "${_arguments_options[@]}" : \
'-k+[Kit to check as well; without it only the host is checked]:KIT:_files' \
'--kit=[Kit to check as well; without it only the host is checked]:KIT:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(status)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(pki)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
":: :_kiti__subcmd__pki_commands" \
"*::: :->pki" \
&& ret=0

    case $state in
    (pki)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-pki-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(rotate)
_arguments "${_arguments_options[@]}" : \
'-k+[Path to the kit file]:FILE:_files' \
'--kit=[Path to the kit file]:FILE:_files' \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'(--finish)--ca[Replace the CA\: with the kit'\''s \`spec.host.pki.ca\` when set, else a newly generated one]' \
'--finish[End the rotation\: drop the previous generation and stop trusting the previous CA. Refused while a certificate still needs it]' \
'--force[With \`--finish\`\: even when certificates still need the previous CA]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help (see more with '\''--help'\'')]' \
'--help[Print help (see more with '\''--help'\'')]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__pki__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-pki-help-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(rotate)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
;;
(version)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(completion)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'--log-file=[Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default\: \`.kiti/logs/kiti.log\` of the kit'\''s workspace when it exists; \`off\` disables it]:PATH:_files' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'--no-log-file[Write no log file, not even the workspace'\''s (wins over \`--log-file\`)]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
':shell:(bash elvish fish powershell zsh)' \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help_commands" \
"*::: :->help" \
&& ret=0

    case $state in
    (help)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-command-$line[1]:"
        case $line[1] in
            (init)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(deinit)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(image)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__image_commands" \
"*::: :->image" \
&& ret=0

    case $state in
    (image)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-image-command-$line[1]:"
        case $line[1] in
            (import)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(artifact)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__artifact_commands" \
"*::: :->artifact" \
&& ret=0

    case $state in
    (artifact)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-artifact-command-$line[1]:"
        case $line[1] in
            (push)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(pull)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(exec)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__exec_commands" \
"*::: :->exec" \
&& ret=0

    case $state in
    (exec)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-exec-command-$line[1]:"
        case $line[1] in
            (run)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(os)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__os_commands" \
"*::: :->os" \
&& ret=0

    case $state in
    (os)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-os-command-$line[1]:"
        case $line[1] in
            (provision)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(deprovision)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(cluster)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__cluster_commands" \
"*::: :->cluster" \
&& ret=0

    case $state in
    (cluster)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-cluster-command-$line[1]:"
        case $line[1] in
            (build)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(join)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(remove)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(snapshot)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(restore)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(kubeconfig)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(join-command)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(service)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__service_commands" \
"*::: :->service" \
&& ret=0

    case $state in
    (service)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-service-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(build)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(deploy)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(remove)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(catalog)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__catalog_commands" \
"*::: :->catalog" \
&& ret=0

    case $state in
    (catalog)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-catalog-command-$line[1]:"
        case $line[1] in
            (pin)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(workflow)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__workflow_commands" \
"*::: :->workflow" \
&& ret=0

    case $state in
    (workflow)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-workflow-command-$line[1]:"
        case $line[1] in
            (run)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(validate)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(plugin)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__plugin_commands" \
"*::: :->plugin" \
&& ret=0

    case $state in
    (plugin)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-plugin-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(show)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(kit)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__kit_commands" \
"*::: :->kit" \
&& ret=0

    case $state in
    (kit)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-kit-command-$line[1]:"
        case $line[1] in
            (validate)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(render)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(schema)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(doctor)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(status)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(pki)
_arguments "${_arguments_options[@]}" : \
":: :_kiti__subcmd__help__subcmd__pki_commands" \
"*::: :->pki" \
&& ret=0

    case $state in
    (pki)
        words=($line[1] "${words[@]}")
        (( CURRENT += 1 ))
        curcontext="${curcontext%:*:*}:kiti-help-pki-command-$line[1]:"
        case $line[1] in
            (list)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(rotate)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
(version)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(completion)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
(help)
_arguments "${_arguments_options[@]}" : \
&& ret=0
;;
        esac
    ;;
esac
;;
        esac
    ;;
esac
}

(( $+functions[_kiti_commands] )) ||
_kiti_commands() {
    local commands; commands=(
'init:Prepare the Day-0 host\: workspace, PKI and local registry' \
'deinit:Remove what \`init\` started on the Day-0 host' \
'image:Put images into the Day-0 registry' \
'artifact:Keep files (firmware, models, disk images) in the Day-0 registry' \
'exec:Run executor specs on the Day-0 host and the kit'\''s nodes' \
'os:Install and remove the operating system of bare-metal nodes' \
'cluster:Build and remove the kit'\''s Kubernetes cluster' \
'service:Install and remove services on the cluster' \
'catalog:Work with service catalogs' \
'workflow:Run and inspect workflows' \
'plugin:Inspect the available workflow plugins' \
'kit:Work with kit files' \
'doctor:Check that the Day-0 host and the kit are ready; changes nothing' \
'status:Show what exists now\: Day-0 host, OS, cluster, services, workflows' \
'pki:Inspect and rotate the workspace certificates' \
'version:Print version information' \
'completion:Generate shell completions' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact_commands] )) ||
_kiti__subcmd__artifact_commands() {
    local commands; commands=(
'push:Push a file into the Day-0 registry as an OCI artifact' \
'pull:Download a file pushed with \`artifact push\`, verified against its size and digest' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti artifact commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact__subcmd__help_commands] )) ||
_kiti__subcmd__artifact__subcmd__help_commands() {
    local commands; commands=(
'push:Push a file into the Day-0 registry as an OCI artifact' \
'pull:Download a file pushed with \`artifact push\`, verified against its size and digest' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti artifact help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__artifact__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti artifact help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact__subcmd__help__subcmd__pull_commands] )) ||
_kiti__subcmd__artifact__subcmd__help__subcmd__pull_commands() {
    local commands; commands=()
    _describe -t commands 'kiti artifact help pull commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact__subcmd__help__subcmd__push_commands] )) ||
_kiti__subcmd__artifact__subcmd__help__subcmd__push_commands() {
    local commands; commands=()
    _describe -t commands 'kiti artifact help push commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact__subcmd__pull_commands] )) ||
_kiti__subcmd__artifact__subcmd__pull_commands() {
    local commands; commands=()
    _describe -t commands 'kiti artifact pull commands' commands "$@"
}
(( $+functions[_kiti__subcmd__artifact__subcmd__push_commands] )) ||
_kiti__subcmd__artifact__subcmd__push_commands() {
    local commands; commands=()
    _describe -t commands 'kiti artifact push commands' commands "$@"
}
(( $+functions[_kiti__subcmd__catalog_commands] )) ||
_kiti__subcmd__catalog_commands() {
    local commands; commands=(
'pin:Pin a chart of a Helm repository\: download it, check it and print a catalog entry with its URL and sha256 digest' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti catalog commands' commands "$@"
}
(( $+functions[_kiti__subcmd__catalog__subcmd__help_commands] )) ||
_kiti__subcmd__catalog__subcmd__help_commands() {
    local commands; commands=(
'pin:Pin a chart of a Helm repository\: download it, check it and print a catalog entry with its URL and sha256 digest' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti catalog help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__catalog__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__catalog__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti catalog help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__catalog__subcmd__help__subcmd__pin_commands] )) ||
_kiti__subcmd__catalog__subcmd__help__subcmd__pin_commands() {
    local commands; commands=()
    _describe -t commands 'kiti catalog help pin commands' commands "$@"
}
(( $+functions[_kiti__subcmd__catalog__subcmd__pin_commands] )) ||
_kiti__subcmd__catalog__subcmd__pin_commands() {
    local commands; commands=()
    _describe -t commands 'kiti catalog pin commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster_commands] )) ||
_kiti__subcmd__cluster_commands() {
    local commands; commands=(
'build:Create the cluster, or bring it to the kit (install and join missing nodes)' \
'join:Install and join the named nodes of the kit' \
'remove:Delete the cluster, or with \`--node\` drain, delete and clean up single nodes' \
'snapshot:Save a snapshot of the cluster'\''s etcd (kubeadm, RKE2)' \
'restore:Replace the cluster'\''s state with a snapshot (kubeadm with one control plane)' \
'kubeconfig:Print the path of the cluster'\''s admin kubeconfig, or export it' \
'join-command:Print what a node kiti does not install needs to join the cluster' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti cluster commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__build_commands] )) ||
_kiti__subcmd__cluster__subcmd__build_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster build commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help_commands] )) ||
_kiti__subcmd__cluster__subcmd__help_commands() {
    local commands; commands=(
'build:Create the cluster, or bring it to the kit (install and join missing nodes)' \
'join:Install and join the named nodes of the kit' \
'remove:Delete the cluster, or with \`--node\` drain, delete and clean up single nodes' \
'snapshot:Save a snapshot of the cluster'\''s etcd (kubeadm, RKE2)' \
'restore:Replace the cluster'\''s state with a snapshot (kubeadm with one control plane)' \
'kubeconfig:Print the path of the cluster'\''s admin kubeconfig, or export it' \
'join-command:Print what a node kiti does not install needs to join the cluster' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti cluster help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__build_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__build_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help build commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__join_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__join_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help join commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__join-command_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__join-command_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help join-command commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__kubeconfig_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__kubeconfig_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help kubeconfig commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__remove_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__remove_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help remove commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__restore_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__restore_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help restore commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__help__subcmd__snapshot_commands] )) ||
_kiti__subcmd__cluster__subcmd__help__subcmd__snapshot_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster help snapshot commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__join_commands] )) ||
_kiti__subcmd__cluster__subcmd__join_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster join commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__join-command_commands] )) ||
_kiti__subcmd__cluster__subcmd__join-command_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster join-command commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__kubeconfig_commands] )) ||
_kiti__subcmd__cluster__subcmd__kubeconfig_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster kubeconfig commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__remove_commands] )) ||
_kiti__subcmd__cluster__subcmd__remove_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster remove commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__restore_commands] )) ||
_kiti__subcmd__cluster__subcmd__restore_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster restore commands' commands "$@"
}
(( $+functions[_kiti__subcmd__cluster__subcmd__snapshot_commands] )) ||
_kiti__subcmd__cluster__subcmd__snapshot_commands() {
    local commands; commands=()
    _describe -t commands 'kiti cluster snapshot commands' commands "$@"
}
(( $+functions[_kiti__subcmd__completion_commands] )) ||
_kiti__subcmd__completion_commands() {
    local commands; commands=()
    _describe -t commands 'kiti completion commands' commands "$@"
}
(( $+functions[_kiti__subcmd__deinit_commands] )) ||
_kiti__subcmd__deinit_commands() {
    local commands; commands=()
    _describe -t commands 'kiti deinit commands' commands "$@"
}
(( $+functions[_kiti__subcmd__doctor_commands] )) ||
_kiti__subcmd__doctor_commands() {
    local commands; commands=()
    _describe -t commands 'kiti doctor commands' commands "$@"
}
(( $+functions[_kiti__subcmd__exec_commands] )) ||
_kiti__subcmd__exec_commands() {
    local commands; commands=(
'run:Run an executor spec' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti exec commands' commands "$@"
}
(( $+functions[_kiti__subcmd__exec__subcmd__help_commands] )) ||
_kiti__subcmd__exec__subcmd__help_commands() {
    local commands; commands=(
'run:Run an executor spec' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti exec help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__exec__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__exec__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti exec help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__exec__subcmd__help__subcmd__run_commands] )) ||
_kiti__subcmd__exec__subcmd__help__subcmd__run_commands() {
    local commands; commands=()
    _describe -t commands 'kiti exec help run commands' commands "$@"
}
(( $+functions[_kiti__subcmd__exec__subcmd__run_commands] )) ||
_kiti__subcmd__exec__subcmd__run_commands() {
    local commands; commands=()
    _describe -t commands 'kiti exec run commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help_commands] )) ||
_kiti__subcmd__help_commands() {
    local commands; commands=(
'init:Prepare the Day-0 host\: workspace, PKI and local registry' \
'deinit:Remove what \`init\` started on the Day-0 host' \
'image:Put images into the Day-0 registry' \
'artifact:Keep files (firmware, models, disk images) in the Day-0 registry' \
'exec:Run executor specs on the Day-0 host and the kit'\''s nodes' \
'os:Install and remove the operating system of bare-metal nodes' \
'cluster:Build and remove the kit'\''s Kubernetes cluster' \
'service:Install and remove services on the cluster' \
'catalog:Work with service catalogs' \
'workflow:Run and inspect workflows' \
'plugin:Inspect the available workflow plugins' \
'kit:Work with kit files' \
'doctor:Check that the Day-0 host and the kit are ready; changes nothing' \
'status:Show what exists now\: Day-0 host, OS, cluster, services, workflows' \
'pki:Inspect and rotate the workspace certificates' \
'version:Print version information' \
'completion:Generate shell completions' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__artifact_commands] )) ||
_kiti__subcmd__help__subcmd__artifact_commands() {
    local commands; commands=(
'push:Push a file into the Day-0 registry as an OCI artifact' \
'pull:Download a file pushed with \`artifact push\`, verified against its size and digest' \
    )
    _describe -t commands 'kiti help artifact commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__artifact__subcmd__pull_commands] )) ||
_kiti__subcmd__help__subcmd__artifact__subcmd__pull_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help artifact pull commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__artifact__subcmd__push_commands] )) ||
_kiti__subcmd__help__subcmd__artifact__subcmd__push_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help artifact push commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__catalog_commands] )) ||
_kiti__subcmd__help__subcmd__catalog_commands() {
    local commands; commands=(
'pin:Pin a chart of a Helm repository\: download it, check it and print a catalog entry with its URL and sha256 digest' \
    )
    _describe -t commands 'kiti help catalog commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__catalog__subcmd__pin_commands] )) ||
_kiti__subcmd__help__subcmd__catalog__subcmd__pin_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help catalog pin commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster_commands] )) ||
_kiti__subcmd__help__subcmd__cluster_commands() {
    local commands; commands=(
'build:Create the cluster, or bring it to the kit (install and join missing nodes)' \
'join:Install and join the named nodes of the kit' \
'remove:Delete the cluster, or with \`--node\` drain, delete and clean up single nodes' \
'snapshot:Save a snapshot of the cluster'\''s etcd (kubeadm, RKE2)' \
'restore:Replace the cluster'\''s state with a snapshot (kubeadm with one control plane)' \
'kubeconfig:Print the path of the cluster'\''s admin kubeconfig, or export it' \
'join-command:Print what a node kiti does not install needs to join the cluster' \
    )
    _describe -t commands 'kiti help cluster commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__build_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__build_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster build commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__join_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__join_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster join commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__join-command_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__join-command_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster join-command commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__kubeconfig_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__kubeconfig_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster kubeconfig commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__remove_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__remove_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster remove commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__restore_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__restore_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster restore commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__cluster__subcmd__snapshot_commands] )) ||
_kiti__subcmd__help__subcmd__cluster__subcmd__snapshot_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help cluster snapshot commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__completion_commands] )) ||
_kiti__subcmd__help__subcmd__completion_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help completion commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__deinit_commands] )) ||
_kiti__subcmd__help__subcmd__deinit_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help deinit commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__doctor_commands] )) ||
_kiti__subcmd__help__subcmd__doctor_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help doctor commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__exec_commands] )) ||
_kiti__subcmd__help__subcmd__exec_commands() {
    local commands; commands=(
'run:Run an executor spec' \
    )
    _describe -t commands 'kiti help exec commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__exec__subcmd__run_commands] )) ||
_kiti__subcmd__help__subcmd__exec__subcmd__run_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help exec run commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__image_commands] )) ||
_kiti__subcmd__help__subcmd__image_commands() {
    local commands; commands=(
'import:Import \`docker save\` tarballs, OCI layouts (directories or tarballs) and images of the local Docker or Podman into the Day-0 registry, where nodes pull them from' \
    )
    _describe -t commands 'kiti help image commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__image__subcmd__import_commands] )) ||
_kiti__subcmd__help__subcmd__image__subcmd__import_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help image import commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__init_commands] )) ||
_kiti__subcmd__help__subcmd__init_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help init commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__kit_commands] )) ||
_kiti__subcmd__help__subcmd__kit_commands() {
    local commands; commands=(
'validate:Load a kit (with imports) and report every problem found' \
'render:Print the fully merged kit, secrets redacted' \
'schema:Print the JSON Schema of the kit format' \
    )
    _describe -t commands 'kiti help kit commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__kit__subcmd__render_commands] )) ||
_kiti__subcmd__help__subcmd__kit__subcmd__render_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help kit render commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__kit__subcmd__schema_commands] )) ||
_kiti__subcmd__help__subcmd__kit__subcmd__schema_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help kit schema commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__kit__subcmd__validate_commands] )) ||
_kiti__subcmd__help__subcmd__kit__subcmd__validate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help kit validate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__os_commands] )) ||
_kiti__subcmd__help__subcmd__os_commands() {
    local commands; commands=(
'provision:Network-boot the nodes and write \`spec.os.image\`; provisioned nodes are left alone' \
'deprovision:Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left' \
    )
    _describe -t commands 'kiti help os commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__os__subcmd__deprovision_commands] )) ||
_kiti__subcmd__help__subcmd__os__subcmd__deprovision_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help os deprovision commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__os__subcmd__provision_commands] )) ||
_kiti__subcmd__help__subcmd__os__subcmd__provision_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help os provision commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__pki_commands] )) ||
_kiti__subcmd__help__subcmd__pki_commands() {
    local commands; commands=(
'list:List the CA and every certificate bundle with its expiry and the CA that signed it; during a rotation, the previous generation too' \
'rotate:Begin a rotation\: every certificate is reissued (with \`--ca\`\: from a new CA) when what uses it is next deployed. Without \`--ca\` the local registry is restarted with its new one right away; with it, by \`kiti init\` once \`kiti cluster build\` made nodes trust the new CA' \
    )
    _describe -t commands 'kiti help pki commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__pki__subcmd__list_commands] )) ||
_kiti__subcmd__help__subcmd__pki__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help pki list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__pki__subcmd__rotate_commands] )) ||
_kiti__subcmd__help__subcmd__pki__subcmd__rotate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help pki rotate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__plugin_commands] )) ||
_kiti__subcmd__help__subcmd__plugin_commands() {
    local commands; commands=(
'list:List plugins\: the built-ins, plus a workflow'\''s external plugins' \
'show:Show a plugin'\''s input and output schema and where it comes from' \
    )
    _describe -t commands 'kiti help plugin commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__plugin__subcmd__list_commands] )) ||
_kiti__subcmd__help__subcmd__plugin__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help plugin list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__plugin__subcmd__show_commands] )) ||
_kiti__subcmd__help__subcmd__plugin__subcmd__show_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help plugin show commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__service_commands] )) ||
_kiti__subcmd__help__subcmd__service_commands() {
    local commands; commands=(
'list:Catalog services, what the kit selects, and what is installed' \
'build:Fetch charts and mirror every image into the Day-0 registry' \
'deploy:Install or upgrade the selected services; remove deselected ones' \
'remove:Uninstall one service' \
    )
    _describe -t commands 'kiti help service commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__service__subcmd__build_commands] )) ||
_kiti__subcmd__help__subcmd__service__subcmd__build_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help service build commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__service__subcmd__deploy_commands] )) ||
_kiti__subcmd__help__subcmd__service__subcmd__deploy_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help service deploy commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__service__subcmd__list_commands] )) ||
_kiti__subcmd__help__subcmd__service__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help service list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__service__subcmd__remove_commands] )) ||
_kiti__subcmd__help__subcmd__service__subcmd__remove_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help service remove commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__status_commands] )) ||
_kiti__subcmd__help__subcmd__status_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help status commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__version_commands] )) ||
_kiti__subcmd__help__subcmd__version_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help version commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__workflow_commands] )) ||
_kiti__subcmd__help__subcmd__workflow_commands() {
    local commands; commands=(
'run:Run a workflow; completed steps with unchanged input are reused' \
'validate:Check a workflow without running it' \
    )
    _describe -t commands 'kiti help workflow commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__workflow__subcmd__run_commands] )) ||
_kiti__subcmd__help__subcmd__workflow__subcmd__run_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help workflow run commands' commands "$@"
}
(( $+functions[_kiti__subcmd__help__subcmd__workflow__subcmd__validate_commands] )) ||
_kiti__subcmd__help__subcmd__workflow__subcmd__validate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help workflow validate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__image_commands] )) ||
_kiti__subcmd__image_commands() {
    local commands; commands=(
'import:Import \`docker save\` tarballs, OCI layouts (directories or tarballs) and images of the local Docker or Podman into the Day-0 registry, where nodes pull them from' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti image commands' commands "$@"
}
(( $+functions[_kiti__subcmd__image__subcmd__help_commands] )) ||
_kiti__subcmd__image__subcmd__help_commands() {
    local commands; commands=(
'import:Import \`docker save\` tarballs, OCI layouts (directories or tarballs) and images of the local Docker or Podman into the Day-0 registry, where nodes pull them from' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti image help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__image__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__image__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti image help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__image__subcmd__help__subcmd__import_commands] )) ||
_kiti__subcmd__image__subcmd__help__subcmd__import_commands() {
    local commands; commands=()
    _describe -t commands 'kiti image help import commands' commands "$@"
}
(( $+functions[_kiti__subcmd__image__subcmd__import_commands] )) ||
_kiti__subcmd__image__subcmd__import_commands() {
    local commands; commands=()
    _describe -t commands 'kiti image import commands' commands "$@"
}
(( $+functions[_kiti__subcmd__init_commands] )) ||
_kiti__subcmd__init_commands() {
    local commands; commands=()
    _describe -t commands 'kiti init commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit_commands] )) ||
_kiti__subcmd__kit_commands() {
    local commands; commands=(
'validate:Load a kit (with imports) and report every problem found' \
'render:Print the fully merged kit, secrets redacted' \
'schema:Print the JSON Schema of the kit format' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti kit commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__help_commands] )) ||
_kiti__subcmd__kit__subcmd__help_commands() {
    local commands; commands=(
'validate:Load a kit (with imports) and report every problem found' \
'render:Print the fully merged kit, secrets redacted' \
'schema:Print the JSON Schema of the kit format' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti kit help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__kit__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__help__subcmd__render_commands] )) ||
_kiti__subcmd__kit__subcmd__help__subcmd__render_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit help render commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__help__subcmd__schema_commands] )) ||
_kiti__subcmd__kit__subcmd__help__subcmd__schema_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit help schema commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__help__subcmd__validate_commands] )) ||
_kiti__subcmd__kit__subcmd__help__subcmd__validate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit help validate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__render_commands] )) ||
_kiti__subcmd__kit__subcmd__render_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit render commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__schema_commands] )) ||
_kiti__subcmd__kit__subcmd__schema_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit schema commands' commands "$@"
}
(( $+functions[_kiti__subcmd__kit__subcmd__validate_commands] )) ||
_kiti__subcmd__kit__subcmd__validate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti kit validate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os_commands] )) ||
_kiti__subcmd__os_commands() {
    local commands; commands=(
'provision:Network-boot the nodes and write \`spec.os.image\`; provisioned nodes are left alone' \
'deprovision:Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti os commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os__subcmd__deprovision_commands] )) ||
_kiti__subcmd__os__subcmd__deprovision_commands() {
    local commands; commands=()
    _describe -t commands 'kiti os deprovision commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os__subcmd__help_commands] )) ||
_kiti__subcmd__os__subcmd__help_commands() {
    local commands; commands=(
'provision:Network-boot the nodes and write \`spec.os.image\`; provisioned nodes are left alone' \
'deprovision:Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti os help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os__subcmd__help__subcmd__deprovision_commands] )) ||
_kiti__subcmd__os__subcmd__help__subcmd__deprovision_commands() {
    local commands; commands=()
    _describe -t commands 'kiti os help deprovision commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__os__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti os help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os__subcmd__help__subcmd__provision_commands] )) ||
_kiti__subcmd__os__subcmd__help__subcmd__provision_commands() {
    local commands; commands=()
    _describe -t commands 'kiti os help provision commands' commands "$@"
}
(( $+functions[_kiti__subcmd__os__subcmd__provision_commands] )) ||
_kiti__subcmd__os__subcmd__provision_commands() {
    local commands; commands=()
    _describe -t commands 'kiti os provision commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki_commands] )) ||
_kiti__subcmd__pki_commands() {
    local commands; commands=(
'list:List the CA and every certificate bundle with its expiry and the CA that signed it; during a rotation, the previous generation too' \
'rotate:Begin a rotation\: every certificate is reissued (with \`--ca\`\: from a new CA) when what uses it is next deployed. Without \`--ca\` the local registry is restarted with its new one right away; with it, by \`kiti init\` once \`kiti cluster build\` made nodes trust the new CA' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti pki commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki__subcmd__help_commands] )) ||
_kiti__subcmd__pki__subcmd__help_commands() {
    local commands; commands=(
'list:List the CA and every certificate bundle with its expiry and the CA that signed it; during a rotation, the previous generation too' \
'rotate:Begin a rotation\: every certificate is reissued (with \`--ca\`\: from a new CA) when what uses it is next deployed. Without \`--ca\` the local registry is restarted with its new one right away; with it, by \`kiti init\` once \`kiti cluster build\` made nodes trust the new CA' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti pki help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__pki__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti pki help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki__subcmd__help__subcmd__list_commands] )) ||
_kiti__subcmd__pki__subcmd__help__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti pki help list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki__subcmd__help__subcmd__rotate_commands] )) ||
_kiti__subcmd__pki__subcmd__help__subcmd__rotate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti pki help rotate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki__subcmd__list_commands] )) ||
_kiti__subcmd__pki__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti pki list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__pki__subcmd__rotate_commands] )) ||
_kiti__subcmd__pki__subcmd__rotate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti pki rotate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin_commands] )) ||
_kiti__subcmd__plugin_commands() {
    local commands; commands=(
'list:List plugins\: the built-ins, plus a workflow'\''s external plugins' \
'show:Show a plugin'\''s input and output schema and where it comes from' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti plugin commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin__subcmd__help_commands] )) ||
_kiti__subcmd__plugin__subcmd__help_commands() {
    local commands; commands=(
'list:List plugins\: the built-ins, plus a workflow'\''s external plugins' \
'show:Show a plugin'\''s input and output schema and where it comes from' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti plugin help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__plugin__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti plugin help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin__subcmd__help__subcmd__list_commands] )) ||
_kiti__subcmd__plugin__subcmd__help__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti plugin help list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin__subcmd__help__subcmd__show_commands] )) ||
_kiti__subcmd__plugin__subcmd__help__subcmd__show_commands() {
    local commands; commands=()
    _describe -t commands 'kiti plugin help show commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin__subcmd__list_commands] )) ||
_kiti__subcmd__plugin__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti plugin list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__plugin__subcmd__show_commands] )) ||
_kiti__subcmd__plugin__subcmd__show_commands() {
    local commands; commands=()
    _describe -t commands 'kiti plugin show commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service_commands] )) ||
_kiti__subcmd__service_commands() {
    local commands; commands=(
'list:Catalog services, what the kit selects, and what is installed' \
'build:Fetch charts and mirror every image into the Day-0 registry' \
'deploy:Install or upgrade the selected services; remove deselected ones' \
'remove:Uninstall one service' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti service commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__build_commands] )) ||
_kiti__subcmd__service__subcmd__build_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service build commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__deploy_commands] )) ||
_kiti__subcmd__service__subcmd__deploy_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service deploy commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__help_commands] )) ||
_kiti__subcmd__service__subcmd__help_commands() {
    local commands; commands=(
'list:Catalog services, what the kit selects, and what is installed' \
'build:Fetch charts and mirror every image into the Day-0 registry' \
'deploy:Install or upgrade the selected services; remove deselected ones' \
'remove:Uninstall one service' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti service help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__help__subcmd__build_commands] )) ||
_kiti__subcmd__service__subcmd__help__subcmd__build_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service help build commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__help__subcmd__deploy_commands] )) ||
_kiti__subcmd__service__subcmd__help__subcmd__deploy_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service help deploy commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__service__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__help__subcmd__list_commands] )) ||
_kiti__subcmd__service__subcmd__help__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service help list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__help__subcmd__remove_commands] )) ||
_kiti__subcmd__service__subcmd__help__subcmd__remove_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service help remove commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__list_commands] )) ||
_kiti__subcmd__service__subcmd__list_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service list commands' commands "$@"
}
(( $+functions[_kiti__subcmd__service__subcmd__remove_commands] )) ||
_kiti__subcmd__service__subcmd__remove_commands() {
    local commands; commands=()
    _describe -t commands 'kiti service remove commands' commands "$@"
}
(( $+functions[_kiti__subcmd__status_commands] )) ||
_kiti__subcmd__status_commands() {
    local commands; commands=()
    _describe -t commands 'kiti status commands' commands "$@"
}
(( $+functions[_kiti__subcmd__version_commands] )) ||
_kiti__subcmd__version_commands() {
    local commands; commands=()
    _describe -t commands 'kiti version commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow_commands] )) ||
_kiti__subcmd__workflow_commands() {
    local commands; commands=(
'run:Run a workflow; completed steps with unchanged input are reused' \
'validate:Check a workflow without running it' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti workflow commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow__subcmd__help_commands] )) ||
_kiti__subcmd__workflow__subcmd__help_commands() {
    local commands; commands=(
'run:Run a workflow; completed steps with unchanged input are reused' \
'validate:Check a workflow without running it' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti workflow help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__workflow__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti workflow help help commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow__subcmd__help__subcmd__run_commands] )) ||
_kiti__subcmd__workflow__subcmd__help__subcmd__run_commands() {
    local commands; commands=()
    _describe -t commands 'kiti workflow help run commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow__subcmd__help__subcmd__validate_commands] )) ||
_kiti__subcmd__workflow__subcmd__help__subcmd__validate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti workflow help validate commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow__subcmd__run_commands] )) ||
_kiti__subcmd__workflow__subcmd__run_commands() {
    local commands; commands=()
    _describe -t commands 'kiti workflow run commands' commands "$@"
}
(( $+functions[_kiti__subcmd__workflow__subcmd__validate_commands] )) ||
_kiti__subcmd__workflow__subcmd__validate_commands() {
    local commands; commands=()
    _describe -t commands 'kiti workflow validate commands' commands "$@"
}

if [ "$funcstack[1]" = "_kiti" ]; then
    _kiti "$@"
else
    compdef _kiti kiti
fi
