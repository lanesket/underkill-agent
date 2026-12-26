# Releasing Underkill

Update the package version in `Cargo.toml` and update `Cargo.lock`. Run `cargo publish --locked --dry-run` and commit the release. Create and push a tag for that version, for example `v0.1.0`.

The [release workflow](../.github/workflows/release.yml) tests macOS and Ubuntu 24.04 on ARM64 and x86-64. Pushing a version tag attaches the binaries and SHA-256 checksums to a GitHub Release. Running the workflow manually checks all four builds without publishing. Linux binaries require the system libcurl and OpenSSL libraries.

## Set up crates.io once

1. Check out the first release tag in a clean checkout. Use `cargo login` with a crates.io token that can publish a new crate. Run `cargo publish --locked` from that checkout.
2. In [crates.io Trusted Publishing](https://crates.io/docs/trusted-publishing), authorize the GitHub repository `lanesket/underkill-agent` and workflow `release.yml`.
3. Set the GitHub Actions repository variable `CRATES_IO_TRUSTED_PUBLISHING` to `true`. Subsequent version tags publish to crates.io after the GitHub Release succeeds.

If crates.io publication fails after GitHub Release succeeds, rerun the failed job from the same workflow run.
