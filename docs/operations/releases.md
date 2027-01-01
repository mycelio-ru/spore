# Releases

Spore versions the runtime, examples and documentation together. A release tag identifies the commit that contains all three. For example, [v0.1.0 documentation](https://github.com/mycelio-ru/spore/blob/v0.1.0/docs/index.md) and [v0.1.0 binaries](https://github.com/mycelio-ru/spore/releases/tag/v0.1.0) belong to the same release.

## Choose a version

| Reference | What you get |
|---|---|
| `vX.Y.Z` | A fixed release. Use the same tag for the binary, examples and documentation. |
| `latest` | A rolling build updated by eligible pull request merges into `main`. Its target can change. |
| `main` | Current source and documentation, which can be ahead of published binaries. |

The [installer](../installation.md) selects the highest stable version with an archive and checksum for your platform. It falls back to `latest` if none qualifies. GitHub's **Latest** label points to the rolling build. To reproduce a deployment, specify the tag explicitly.

```sh
./hack/install.sh v0.1.0
"$HOME/.local/bin/spore" --version
```

Expect `spore 0.1.0`. If you set `SPORE_INSTALL_DIR`, run the binary in that directory. For a rolling build, record the commit from the release notes as well. Several builds can report the same Cargo version.

## Prepare a release

Run the following steps from the workspace root with permission to push tags. For routine fixes increment the patch number. For new functionality increment the minor number. During `0.x` development, document any incompatible changes and migration steps in the next minor release.

1. Choose an unused `vX.Y.Z` tag. Set `workspace.package.version` in [Cargo.toml](../../Cargo.toml) to the same number without `v`. The CLI inherits this version.
2. If the version changed, run `cargo check --workspace` and review the resulting `Cargo.lock` diff. Keep unrelated dependency updates separate.
3. Move the relevant entries from `Unreleased` to a dated section in the [changelog](../../CHANGELOG.md). Leave `Unreleased` available for the next change. Update affected examples and documentation in the same commit.
4. To keep the release searchable in Context7, add its tag to `previousVersions` in [context7.json](../../context7.json). The default documentation continues to track `main`.
5. Follow the [test prerequisites](../installation.md#development-and-releases), run `make test` and `sh hack/install-test.sh`, and resolve failures before tagging. A tag push starts the build directly and skips the branch test job.
6. Commit the release changes and make sure the tested commit is on `main`. If using a pull request, use the merged commit. Check [Build Spore](https://github.com/mycelio-ru/spore/actions/workflows/build.yml) for the corresponding run.

## Publish the tag

Fetch the remote state and review the commit and version. Verify that the working tree is clean, the release changes are present and the tag does not exist. Use the next version in place of the example.

```sh
git fetch origin main
git ls-remote --tags origin 'refs/tags/v*'
git status --short
git log -1 --oneline origin/main
git show origin/main:Cargo.toml | grep -A1 '^\[workspace\.package\]'
```

Create an annotated tag on that exact commit and push only the new tag. This triggers publication to [GitHub Releases](https://github.com/mycelio-ru/spore/releases).

```sh
tag=v0.1.0
git tag -a "$tag" origin/main -m "Spore $tag" &&
    git push origin "refs/tags/$tag"
```

The [build workflow](../../.github/workflows/build.yml) runs `spore --version` on Linux and macOS for both x86-64 and ARM64. On a tag push, a mismatch between the binary version and tag fails packaging. After all four builds succeed, the release job verifies the SHA-256 files, generates release notes and publishes four archives and four checksums. The versioned release leaves `latest` unchanged.

## Verify the release

Check the tag's commit, the workflow result and all eight assets on the release page. Each target has `spore-<target>.tar.gz` and a matching `.sha256` file.

| OS | ARM64 | x86-64 |
|---|---|---|
| Linux | `aarch64-unknown-linux-gnu` | `x86_64-unknown-linux-gnu` |
| macOS | `aarch64-apple-darwin` | `x86_64-apple-darwin` |

Test the published archive in a fresh directory to preserve an existing installation. Run these commands from the matching checkout.

```sh
tag=v0.1.0
test_dir=$(mktemp -d)
SPORE_INSTALL_DIR="$test_dir" ./hack/install.sh "$tag" &&
    "$test_dir/spore" --version &&
    "$test_dir/spore" serve --config examples/projects/hello-world/config.toml
```

The installer checks the downloaded archive before extraction. Confirm the expected version, `Hello, World!` and `Instance completed`. Press Ctrl+C. Repeat installation without a tag to check the default choice when publishing the highest stable version.

Once the library is registered, [refresh Context7](https://context7.com/docs/library-updates) and check a version-specific answer against the tagged [channel example](../guides/producer-consumer.md).

## Recover from a failed release

- If a runner or download failed, check whether GitHub already published the release. For a transient failure before publication, rerun the failed jobs for the original tag in Actions. A manual workflow dispatch builds artifacts only.
- If the release exists, check the asset list and checksums before retrying. Creating the same GitHub release twice fails.
- If the code or version needs correction, prepare a new patch release. Keep published tags fixed so existing installation commands remain reproducible.
