# Dependency advisory review

`deny.toml` has no advisory exceptions: the dependency check in CI fails on any advisory for the service's packages.

## Closed

- `RUSTSEC-2023-0071` (`rsa`, timing of RSA private-key operations), 2026-12-26. `silicon-accounts-client` 0.9.1 brings
  `rsa` 0.10.0, the first patched release. Until then Waveform had a one-ID exception: the affected operations were
  unreachable, because Accounts access tokens are verified with EdDSA only and Waveform loads no RSA private key.
- `RUSTSEC-2026-0620` (`curve25519-dalek`) and `RUSTSEC-2026-0387` (`crypto-bigint`), 2026-12-26. The same update brings
  `curve25519-dalek` 5.1.0 and `crypto-bigint` 0.7.12. Neither had an exception.

Before adding an exception, show with `cargo tree -i <package>` what brings the package in and why the affected code
cannot be reached, and record both here.
