// SPDX-License-Identifier: Apache-2.0
//! POSIX shell quoting for transports that can only send a command line.

/// Quote one argument for `sh`. Safe characters pass through; anything
/// else is wrapped in single quotes with embedded `'` escaped as `'\''`.
pub fn shell_quote(arg: &str) -> String {
    let safe = !arg.is_empty()
        && arg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@%+,".contains(&b));
    if safe {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// Join an argv into one `sh` command line, quoting every element.
pub fn shell_join<S: AsRef<str>>(argv: &[S]) -> String {
    argv.iter()
        .map(|a| shell_quote(a.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("abc-1.2/x=y"), "abc-1.2/x=y");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("$(rm -rf /); `x`"), "'$(rm -rf /); `x`'");
        assert_eq!(shell_join(&["echo", "a b", "c"]), "echo 'a b' c");
    }

    #[test]
    fn round_trips_through_sh() {
        let nasty = [
            "plain",
            "with space",
            "quote'in",
            "$HOME",
            "`id`",
            "a\nb",
            "*",
            "",
        ];
        let line = format!("printf '%s\\0' {}", shell_join(&nasty));
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(line)
            .output()
            .unwrap();
        let got: Vec<_> = out.stdout.split(|b| *b == 0).filter(|_| true).collect();
        let got: Vec<String> = got[..got.len() - 1]
            .iter()
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        assert_eq!(got, nasty);
    }
}
