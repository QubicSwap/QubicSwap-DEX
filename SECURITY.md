# Reporting a security issue

We welcome independent reviews of QubicSwap Desktop, including reviews
with AI agents. You can review the published code and test local builds
under the [source-available license](LICENSE).

## Report privately

[Report a vulnerability on GitHub](https://github.com/QubicSwap/QubicSwap-DEX/security/advisories/new).
Please keep details out of public issues, pull requests and chat while we
investigate and coordinate disclosure with you.

Tell us which version or commit you reviewed, the operating system if
relevant, what you observed and how it could affect users. Include the
relevant file or a minimal example using synthetic data if available.
If an AI tool flagged the issue, tell us what you verified yourself.

## Review safely

Use isolated local builds and [synthetic test fixtures](desktop/src-tauri/tests/fixtures/README.md).
Never send a real seed, wallet backup, private key, PIN or password to
an AI service or include one in a report.

This invitation does not authorize testing against live services, other
people's wallets or third-party systems. You do not need to move real
funds to report a concern.
