# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_kiti_global_optspecs
    string join \n v/verbose q/quiet o/output= log-file= no-log-file h/help V/version
end

function __fish_kiti_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_kiti_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_kiti_using_subcommand
    set -l cmd (__fish_kiti_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c kiti -n "__fish_kiti_needs_command" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_needs_command" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_needs_command" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_needs_command" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_needs_command" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_needs_command" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "init" -d 'Prepare the Day-0 host: workspace, PKI and local registry'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "deinit" -d 'Remove what `init` started on the Day-0 host'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "image" -d 'Put images into the Day-0 registry'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "artifact" -d 'Keep files (firmware, models, disk images) in the Day-0 registry'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "exec" -d 'Run executor specs on the Day-0 host and the kit\'s nodes'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "os" -d 'Install and remove the operating system of bare-metal nodes'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "cluster" -d 'Build and remove the kit\'s Kubernetes cluster'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "service" -d 'Install and remove services on the cluster'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "catalog" -d 'Work with service catalogs'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "workflow" -d 'Run and inspect workflows'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "plugin" -d 'Inspect the available workflow plugins'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "kit" -d 'Work with kit files'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "doctor" -d 'Check that the Day-0 host and the kit are ready; changes nothing'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "status" -d 'Show what exists now: Day-0 host, OS, cluster, services, workflows'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "pki" -d 'Inspect and rotate the workspace certificates'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "version" -d 'Print version information'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "completion" -d 'Generate shell completions'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand init" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand init" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand init" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand init" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand init" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand init" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand init" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand init" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -l purge -d 'Also delete the workspace state (PKI, registry data, secrets). Refused while a cluster, a management cluster or provisioned nodes are recorded'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -l force -d 'Purge even then (their kubeconfigs, tokens and keys are lost)'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand deinit" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -f -a "import" -d 'Import `docker save` tarballs, OCI layouts (directories or tarballs) and images of the local Docker or Podman into the Day-0 registry, where nodes pull them from'
complete -c kiti -n "__fish_kiti_using_subcommand image; and not __fish_seen_subcommand_from import help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -l local -d 'Image of the local Docker or Podman store to import, e.g. `sensor:1.4.0` (repeatable)' -r
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -l name -d 'Image name (`nginx:1.27`) for an archive holding one image whose archive does not name it fully' -r
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from import" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from help" -f -a "import" -d 'Import `docker save` tarballs, OCI layouts (directories or tarballs) and images of the local Docker or Podman into the Day-0 registry, where nodes pull them from'
complete -c kiti -n "__fish_kiti_using_subcommand image; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -f -a "push" -d 'Push a file into the Day-0 registry as an OCI artifact'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -f -a "pull" -d 'Download a file pushed with `artifact push`, verified against its size and digest'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and not __fish_seen_subcommand_from push pull help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from push" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -l to -d 'Destination file (mode 0600), or an existing directory to put it in under the file name recorded when it was pushed' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -l force -d 'Replace an existing file'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from pull" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from help" -f -a "push" -d 'Push a file into the Day-0 registry as an OCI artifact'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from help" -f -a "pull" -d 'Download a file pushed with `artifact push`, verified against its size and digest'
complete -c kiti -n "__fish_kiti_using_subcommand artifact; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -f -a "run" -d 'Run an executor spec'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and not __fish_seen_subcommand_from run help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -l var -d 'Template variable, `name=value` (repeatable). Available as `vars.name`' -r
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -l dry-run -d 'Render and show the commands without running anything or connecting'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (a changed key is still rejected)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from run" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from help" -f -a "run" -d 'Run an executor spec'
complete -c kiti -n "__fish_kiti_using_subcommand exec; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -f -a "provision" -d 'Network-boot the nodes and write `spec.os.image`; provisioned nodes are left alone'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -f -a "deprovision" -d 'Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left'
complete -c kiti -n "__fish_kiti_using_subcommand os; and not __fish_seen_subcommand_from provision deprovision help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -l node -d 'Node to act on (repeatable), as named in `spec.nodes`; default: all' -r
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -l download-only -d 'Only download and cache the OS images, the deploy ramdisk and the package mirror, and mirror the service images; touch no node. A later provision then works with the Day-0 host offline'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from provision" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -l node -d 'Node to act on (repeatable), as named in `spec.nodes`; default: all' -r
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from deprovision" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from help" -f -a "provision" -d 'Network-boot the nodes and write `spec.os.image`; provisioned nodes are left alone'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from help" -f -a "deprovision" -d 'Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left'
complete -c kiti -n "__fish_kiti_using_subcommand os; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "build" -d 'Create the cluster, or bring it to the kit (install and join missing nodes)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "join" -d 'Install and join the named nodes of the kit'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "remove" -d 'Delete the cluster, or with `--node` drain, delete and clean up single nodes'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "snapshot" -d 'Save a snapshot of the cluster\'s etcd (kubeadm, RKE2)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "restore" -d 'Replace the cluster\'s state with a snapshot (kubeadm with one control plane)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "kubeconfig" -d 'Print the path of the cluster\'s admin kubeconfig, or export it'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "join-command" -d 'Print what a node kiti does not install needs to join the cluster'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and not __fish_seen_subcommand_from build join remove snapshot restore kubeconfig join-command help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (a changed key is still rejected)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -l download-only -d 'Only download and cache the provider\'s artifacts and mirror its images (the KIND node image too); touch no node. A later build then works with the Day-0 host offline'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from build" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -l node -d 'Node to join (repeatable), as named in `spec.nodes`' -r
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (a changed key is still rejected)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -l node -d 'Node to remove (repeatable); it must still be listed in `spec.nodes`' -r
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (a changed key is still rejected)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from remove" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -l to -d 'New file, or an existing directory to put it in; default: `.kiti/snapshots`' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (a changed key is still rejected)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from snapshot" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (a changed key is still rejected)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -l force -d 'Really replace the state of the cluster'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -l other-cluster -d 'Accept a snapshot of another cluster, or one without its `.json`'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from restore" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -l export -d 'Write the kubeconfig to PATH (replaced, mode 0600)' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -l merge -d 'Merge it into the first file of `$KUBECONFIG`, else `~/.kube/config`, and make it the current context; other contexts are kept'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from kubeconfig" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -l node -d 'Name the node registers with; its host name when omitted' -r
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -l ttl-hours -d 'Hours the kubeadm bootstrap token stays valid (with `--control-plane` at most 2: the uploaded certificates expire then)' -r
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -l control-plane -d 'Join as a control-plane node (etcd member) instead of a worker'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -l accept-new-host-keys -d 'Trust and record SSH host keys of nodes not yet in `known_hosts` (kubeadm `--control-plane` connects to a control plane)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from join-command" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "build" -d 'Create the cluster, or bring it to the kit (install and join missing nodes)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "join" -d 'Install and join the named nodes of the kit'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "remove" -d 'Delete the cluster, or with `--node` drain, delete and clean up single nodes'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "snapshot" -d 'Save a snapshot of the cluster\'s etcd (kubeadm, RKE2)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "restore" -d 'Replace the cluster\'s state with a snapshot (kubeadm with one control plane)'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "kubeconfig" -d 'Print the path of the cluster\'s admin kubeconfig, or export it'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "join-command" -d 'Print what a node kiti does not install needs to join the cluster'
complete -c kiti -n "__fish_kiti_using_subcommand cluster; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -f -a "list" -d 'Catalog services, what the kit selects, and what is installed'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -f -a "build" -d 'Fetch charts and mirror every image into the Day-0 registry'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -f -a "deploy" -d 'Install or upgrade the selected services; remove deselected ones'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -f -a "remove" -d 'Uninstall one service'
complete -c kiti -n "__fish_kiti_using_subcommand service; and not __fish_seen_subcommand_from list build deploy remove help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from list" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from build" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -l dry-run -d 'Validate against the cluster (server-side dry run); change nothing'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from deploy" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from remove" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "list" -d 'Catalog services, what the kit selects, and what is installed'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "build" -d 'Fetch charts and mirror every image into the Day-0 registry'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "deploy" -d 'Install or upgrade the selected services; remove deselected ones'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "remove" -d 'Uninstall one service'
complete -c kiti -n "__fish_kiti_using_subcommand service; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -f -a "pin" -d 'Pin a chart of a Helm repository: download it, check it and print a catalog entry with its URL and sha256 digest'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and not __fish_seen_subcommand_from pin help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from pin" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from help" -f -a "pin" -d 'Pin a chart of a Helm repository: download it, check it and print a catalog entry with its URL and sha256 digest'
complete -c kiti -n "__fish_kiti_using_subcommand catalog; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -f -a "run" -d 'Run a workflow; completed steps with unchanged input are reused'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -f -a "validate" -d 'Check a workflow without running it'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and not __fish_seen_subcommand_from run validate help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -s k -l kit -d 'Kit the workflow runs for; its directory is the workspace. Without it, the current directory is the workspace' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -l var -d 'Workflow input, `name=value` (repeatable). Available as `vars.name`' -r
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -l dry-run -d 'Show the plan (order, parallel groups, reusable steps) and stop'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -l fresh -d 'Ignore results of earlier runs and run every step'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from run" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from validate" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from help" -f -a "run" -d 'Run a workflow; completed steps with unchanged input are reused'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from help" -f -a "validate" -d 'Check a workflow without running it'
complete -c kiti -n "__fish_kiti_using_subcommand workflow; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -f -a "list" -d 'List plugins: the built-ins, plus a workflow\'s external plugins'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -f -a "show" -d 'Show a plugin\'s input and output schema and where it comes from'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and not __fish_seen_subcommand_from list show help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -s w -l workflow -d 'Also load the external plugins declared in this workflow' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from list" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -s w -l workflow -d 'Also load the external plugins declared in this workflow' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from show" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "list" -d 'List plugins: the built-ins, plus a workflow\'s external plugins'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "show" -d 'Show a plugin\'s input and output schema and where it comes from'
complete -c kiti -n "__fish_kiti_using_subcommand plugin; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "validate" -d 'Load a kit (with imports) and report every problem found'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "render" -d 'Print the fully merged kit, secrets redacted'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "schema" -d 'Print the JSON Schema of the kit format'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -l strict -d 'Treat warnings as errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -l strict -d 'Treat warnings as errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "validate" -d 'Load a kit (with imports) and report every problem found'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "render" -d 'Print the fully merged kit, secrets redacted'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "schema" -d 'Print the JSON Schema of the kit format'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -s k -l kit -d 'Kit to check as well; without it only the host is checked' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand doctor" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand status" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand status" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand status" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand status" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand status" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand status" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand status" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand status" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -f -a "list" -d 'List the CA and every certificate bundle with its expiry and the CA that signed it; during a rotation, the previous generation too'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -f -a "rotate" -d 'Begin a rotation: every certificate is reissued (with `--ca`: from a new CA) when what uses it is next deployed. Without `--ca` the local registry is restarted with its new one right away; with it, by `kiti init` once `kiti cluster build` made nodes trust the new CA'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and not __fish_seen_subcommand_from list rotate help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from list" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -s k -l kit -d 'Path to the kit file' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -l ca -d 'Replace the CA: with the kit\'s `spec.host.pki.ca` when set, else a newly generated one'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -l finish -d 'End the rotation: drop the previous generation and stop trusting the previous CA. Refused while a certificate still needs it'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -l force -d 'With `--finish`: even when certificates still need the previous CA'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from rotate" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from help" -f -a "list" -d 'List the CA and every certificate bundle with its expiry and the CA that signed it; during a rotation, the previous generation too'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from help" -f -a "rotate" -d 'Begin a rotation: every certificate is reissued (with `--ca`: from a new CA) when what uses it is next deployed. Without `--ca` the local registry is restarted with its new one right away; with it, by `kiti init` once `kiti cluster build` made nodes trust the new CA'
complete -c kiti -n "__fish_kiti_using_subcommand pki; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand version" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand version" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand version" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand completion" -l log-file -d 'Append the log to this file (mode 0600, no colours, with timestamps, secrets redacted) at the stderr level but at least info. Default: `.kiti/logs/kiti.log` of the kit\'s workspace when it exists; `off` disables it' -r -F
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -l no-log-file -d 'Write no log file, not even the workspace\'s (wins over `--log-file`)'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "init" -d 'Prepare the Day-0 host: workspace, PKI and local registry'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "deinit" -d 'Remove what `init` started on the Day-0 host'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "image" -d 'Put images into the Day-0 registry'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "artifact" -d 'Keep files (firmware, models, disk images) in the Day-0 registry'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "exec" -d 'Run executor specs on the Day-0 host and the kit\'s nodes'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "os" -d 'Install and remove the operating system of bare-metal nodes'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "cluster" -d 'Build and remove the kit\'s Kubernetes cluster'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "service" -d 'Install and remove services on the cluster'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "catalog" -d 'Work with service catalogs'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "workflow" -d 'Run and inspect workflows'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "plugin" -d 'Inspect the available workflow plugins'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "kit" -d 'Work with kit files'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "doctor" -d 'Check that the Day-0 host and the kit are ready; changes nothing'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "status" -d 'Show what exists now: Day-0 host, OS, cluster, services, workflows'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "pki" -d 'Inspect and rotate the workspace certificates'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "version" -d 'Print version information'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "completion" -d 'Generate shell completions'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from init deinit image artifact exec os cluster service catalog workflow plugin kit doctor status pki version completion help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from image" -f -a "import" -d 'Import `docker save` tarballs, OCI layouts (directories or tarballs) and images of the local Docker or Podman into the Day-0 registry, where nodes pull them from'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from artifact" -f -a "push" -d 'Push a file into the Day-0 registry as an OCI artifact'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from artifact" -f -a "pull" -d 'Download a file pushed with `artifact push`, verified against its size and digest'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from exec" -f -a "run" -d 'Run an executor spec'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from os" -f -a "provision" -d 'Network-boot the nodes and write `spec.os.image`; provisioned nodes are left alone'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from os" -f -a "deprovision" -d 'Undeploy the nodes (no disk wipe) and forget them; stops Ironic when none is left'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "build" -d 'Create the cluster, or bring it to the kit (install and join missing nodes)'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "join" -d 'Install and join the named nodes of the kit'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "remove" -d 'Delete the cluster, or with `--node` drain, delete and clean up single nodes'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "snapshot" -d 'Save a snapshot of the cluster\'s etcd (kubeadm, RKE2)'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "restore" -d 'Replace the cluster\'s state with a snapshot (kubeadm with one control plane)'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "kubeconfig" -d 'Print the path of the cluster\'s admin kubeconfig, or export it'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from cluster" -f -a "join-command" -d 'Print what a node kiti does not install needs to join the cluster'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "list" -d 'Catalog services, what the kit selects, and what is installed'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "build" -d 'Fetch charts and mirror every image into the Day-0 registry'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "deploy" -d 'Install or upgrade the selected services; remove deselected ones'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from service" -f -a "remove" -d 'Uninstall one service'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from catalog" -f -a "pin" -d 'Pin a chart of a Helm repository: download it, check it and print a catalog entry with its URL and sha256 digest'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from workflow" -f -a "run" -d 'Run a workflow; completed steps with unchanged input are reused'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from workflow" -f -a "validate" -d 'Check a workflow without running it'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "list" -d 'List plugins: the built-ins, plus a workflow\'s external plugins'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from plugin" -f -a "show" -d 'Show a plugin\'s input and output schema and where it comes from'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from kit" -f -a "validate" -d 'Load a kit (with imports) and report every problem found'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from kit" -f -a "render" -d 'Print the fully merged kit, secrets redacted'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from kit" -f -a "schema" -d 'Print the JSON Schema of the kit format'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from pki" -f -a "list" -d 'List the CA and every certificate bundle with its expiry and the CA that signed it; during a rotation, the previous generation too'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from pki" -f -a "rotate" -d 'Begin a rotation: every certificate is reissued (with `--ca`: from a new CA) when what uses it is next deployed. Without `--ca` the local registry is restarted with its new one right away; with it, by `kiti init` once `kiti cluster build` made nodes trust the new CA'
