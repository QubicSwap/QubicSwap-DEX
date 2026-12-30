[![QubicSwap on desktop — a decentralized exchange to swap and trade assets on Qubic](docs/assets/desktop.png)](https://qubicswap.com/download)

<p align="center">
  <a href="https://qubicswap.com/"><strong>Launch Web App ↗</strong></a> &nbsp; · &nbsp;
  <a href="#install-on-desktop"><strong>Get Desktop ↓</strong></a> &nbsp; · &nbsp;
  <a href="https://github.com/QubicSwap/QubicSwap-DEX/releases">All releases</a>
</p>

## Why desktop?

| Built-in wallet | Encrypted wallets | Transaction review |
| --- | --- | --- |
| Create a Qubic wallet or import one you already use. | Keep multiple accounts in one password-protected wallet. | Review each transaction before the app signs it on your device. |

## Install on desktop

| Platform | Download v0.1.6 | Installation |
| --- | --- | --- |
| **macOS** · Apple silicon | [Download ZIP](https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.6/QubicSwap_0.1.6_aarch64.zip) | Unzip and move QubicSwap to Applications. This build is ad hoc signed and has no Apple notarization. |
| **Windows** · x64 | [Download EXE](https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.6/QubicSwap_0.1.6_x64-setup.exe) | Open the installer and follow the prompts. Windows may show “Unknown publisher” because the installer has no Authenticode signature. |
| **Linux** · amd64 | [Download DEB](https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.6/QubicSwap_0.1.6_amd64.deb) | Open the package in your software installer on Ubuntu or Debian. The wallet needs a desktop session with systemd-logind. |

[Release notes and SHA-256 checksums](https://github.com/QubicSwap/QubicSwap-DEX/releases/tag/v0.1.6)

### Easy Install

The scripts download the installer for this release and check its SHA-256 before installation.

macOS and Linux · Terminal

```sh
curl -fsSL https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.6/install.sh | sh
```

Windows · PowerShell

```powershell
iex ([Net.WebClient]::new().DownloadString('https://github.com/QubicSwap/QubicSwap-DEX/releases/download/v0.1.6/install.ps1'))
```

<details>
<summary>Verify a manual download with Minisign</summary>

Download the installer's matching `.minisig` file from the same release. Check the key below against a trusted copy, such as the Desktop key in the [download FAQ](https://qubicswap.com/download#faq) or a previously trusted release. With [Minisign](https://jedisct1.github.io/minisign/) installed, run the command for your platform in the download folder.

```text
minisign -Vm QubicSwap_0.1.6_aarch64.zip -P RWQeDK/Eo1aD6WsVUxH8S33shUrB5g0p/8culgEA6cPeKPULIUmitwEI
minisign -Vm QubicSwap_0.1.6_x64-setup.exe -P RWQeDK/Eo1aD6WsVUxH8S33shUrB5g0p/8culgEA6cPeKPULIUmitwEI
minisign -Vm QubicSwap_0.1.6_amd64.deb -P RWQeDK/Eo1aD6WsVUxH8S33shUrB5g0p/8culgEA6cPeKPULIUmitwEI
```

Check that verification succeeds and the trusted comment names the expected file and version before opening it.

</details>

## FAQ

<details>
<summary>Do I need the desktop app to trade?</summary>

You can also [open QubicSwap in your browser](https://qubicswap.com/) and connect a supported wallet. Browse [token prices](https://qubicswap.com/ecosystem/tokens), [shares](https://qubicswap.com/ecosystem/shares) and [QX order books](https://qubicswap.com/orders) while signed out.

</details>

<details>
<summary>Can I bring my existing wallet to desktop?</summary>

Choose **Use an existing wallet** in the desktop app. You can use a 55-letter Qubic seed, an encrypted `.qubic-wallet` or `.qubic-vault` backup, or a supported Qubic.NET v2 `.dat` file.

</details>

<details>
<summary>How do I move my wallet to another computer?</summary>

In the wallet picker, choose **Manage** and then **Save backup copy**. Import the encrypted file on your other computer with the password you used when saving the backup.

</details>

## Build QubicSwap Desktop

This repository includes the Rust wallet, native signing code, macOS controls, synthetic test fixtures and the compiled Wallet interface in `desktop/ui/`. At launch, this source build verifies the Exchange manifest signature against a bundled recovery public key, checks for rollback against locally accepted releases and verifies each asset's length and SHA-256. The original v0.1.0 installers checked only the manifest format and asset hashes. No private release keys are needed to build the native app from a provisioned checkout.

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

Fixtures contain public synthetic accounts and must never receive real wallet credentials. Native source is under `desktop/src-tauri/src/` and `desktop/src-tauri/native/`. Rust enforces caller authorization and transaction review. AppKit, Win32 and GTK collect transaction passwords and explicit approval in native cards. The bundled Wallet WebView handles setup, sign-in and management. macOS also uses AppKit for saved-seed authentication and display.

Vault import recognizes official legacy backups and Qubic.NET v2 `.dat` files written by Wallet 0.8.1 with its default Argon2id settings. Native consent precedes conversion to Qubic SDK v3; the original file and password stay unchanged. Qubic.NET accounts and watch-only addresses transfer, while contacts, templates and network-use history remain in the original wallet. Custom Qubic.NET encryption settings and its older PBKDF2 format are unsupported. Storage and backup copies remain v3 only.

</details>

[Live exchange](https://qubicswap.com)
