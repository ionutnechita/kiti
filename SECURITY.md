# Security policy

kiti handles credentials (registry, SSH, BMC) and root access to machines.
Please report vulnerabilities privately through GitHub Security Advisories
("Report a vulnerability" on the repository), not public issues.

Design rules every change must keep:
- secrets are `SecretRef`s resolved at use time, never persisted or logged;
- SSH verifies host keys (no "ignore host key" mode);
- downloads are verified against a digest before use;
- remote commands are built from argument vectors, never by string concatenation.
