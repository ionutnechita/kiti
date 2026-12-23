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
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'--purge[Also delete the workspace state (PKI, registry data, secrets)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
'-h[Print help]' \
'--help[Print help]' \
'-V[Print version]' \
'--version[Print version]' \
&& ret=0
;;
(exec)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'--dry-run[Render and show the commands without running anything or connecting]' \
'--accept-new-host-keys[Trust and record SSH host keys of nodes not yet in \`known_hosts\` (a changed key is still rejected)]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
(kit)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'--strict[Treat warnings as errors]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'--strict[Treat warnings as errors]' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
(version)
_arguments "${_arguments_options[@]}" : \
'-o+[Output format for command results]:OUTPUT:(text json)' \
'--output=[Output format for command results]:OUTPUT:(text json)' \
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'*-v[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'*--verbose[Increase log verbosity (-v info, -vv debug, -vvv trace)]' \
'(-v --verbose)-q[Only log errors]' \
'(-v --verbose)--quiet[Only log errors]' \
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
'exec:Run executor specs on the Day-0 host and the kit'\''s nodes' \
'kit:Work with kit files' \
'version:Print version information' \
'completion:Generate shell completions' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti commands' commands "$@"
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
'exec:Run executor specs on the Day-0 host and the kit'\''s nodes' \
'kit:Work with kit files' \
'version:Print version information' \
'completion:Generate shell completions' \
'help:Print this message or the help of the given subcommand(s)' \
    )
    _describe -t commands 'kiti help commands' commands "$@"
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
(( $+functions[_kiti__subcmd__help__subcmd__version_commands] )) ||
_kiti__subcmd__help__subcmd__version_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help version commands' commands "$@"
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
(( $+functions[_kiti__subcmd__version_commands] )) ||
_kiti__subcmd__version_commands() {
    local commands; commands=()
    _describe -t commands 'kiti version commands' commands "$@"
}

if [ "$funcstack[1]" = "_kiti" ]; then
    _kiti "$@"
else
    compdef _kiti kiti
fi
