# Security policy

## Supported versions

Only the latest release receives fixes.

## Reporting a vulnerability

Please **do not** open a public issue. Use GitHub's private reporting instead: **Security → Report a vulnerability** on this repository. A maintainer will attempt to reply within 7 days.

## Threat model, briefly

- boxdoc needs access to the container engine socket, which is root-equivalent. It only issues read requests (list, inspect, stats, events, logs), and works behind a read-only socket proxy.
- The crash database can contain log lines with secrets. It is created with mode 0600, and `--no-logs` disables log capture.
- boxdoc makes no outbound network connections other than to the engine.
