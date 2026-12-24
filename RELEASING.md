# Releasing

A release is a tag push; CI does the rest (`.github/workflows/release.yaml`).

1. Bump `version` in `Cargo.toml` (and run `cargo check` so `Cargo.lock` follows).
   In `CHANGELOG.md`, turn `Unreleased` into the new version heading and update the
   comparison links at the bottom.
2. Commit, open a pull request, and merge it into `main`. CI must pass.
3. Tag the merge commit and push the tag:

   ```sh
   git switch main && git pull --ff-only
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```

The workflow then:

1. **verify**: refuses to continue unless the tag equals the `Cargo.toml` version and
   points at a commit on `main`.
2. **test**: runs the CI checks (fmt, clippy, tests on Linux and macOS, MSRV).
3. **create-release**: creates the GitHub release with generated notes.
4. **upload-assets**: attaches `cargo-bonsai-<target>.tar.gz` for macOS and Linux
   (x86_64 and aarch64).
5. **publish-crate**: runs `cargo publish` with the `CARGO_REGISTRY_TOKEN` secret.

Publishing to crates.io cannot be undone (a version can only be yanked, never reused),
so make sure the version and the commit are right before pushing the tag.

## After the release

The release notes that CI generates are only a list of pull requests. Once the workflow
has finished, rewrite them as a short summary of the changes, based on the matching
section of `CHANGELOG.md`: what was added, what was fixed, and anything that changes
existing behaviour. Keep the full `CHANGELOG.md` section as the source of truth.

```sh
gh release edit vX.Y.Z --notes-file <file with the summary>
```

## One-time setup

Create a crates.io API token (scope `publish-new` for the first release, then
`publish-update` limited to this crate) and store it as a repository secret:

```sh
gh secret set CARGO_REGISTRY_TOKEN
```

After the first release the crate can switch to crates.io trusted publishing, which
removes the long-lived token.

If a release fails part-way, use *Re-run failed jobs*. Re-running the whole workflow fails
at `create-release` because the release already exists.

## Workflow files

Actions are pinned through `.github/workflows/actions.lock`. After adding a workflow or
changing a `uses:`, run `gh actions-lock` and commit the result; `verify-lockfile` checks
it on every pull request. Dependabot pull requests get their lockfile updated by
`update-actions-lock`.
