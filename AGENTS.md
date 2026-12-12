# Generated desktop snapshot

For maintainers working alongside the private development checkout, edit `qubic-swap/desktop/` there and run `./build-desktop.swift`. Do not maintain a second edited desktop implementation here. The exporter replaces its documented files and directories, including obsolete files.

The compiled Wallet assets under `desktop/ui/` are embedded by Tauri. Exchange is delivered separately through the configured feed. Native source belongs to `desktop/src-tauri/`. Never add real vaults, PINs, passwords, seeds, private environment files, signing credentials or private repository history.

Use `npm ci` and the README's native build commands. Preserve native authorization, secret lifetime, vault compatibility, exact account selection and transaction approval behavior. Use synthetic fixtures for tests. Never commit, push or upload a release without explicit human authorization.
