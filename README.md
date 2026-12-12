[![QubicSwap on desktop — a decentralized exchange to swap and trade assets on Qubic](docs/assets/desktop.png)](https://qubicswap.com/about)

<p align="center">
  <a href="https://qubicswap.com/"><strong>Launch Web App ↗</strong></a> &nbsp; · &nbsp;
  <a href="#install-on-desktop"><strong>Get Desktop ↓</strong></a> &nbsp; · &nbsp;
  <a href="https://github.com/QubicSwap/QubicSwap-DEX/releases">All releases</a>
</p>

## Why desktop?

| Built-in wallet | Encrypted profiles | Transaction review |
| --- | --- | --- |
| Create a Qubic wallet or import one you already use. | Keep multiple wallets together in a password-protected profile. | Review each transaction before the app signs it on your device. |

## Install on desktop

> **Desktop Exchange availability** · At the launch of v0.1.0, the Exchange feed is offline. You can manage wallet profiles locally and [trade in the web app](https://qubicswap.com/). Once the feed is live, reopen QubicSwap to load Exchange.

| Platform | Download v0.1.0 | Installation |
| --- | --- | --- |
| **macOS** · Apple silicon | [Download ZIP](https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.0/QubicSwap_0.1.0_aarch64.zip) | Unzip and move QubicSwap to Applications. This build is ad hoc signed and has no Apple notarization. |
| **Windows** · x64 | [Download EXE](https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.0/QubicSwap_0.1.0_x64-setup.exe) | Open the installer and follow the prompts. Windows may show “Unknown publisher” because the installer is unsigned. |
| **Linux** · amd64 | [Download DEB](https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.0/QubicSwap_0.1.0_amd64.deb) | Open the package in your software installer on Ubuntu or Debian. The wallet needs a desktop session with systemd-logind. |

[Release notes and SHA-256 checksums](https://github.com/QubicSwap/QubicSwap-DEX/releases/tag/v0.1.0)

## FAQ

<details>
<summary>Do I need the desktop app to trade?</summary>

You can also [open QubicSwap in your browser](https://qubicswap.com/) and connect a supported wallet. Browse [token prices](https://qubicswap.com/ecosystem/tokens), [shares](https://qubicswap.com/ecosystem/shares) and [QX order books](https://qubicswap.com/orders) while signed out.

</details>

<details>
<summary>Can I bring my existing wallet to desktop?</summary>

Choose **Import a profile** in the desktop app. You can use a Qubic seed, an encrypted `.qubic-wallet` or `.qubic-vault` backup, or a supported Qubic.NET v2 `.dat` file.

</details>

<details>
<summary>How do I move my profile to another computer?</summary>

In the profile picker, choose **Manage** and then **Save backup copy**. Import the encrypted file on your other computer with the password you used when saving the backup.

</details>

## Build QubicSwap Desktop

This repository includes the Rust wallet, native signing code, macOS controls, synthetic test fixtures and the compiled Wallet interface in `desktop/ui/`. At launch, the app downloads the Exchange manifest and verifies each asset's length and SHA-256 hash before loading it.

<details>
<summary>Build instructions and native tests</summary>

Install Node.js/npm, Rust and the [Tauri prerequisites for your platform](https://v2.tauri.app/start/prerequisites/). On macOS this includes Xcode Command Line Tools. On Windows use the MSVC Rust toolchain, Visual Studio C++ Build Tools and WebView2.

```sh
npm ci
```

The default Exchange feed is `https://qubicswap.com/desktop/exchange/`. Set `QUBIC_EXCHANGE_FEED_URL` before building to use another trailing-slash HTTPS feed base or a trailing-slash HTTP base on `localhost` or `127.0.0.1` for local testing. The build compiles this URL into the app. Wallet settings remain available if Exchange cannot load.

On macOS:

```sh
npm run build:mac
```

On Windows:

```sh
npm run build:windows
```

On Linux x64 (Debian 12):

```sh
sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev curl ca-certificates file dpkg-dev zenity
npm run build:linux
```

The Linux command produces an amd64 `.deb`. The installed app needs GTK 3, WebKitGTK 4.1, Zenity and a verified login session managed by systemd-logind. Service-based launchers require a single live graphical user session owned by the same Linux user and matching logind’s primary-display session. Missing or ambiguous session associations disable the wallet; the selected session is never silently replaced. This package does not cover every Linux distribution or ARM64. Keep libsodium's authenticated source build selected by the Cargo lockfile; do not substitute the distribution's older library.

The resulting packages are under `desktop/src-tauri/target/release/bundle/`. Builds use the bundled Wallet assets. Exchange is downloaded at launch and uses QubicSwap's public APIs.

macOS defaults to an ad hoc signature. Windows builds are unsigned unless signing credentials are supplied separately. Building successfully does not establish trusted signing or notarization.

### Native tests

```sh
cargo test --locked --manifest-path desktop/src-tauri/Cargo.toml
```

Fixtures contain public synthetic accounts and must never receive real wallet credentials. Native source is under `desktop/src-tauri/src/` and `desktop/src-tauri/native/`. Rust enforces caller authorization and transaction review. macOS uses native password, seed and approval controls. Windows and Linux use the bundled Wallet WebView for credentials and approvals.

Vault import recognizes official legacy backups and Qubic.NET v2 `.dat` files written by Wallet 0.8.1 with its default Argon2id settings. Native consent precedes conversion to Qubic SDK v3; the original file and password stay unchanged. Qubic.NET accounts and watch-only addresses transfer, while contacts, templates and network-use history remain in the original wallet. Custom Qubic.NET encryption settings and its older PBKDF2 format are unsupported. Storage and backup copies remain v3 only.

</details>

## Licensing

QubicSwap's source and compiled-interface licensing remains to be selected. Publication grants no additional rights. Third-party notices are retained under [native vendor](desktop/src-tauri/native/vendor/), [Rust vendor](desktop/src-tauri/vendor/) and [resources](desktop/resources/licenses/).

[Live exchange](https://qubicswap.com) · [Project website](https://qubicswap.github.io/)
