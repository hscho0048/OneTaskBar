# One TaskBar development map

Windows x64, Rust 2024 Cargo workspace (`crates/`), windows-rs 0.62 for Win32/WinRT/Direct2D/DirectComposition. The C++ and C# apps were removed; their last source is the local tag `archive/legacy-cpp-csharp`. Migration status and deliberate differences live in `docs/RUST_MIGRATION_REFACTOR_PLAN.md` §9.

Start with the relevant row in `docs/DEBUGGING.md`. Search exact symbols with `rg -n`; read individual methods instead of dumping compressed legacy files or all probe reports.

| Area | Entry points |
| --- | --- |
| Owner loop, startup, panels wiring | `otb-app` |
| Dock, taskbar takeover, tray | `otb-dock` |
| Panels: start, search, quick settings, calendar, notifications, overview | `otb-launcher` |
| Desktop widgets, fullscreen tiles, media flight | `otb-desktop`, `otb-widgets` |
| Dynamic Island | `otb-island` |
| Settings window, icon editor | `otb-settings` |
| Colors, curvature (G2 / Pill / Circle) | `otb-theme` |
| Surfaces, D2D/DComp, frame pacing | `otb-gfx` |
| Persisted data (settings, pins, widgets) | `otb-storage` |
| System state, WinRT services | `otb-system`, `otb-winrt` |
| Shell actions, install-only actions | `otb-shell`, `otb-helper` |
| Emergency restore guard | `otb-guard`, `otb-guard-bin` |
| Search index, activity | `otb-search`, `otb-activity` |
| Strings (ko/en/ja/zh) | `otb-i18n`, `assets/i18n` |
| Isolated fixtures, captures | `otb-qa` |

Check a crate: `cargo clippy -p <crate> --all-targets -- -D warnings` and `cargo test -p <crate>`. Build: `./Build.ps1 -SkipTests`. Run isolated fixtures: `./tools/Test-UI.ps1 -Area All` (or `-List`). CI uses the same runner with `-Area All`. Read its `summary.json` first and only the failed probe's JSON. Report directories and fixture settings live under ignored `.qa-data/`.

Starting with stable 9.5.0, all former beta features are available alongside UI 8.5/9.0. `ReleaseFeatures.GlassUI` is version-based; the release channel changes labels, not feature availability. Preserve persisted widget/toggle keys, pins, settings and the disabled-by-default options during changes. The Windows notification identity has a separate version floor in `Package.appxmanifest` so a switch from the older 9.5.x beta numbering never requires an identity downgrade or consent reset.

Keep normal control flow on separate lines in touched/new code. Split by responsibility rather than adding another large mixed file. Reuse frozen brushes/artwork; unchanged refreshes should not allocate or restart animations. Release timers, backdrop hosts and image caches when their owners retire. Do not force GC or trim the working set to manufacture measurements.

Right before publishing any release, run an optimization pass on the build to ship: measure idle CPU and memory with `tools/Measure-Runtime.ps1`, fix what the numbers or the release's new code show, re-measure, and only then package and upload. Report what was measured and any case that was not reached.

Public GitHub writing: describe the user-visible change and necessary usage details in plain language. Release notes should be short; keep implementation logs, request history and repeated validation boilerplate in development documents. Retain material limitations, licensing and unsigned-build notices.

## Working across Codex and Claude Code

Both agents use this checkout. Claude Code reads this file through `CLAUDE.md`, so shared rules belong here.

- Run one agent at a time in a working tree. `dist/`, `.build/` and `.qa-data/` are shared and nothing locks them. Parallel work needs its own `git worktree` and branch.
- Start with `git status -sb` and `git log -5 --oneline`. Uncommitted changes may be the other agent's unfinished work: do not revert, stash, reformat or commit them unless asked.
- Before handing off, commit the work or tell the user what is unfinished. Stay on the current release branch unless asked; new branches use the `codex/` or `claude/` prefix.
- Follow `.gitattributes` for line endings and do not rewrite whole files for formatting.
- Both desktop apps are packaged, so `%LOCALAPPDATA%` and `%APPDATA%` writes go to a private `Packages\<app>\LocalCache` that the other agent cannot see. Do not run `Install.ps1` or launch the installed build unless asked; test through `tools/Test-UI.ps1`, which isolates data under `.qa-data/`. Keep shared state in the repository.
- Do not move this checkout without updating the Codex workspace: its sandbox only writes inside the workspace root.
