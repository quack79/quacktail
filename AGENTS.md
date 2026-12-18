# AGENTS.md

QuackTail v1.0: the Rust + egui rewrite of the Windows log-tail viewer QuackTail (C# 3.1.1,
frozen at /Volumes/Ext/snaketail, forked from SnakeTail). Licence: GPL-3.0-only.

## Work tracking: beads

All port work is tracked in beads (`bd`, prefix `qt`). Don't keep TODO lists in markdown.

```sh
bd ready                    # beads with no open blockers: pick from here
bd show <id>                # C# behaviour to match, acceptance criteria, files the bead owns
bd update <id> --claim      # take it (sets you as assignee, status in_progress)
bd close <id>               # when the acceptance criteria pass
```

- Epics are milestones: M0 Windows fixes and build setup, M1 foundation, M2 feature lanes,
  M3 release, plus a v1.x backlog. Labels: `lane:<A-E|R|U|S>`, `tier:v1.0|v1.x`, `effort:S|M|L`,
  `item:<F..|R..>` (the ID from the v1.0 scope page).
- Each bead says which files it owns. Stay inside them; if you must touch another lane's file,
  keep the change small and say so in the bead (`bd update <id> --append-notes "..."`).
- C# references in beads are paths under `/Volumes/Ext/snaketail/src/`.
- New source files start with `// SPDX-License-Identifier: GPL-3.0-only`.
- File new problems as beads (`bd create "..." -t bug -p 2 --deps discovered-from:<id>`).
- The bead database (`.beads/embeddeddolt/`) is not in git; `.beads/issues.jsonl` is the
  committed copy. Run `bd export -o .beads/issues.jsonl` and commit it with your work after
  claiming or closing beads.

## Checks

`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

## Committing

Several agent threads commit to `main` here. Stage files by path (never `git add -A`) and
commit only your own changes.
