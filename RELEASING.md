# Releasing

The crates of this repository depend on crates of `tutti-units` (with `tutti-test-support`, `tutti-param`,
`tutti-tempo` and `tutti-music`), `tutti-buffers` (`tutti-buffers`, `tutti-events`), `tutti-midi-spec`
(`tutti-ump`), `tutti-timeline`, `tutti-dsp` (`tutti-dsp-interpolation`), `flush-denormals` and `tutti-rt`,
which are git dependencies pinned by revision until they are published, and crates.io refuses a crate with a
git dependency. The upstream crates are published first, then the crates here, lowest first
(`tutti-graph-pool`, `tutti-graph-memory`, `tutti-graph-node` and `tutti-graph-idle`, then `-spec` and
`-controls`, then `-plan`, `-render` and `-transport`, then `tutti-graph`).

The crates here have independent versions. Each crate's `version` is in its own manifest, and a
crate is bumped only when it, or a crate of this repository it depends on, changed; the
dependency requirements between the crates stay in the root `[workspace.dependencies]`, where
release-plz updates them. Each crate has its own `CHANGELOG.md` next to its `Cargo.toml` (there is
no root changelog), and its own tag and GitHub release named `<crate>-v<version>`. `semver_check`
grades each bump against that crate's last release, so a breaking change (`!` in the commit) makes
only the crates it touches, and the crates that depend on them, take a new major or minor.

The release is gated by CI. `release.yml` runs when the `ci` workflow completes for a push to
`main` with the conclusion `success`, and it checks out exactly the commit CI ran on; a red or
cancelled run releases nothing. It can also be started by hand (`workflow_dispatch`), which does
not wait for CI. One job opens or updates the release PR (version bumps and changelogs of the
crates that changed); the other publishes every crate whose version on `main` is not on crates.io
yet, in dependency order, once that PR has merged.

## Secrets and switches

- `CARGO_REGISTRY_TOKEN` (repository secret): publishes to crates.io.
- `RELEASE_PLZ_TOKEN` (repository secret): a personal access token or GitHub App token with contents
  and pull-requests write. The release PR is opened with it, because a pull request opened with
  `GITHUB_TOKEN` triggers no workflow and the required `CI result` check would never run on it.
- `RELEASE_ENABLED` (repository variable): both jobs of `release.yml` stay off until it is `true`.

## After the upstream crates are published

Make these changes in one pull request, before the first release:

1. In the root `Cargo.toml`, replace each `git` + `rev` entry (the crates named
   above) by the
   published version. `tutti-test-support` is `publish = false` upstream and stays a git dev-dependency
   without a `version`, so cargo strips it from a published manifest.
2. In `deny.toml`, remove the `allow-git` list.
3. In `.github/workflows/ci.yml`, remove `continue-on-error` from the `cargo package --workspace`
   step, and the steps that run `ci/check-revisions.sh` and its test (in the `package` job).

Until then the `package` job checks the manifests (the files of each package, at most five
keywords of at most 20 characters, one revision per upstream repository) and `cargo package` itself
cannot resolve the git dependencies.

## Checks that run with no crate

While `crates/` holds no crate the CI jobs skip: cargo refuses a workspace with no member, so the `inventory`
job finds none and every other job is skipped, and `CI result` passes. The `loom` job also passes when no crate names `loom`.
