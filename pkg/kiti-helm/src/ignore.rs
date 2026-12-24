// SPDX-License-Identifier: Apache-2.0
//! `.helmignore` rules and Go `path.Match` / gobwas-style globbing.

#[derive(Debug, Clone)]
enum Kind {
    Anchored,
    Path,
    Base,
}

#[derive(Debug, Clone)]
struct Pattern {
    rule: String,
    kind: Kind,
    negate: bool,
    must_dir: bool,
}

/// Parsed `.helmignore` rules, with Helm's (quirky) negation semantics.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    patterns: Vec<Pattern>,
}

impl Rules {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut r = Self::default();
        for line in text.lines() {
            r.add(line)?;
        }
        Ok(r)
    }

    pub(crate) fn add_defaults(&mut self) {
        let _ = self.add("templates/.?*");
    }

    fn add(&mut self, rule: &str) -> Result<(), String> {
        let rule = rule.trim();
        if rule.is_empty() || rule.starts_with('#') {
            return Ok(());
        }
        if rule.contains("**") {
            return Err("double-star (**) syntax is not supported".into());
        }
        if path_match(rule, "abc").is_err() {
            return Err("syntax error in pattern".into());
        }
        let (negate, rule) = match rule.strip_prefix('!') {
            Some(r) => (true, r),
            None => (false, rule),
        };
        let (must_dir, rule) = match rule.strip_suffix('/') {
            Some(r) => (true, r),
            None => (false, rule),
        };
        let (kind, rule) = if let Some(r) = rule.strip_prefix('/') {
            (Kind::Anchored, r)
        } else if rule.contains('/') {
            (Kind::Path, rule)
        } else {
            (Kind::Base, rule)
        };
        self.patterns.push(Pattern {
            rule: rule.to_string(),
            kind,
            negate,
            must_dir,
        });
        Ok(())
    }

    pub(crate) fn ignore(&self, path: &str, is_dir: bool) -> bool {
        if path.is_empty() || path == "." || path == "./" {
            return false;
        }
        for p in &self.patterns {
            let matched = || {
                let target = match p.kind {
                    Kind::Anchored | Kind::Path => path,
                    Kind::Base => path.rsplit('/').next().unwrap_or(path),
                };
                path_match(&p.rule, target).unwrap_or(false)
            };
            if p.negate {
                if p.must_dir && !is_dir {
                    return true;
                }
                if !matched() {
                    return true;
                }
                continue;
            }
            if p.must_dir && !is_dir {
                continue;
            }
            if matched() {
                return true;
            }
        }
        false
    }
}

/// Go `path.Match` (`*` and `?` do not match `/`).
pub(crate) fn path_match(pattern: &str, name: &str) -> Result<bool, ()> {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let ok = match_from(&p, 0, &n, 0)?;
    // Validate the rest of the pattern like Go does on a mismatch.
    if !ok {
        validate(&p)?;
    }
    Ok(ok)
}

fn validate(p: &[char]) -> Result<(), ()> {
    let mut i = 0;
    while i < p.len() {
        match p[i] {
            '\\' => {
                if i + 1 >= p.len() {
                    return Err(());
                }
                i += 2;
            }
            '[' => {
                let (_, next) = class(p, i, ' ')?;
                i = next;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Match a character class starting at `p[i] == '['`; returns whether `c`
/// matched and the index after `]`.
fn class(p: &[char], mut i: usize, c: char) -> Result<(bool, usize), ()> {
    i += 1;
    let negated = p.get(i) == Some(&'^');
    if negated {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let Some(&ch) = p.get(i) else { return Err(()) };
        if ch == ']' && !first {
            i += 1;
            break;
        }
        first = false;
        let (lo, ni) = class_char(p, i)?;
        i = ni;
        let mut hi = lo;
        if p.get(i) == Some(&'-') {
            let (h, ni) = class_char(p, i + 1)?;
            hi = h;
            i = ni;
        }
        if lo <= c && c <= hi {
            matched = true;
        }
    }
    Ok((matched != negated, i))
}

fn class_char(p: &[char], i: usize) -> Result<(char, usize), ()> {
    match p.get(i) {
        None | Some('-' | ']') => Err(()),
        Some('\\') => p.get(i + 1).map(|&c| (c, i + 2)).ok_or(()),
        Some(&c) => Ok((c, i + 1)),
    }
}

fn match_from(p: &[char], pi: usize, n: &[char], ni: usize) -> Result<bool, ()> {
    if pi == p.len() {
        return Ok(ni == n.len());
    }
    match p[pi] {
        '*' => {
            let mut j = ni;
            loop {
                if match_from(p, pi + 1, n, j)? {
                    return Ok(true);
                }
                if j >= n.len() || n[j] == '/' {
                    return Ok(false);
                }
                j += 1;
            }
        }
        '?' => {
            if ni < n.len() && n[ni] != '/' {
                match_from(p, pi + 1, n, ni + 1)
            } else {
                Ok(false)
            }
        }
        '[' => {
            let Some(&c) = n.get(ni) else {
                class(p, pi, ' ')?;
                return Ok(false);
            };
            let (m, next) = class(p, pi, c)?;
            if m && c != '/' {
                match_from(p, next, n, ni + 1)
            } else {
                Ok(false)
            }
        }
        '\\' => {
            let Some(&lit) = p.get(pi + 1) else {
                return Err(());
            };
            if n.get(ni) == Some(&lit) {
                match_from(p, pi + 2, n, ni + 1)
            } else {
                Ok(false)
            }
        }
        c => {
            if n.get(ni) == Some(&c) {
                match_from(p, pi + 1, n, ni + 1)
            } else {
                Ok(false)
            }
        }
    }
}

/// Compile a gobwas `glob` pattern (separator `/`) into a regex, as used by
/// `.Files.Glob`.
pub(crate) fn glob_regex(pattern: &str) -> Result<regex::Regex, String> {
    let mut re = String::from("^");
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    let mut depth = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' if chars.get(i + 1) == Some(&'*') => {
                re.push_str(".*");
                i += 1;
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            '[' => {
                let end = chars[i + 1..]
                    .iter()
                    .position(|&x| x == ']')
                    .ok_or_else(|| format!("unexpected end of input in {pattern:?}"))?;
                let body: String = chars[i + 1..i + 1 + end].iter().collect();
                let body = body
                    .strip_prefix('!')
                    .map_or(body.clone(), |b| format!("^{b}"));
                re.push('[');
                re.push_str(&body.replace('\\', "\\\\").replace('[', "\\["));
                re.push(']');
                i += end + 1;
            }
            '{' => {
                depth += 1;
                re.push_str("(?:");
            }
            '}' if depth > 0 => {
                depth -= 1;
                re.push(')');
            }
            ',' if depth > 0 => re.push('|'),
            '\\' => {
                i += 1;
                if let Some(&n) = chars.get(i) {
                    re.push_str(&regex::escape(&n.to_string()));
                }
            }
            c => re.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    if depth > 0 {
        return Err(format!("unexpected end of input in {pattern:?}"));
    }
    re.push('$');
    regex::Regex::new(&re).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_path_match() {
        assert_eq!(path_match("*.yaml", "a.yaml"), Ok(true));
        assert_eq!(path_match("*.yaml", "d/a.yaml"), Ok(false));
        assert_eq!(path_match("templates/.?*", "templates/.x"), Ok(true));
        assert_eq!(path_match("[a-c]x", "bx"), Ok(true));
        assert_eq!(path_match("[^a-c]x", "bx"), Ok(false));
        assert!(path_match("[", "x").is_err());
    }

    #[test]
    fn helmignore_rules() {
        let r = Rules::parse("# c\n*.tmp\n/top.txt\nsecret/\ndocs/*.md\n").unwrap();
        assert!(r.ignore("a/b.tmp", false));
        assert!(r.ignore("top.txt", false));
        assert!(!r.ignore("x/top.txt", false));
        assert!(r.ignore("secret", true));
        assert!(!r.ignore("secret", false));
        assert!(r.ignore("docs/a.md", false));
        assert!(!r.ignore("values.yaml", false));
    }

    #[test]
    fn globs() {
        let g = glob_regex("files/*.{txt,conf}").unwrap();
        assert!(g.is_match("files/a.txt"));
        assert!(!g.is_match("files/x/a.txt"));
        assert!(glob_regex("files/**").unwrap().is_match("files/x/a.txt"));
    }
}
