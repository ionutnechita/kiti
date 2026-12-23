# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_kiti_global_optspecs
    string join \n v/verbose q/quiet o/output= h/help V/version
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
complete -c kiti -n "__fish_kiti_needs_command" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_needs_command" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c kiti -n "__fish_kiti_needs_command" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "kit" -d 'Work with kit files'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "version" -d 'Print version information'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "completion" -d 'Generate shell completions'
complete -c kiti -n "__fish_kiti_needs_command" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "validate" -d 'Load a kit (with imports) and report every problem found'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "render" -d 'Print the fully merged kit, secrets redacted'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "schema" -d 'Print the JSON Schema of the kit format'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and not __fish_seen_subcommand_from validate render schema help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -l strict -d 'Treat warnings as errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from validate" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -l strict -d 'Treat warnings as errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from render" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from schema" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "validate" -d 'Load a kit (with imports) and report every problem found'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "render" -d 'Print the fully merged kit, secrets redacted'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "schema" -d 'Print the JSON Schema of the kit format'
complete -c kiti -n "__fish_kiti_using_subcommand kit; and __fish_seen_subcommand_from help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand version" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand version" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s o -l output -d 'Output format for command results' -r -f -a "text\t''
json\t''"
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug, -vvv trace)'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s q -l quiet -d 'Only log errors'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s h -l help -d 'Print help'
complete -c kiti -n "__fish_kiti_using_subcommand completion" -s V -l version -d 'Print version'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from kit version completion help" -f -a "kit" -d 'Work with kit files'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from kit version completion help" -f -a "version" -d 'Print version information'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from kit version completion help" -f -a "completion" -d 'Generate shell completions'
complete -c kiti -n "__fish_kiti_using_subcommand help; and not __fish_seen_subcommand_from kit version completion help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from kit" -f -a "validate" -d 'Load a kit (with imports) and report every problem found'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from kit" -f -a "render" -d 'Print the fully merged kit, secrets redacted'
complete -c kiti -n "__fish_kiti_using_subcommand help; and __fish_seen_subcommand_from kit" -f -a "schema" -d 'Print the JSON Schema of the kit format'
