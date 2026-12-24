These are public synthetic fixtures, never user wallets. Legacy files come from
qubic/qubic-typescript packages/vault/src/__tests__ (password: test1234). V3 files
were generated from those fixtures through the official VaultManager with its
default Argon2id parameters. Native tests validate account identities and prove
import/export compatibility against these files. Pinned Qubic C++ cryptography
provenance and license are in native/vendor/UPSTREAM.md and LICENSE.md.

The SDK's original watch-only fixtures contain a fabricated public identity and
are retained as negative identity-validation cases. `valid-watch-*` versions
use a canonical public identity in that watch-only entry and were encrypted and
verified through the official SDK. `frontend-transactions.json` contains 33
synthetic unsigned transactions generated with the existing frontend builders.

`dotnet-v2*.dat` are independent synthetic fixtures for the envelope written by
Qubic.NET Wallet 0.8.1 / Qubic.Services 1.6.3 (`VaultService.cs`, commit
`79d10ca0da3f6dea23219fc5bcf2b0ac24dacea5`). Their password is `test1234`;
all seeds are public repeats of `a`, `b` or `c`. The files were encoded with
`@noble/hashes` Argon2id (64 MiB, 3 passes, 1 lane) and Node/OpenSSL AES-256-GCM,
independently of the Rust importer. The main fixture includes two seed accounts,
an overlapping watchlist entry, a separate watch-only address and unsupported
contact/template/network-history data. Negative and escaped-string fixtures
verify rejection of invalid seeds and decoding of JSON escapes. They were not
exported by a running Qubic.NET application.

`exchange-signing.json` contains public CryptoKit test data. The original
authorization and a rotated key's signature over `Example release` with a
trailing newline exercise the native verifier without any private keys.

`appkit-review-terms.json` records the title, headline, badge, rows, divider, footer divider and action text rendered by AppKit for each synthetic frontend transaction. The Rust presentation test decodes the same bytes and builds indexed Escrow rows from a synthetic canonical snapshot. Escrow includes the recipient for private offer creation, the two asset lists, and the fee and total rows.
