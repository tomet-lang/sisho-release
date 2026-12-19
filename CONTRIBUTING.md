<!-- Generated from tmtroot/contributing.tmt. Edit that, then `tomet-convert .`. -->

# Contributing to sisho-release

## Documentation Policy

### Never edit `.md` directly

All Markdown files are generated build artifacts, not source files.

- Never edit a `.md` file directly.
- Always edit the corresponding `.tmt` file under `tmtroot/` (or the crate's own `.tmt`).
- Run `tomet-convert` to regenerate the Markdown artifacts, and verify with `tomet-convert --check`.
- Direct edits to generated `.md` files will be overwritten and will fail CI / lint checks.

### Reference over Restatement

Do not duplicate code signatures, struct layouts, or implementation prose into documentation files. Duplicate prose inevitably drifts.

- Use pointers and links (`@file(...)`, `@dir(...)`, or symbol references) instead of
copy-pasting code definitions.
- Keep prose documentation concise and high-level, pointing directly to the code where
the truth lives.

### Source of Truth Hierarchy (Preventing Drift)

To prevent drift between documentation and implementation:

1. **Behavior & API Truth**: The Rust source code and its inner doc-comments (`//!`, `///`) are the
authoritative source of truth. If prose documentation contradicts the source code, the code
reflects reality. Never hallucinate or enforce outdated behavior described in prose; always
verify against the actual implementation.
2. **Architecture & Invariant Truth**: Governed by `.writ.tmt` files. These define crate layering,
dependencies, and placement rules, enforced automatically by `twrit`.
3. **Narrative & Overview Truth**: Lives in `tmtroot/`.

## Commit Convention

All commits must follow the Conventional Commits format: `type(scope): description`.

### Types

- **feat**: New feature or capability.
- **fix**: Bug fix.
- **docs**: Documentation changes (`.tmt` or exported docs).
- **refactor**: Code restructuring without changing behavior.
- **perf**: Performance improvement.
- **test**: Adding or correcting tests.
- **chore**: Build scripts, dependencies, tooling, repo maintenance.

### Scopes

Use the affected component or crate name as the scope and `nix`, `ci`, `deps`, `rule` (for `.writ.tmt`)

> [!tip]
> If a change spans multiple components or the whole workspace,
> omit the scope or use a broad category (e.g. `refactor(crates): ...` or `chore: update dependencies`).

## Verification

Before finalizing changes:

```bash
just build
just test
just clippy
just docs-check
```

