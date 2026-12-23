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
(( $+functions[_kiti__subcmd__help_commands] )) ||
_kiti__subcmd__help_commands() {
    local commands; commands=(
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
(( $+functions[_kiti__subcmd__help__subcmd__help_commands] )) ||
_kiti__subcmd__help__subcmd__help_commands() {
    local commands; commands=()
    _describe -t commands 'kiti help help commands' commands "$@"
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
