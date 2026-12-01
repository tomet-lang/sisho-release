<!-- Generated from tmtroot/readme.tmt. Edit that, then `tomet export .`. -->

# Sisho Release

Prepare a release of a repository (`sisho-release` / `sisho release`): decide the next version from the commits since the last release, rewrite the version files, write that version's changelog page as `.tmt`, and make the release commit and tag. It never pushes. It works on jj and git repositories.

## Workspace Layout

- `crates/sisho-release-core` (`sisho-release-core`) -- Pure, I/O-free release planning. Layer 0.
- `app` (`sisho-release`) -- CLI binary (`sisho-release`, also invoked as `sisho release`), reading and writing the repository through `jj` or `git`. Layer 1.

## Usage

Not implemented yet.

```bash
sisho-release [VERSION]             # release VERSION, or the next version decided from the commits
sisho-release --sisho-extension-info  # emit Sisho extension metadata JSON and exit 0

sisho release [VERSION]             # equivalent invocation via sisho
```

## Building and Testing

```bash
just build
just test
just clippy
just docs-check
nix build
```

