# GitSquid macOS releases

The tag workflow publishes an Apple Silicon DMG and Sparkle appcast to GitHub Releases. Release assets must be publicly readable for installed copies to receive updates. The app requires macOS 12 or later and Git available to Finder-launched apps, for example through the Xcode Command Line Tools.

## One-time setup

Set the following under **Settings → Secrets and variables → Actions**.

| Kind | Name | Value |
| --- | --- | --- |
| Secret | `MACOS_CERTIFICATE_P12_BASE64` | Base64-encoded password-protected `.p12` export containing a **Developer ID Application** certificate and its private key |
| Secret | `MACOS_CERTIFICATE_PASSWORD` | Password for the `.p12` export |
| Secret | `APPLE_NOTARY_KEY_BASE64` | Base64-encoded App Store Connect team API private key (`.p8`) |
| Secret | `APPLE_NOTARY_KEY_ID` | App Store Connect API key ID |
| Secret | `APPLE_NOTARY_ISSUER_ID` | App Store Connect API issuer ID |
| Secret | `SPARKLE_PRIVATE_KEY` | Exported Sparkle Ed25519 key as written by `generate_keys -x` |
| Variable | `SPARKLE_PUBLIC_KEY` | Matching public key from `generate_keys -p` |

For the two Apple files, use `base64 -i FILE`. For Sparkle, run `bin/generate_keys --account GitSquid` from the official [Sparkle distribution](https://github.com/sparkle-project/Sparkle/releases), then use the same `--account GitSquid` with `-p` and `-x FILE`. Keep a secure backup of the Sparkle private key for future updates.

## Local packaging

On an Apple Silicon Mac with Rust, Apple's command-line tools, and [uv](https://docs.astral.sh/uv/), install the Rust standard library notices and build the DMG:

```sh
rustup component add rust-docs
packaging/macos/package.sh
```

Local packaging uses the standard `release` profile, like `cargo run -r`. The tagged workflow selects the `distribution` profile with fat LTO.

The app's `Contents/Resources` includes the project and asset licenses, the Rust standard library notices, and a dependency license report generated from the locked Apple Silicon dependency graph. When changing Rune or Sparkle, also check the notices for their bundled components.

Open the DMG in `target/macos` to check the window layout and drag-install flow. Local builds are ad hoc signed. To test Sparkle, supply `SPARKLE_FEED_URL` and `SPARKLE_PUBLIC_KEY` to the packaging command and use a test feed signed with the matching private key.

## Cut a release

Update the version in `Cargo.toml`, refresh and commit `Cargo.lock`, and push the matching tag after the release commit lands on GitHub.

```sh
git tag v0.2.0
git push origin v0.2.0
```

Actions signs and notarizes the DMG and generates a signed appcast. When the previous stable release has a DMG, Sparkle can generate one delta from that exact archive. Actions applies the delta and verifies the patched app's signature before publishing it with the appcast and full DMG. The full DMG also serves updates from older versions and cases where Sparkle skips the delta.

GitSquid shows an **Update available** toolbar button for scheduled discoveries and also offers **Check for Updates…** in the application menu. Users choose when to install and relaunch.
