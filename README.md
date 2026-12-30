# Nyaa Viewer Rust

This folder is an isolated Tauri/Rust port of the existing Windows app. It keeps the current HTML/CSS/JavaScript interface and adapts the existing `nyaaViewer` bridge to Tauri commands. No Electron source files are changed.

## Local development

The Windows Rust toolchain and Cargo cache live in `.rustup` and `.cargo` inside this folder. Run `scripts\dev.ps1` to start the app with the required MSVC environment.

## Build

Run `scripts\build.ps1`. Tauri uses the installed Microsoft Edge WebView2 runtime rather than shipping Chromium, so the packaged Windows app is expected to stay below 50 MB. A recipient may need WebView2 if it is not already present.

See [PORT-PARITY.md](PORT-PARITY.md) for the feature-by-feature parity checklist.

## GitHub updater setup

The updater checks the public GitHub Releases feed for `AmbOcc/NyaaViewer`, so the repository and its Releases need to be public for friends to update without GitHub sign-in. The first updater-enabled release must be installed manually; versions before 1.0.1 do not contain the updater.

The updater signing keypair has been generated for this project. The private key is stored locally at `.local-secrets/updater.key`; the `.local-secrets/` folder is ignored by Git. Keep this key backed up securely. Do not commit it or send it in chat.

Before publishing a release:

1. Add the private key content to the repository Actions secret `TAURI_SIGNING_PRIVATE_KEY`. This generated key has no password, so `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` can be left unset.
2. Push a version tag such as `v1.0.1`. GitHub Actions builds a draft release so it can be reviewed before publishing.

The public key is stored in `src-tauri/tauri.conf.json`. Keep the corresponding private key backed up securely; updates cannot be signed without that same key.
