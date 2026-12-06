<!-- Generated from tmtroot/readme.tmt. Edit that, then `tomet-convert .`. -->

# Sisho Release

Prepare a release of a repository (`sisho-release` / `sisho release`): decide the next version from the commits since the last release, rewrite the version files, write that version's changelog page as `.tmt`, and make the release commit and tag. It never pushes. It works on jj and git repositories.

## Workspace Layout

- `crates/sisho-release-config` (`sisho-release-config`) -- Configuration (`.config/sisho/release.ctmt` / `.config/sisho-release.ctmt` / `sisho-release.ctmt`) types and validation. Layer 0.
- `crates/sisho-release-vcs` (`sisho-release-vcs`) -- VCS abstraction and `jj`/`git` subprocess adapters. Layer 0.
- `crates/sisho-release-core` (`sisho-release-core`) -- Pure, I/O-free release planning. Layer 1.
- `crates/sisho-release-run` (`sisho-release-run`) -- Release orchestration, file discovery, and repository writes. Layer 2.
- `app` (`sisho-release`) -- CLI binary (`sisho-release`, also invoked as `sisho release`). Layer 3.

## Usage

```bash
sisho-release [OPTIONS] [VERSION]   # release VERSION, or the next version decided from the commits
sisho-release -n, --dry-run         # preview the planned release without modifying the repository (all packages in multi-package mode)
sisho-release -p, --package <NAME>  # release a specific named package in a multi-package repository
sisho-release --path <PATH>         # repository to release (defaults to ".")
sisho-release --sisho-extension-info  # emit Sisho extension metadata JSON and exit 0

sisho release [OPTIONS] [VERSION]   # equivalent invocation via sisho
```

## Configuration

Optional repository configuration lives in `.config/sisho/release.ctmt`, `.config/sisho-release.ctmt`, or `sisho-release.ctmt` (having more than one is an error). See `crates/sisho-release-config/src/lib.rs`:

```ctmt
packages {
  sisho-release {
    tag_prefix: v
    version_files: (
      (path: "nix/pkgs/sisho-release.nix", pattern: [version = "<?version(version)>";])
    )
    changelog {
      blueprint: "tmtroot/schema/changelog.blueprint.tmt"
    }
  }
}
```

- `packages { <name> { ... } }` -- required release target scope (at least one package; also supports `packages.<name> { ... }`); supports `tag_prefix` (defaults to `"v"` when one package is configured, or `"<name>-v"` when multiple packages are configured), `paths` (commit path/glob filter list), `cargo_packages` (`()` to skip Cargo manifests), `version_files` (entries `(path: "...", pattern: [...])` or positional `("...", [...])` with a `tomet-hole` pattern containing `<?version(...)>`), and `changelog { ... }` (inheriting from top-level `changelog { ... }`).
- `changelog { ... }` -- shared `.tmt` changelog page defaults inherited by all packages: `enabled` (default `true`), `dir` (default `tmtroot/changelog`), `filename` (default `"{version}.tmt"`), `title` (default `"{version}"`), and `blueprint` (optional relative path to a Tomet blueprint `.tmt` file).
- Blueprint variables (`::var`) -- `version`, `major`, `minor`, `patch`, `date`, `changes` (grouped commit sections), and per-group lists (`breaking`, `features`, `fixes`, `perf`, `other`).

## Building and Testing

```bash
just build
just test
just clippy
just docs-check
nix build
```

