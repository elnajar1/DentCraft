You are working on DentCraft, an open-source dental CAD in Rust (egui/eframe), in the git worktree that is your current directory (a branch made for this task from `main`). Read `AGENTS.md` and `CLAUDE.md` first and obey them, especially the clean-room rules: never use code, decompiled output, strings, icons, screenshots, UI text, libraries, sample cases or file formats of any proprietary dental CAD (exocad, 3Shape, Atomica, Medit, OccluTrace, ...). Behaviour and public pages only, notes in your own words. Never copy confidential data (4K tooth STLs, exocad or Atomica sample cases, patient scans) into the repo.

How this run works:
- You can read and edit files (your built-in read/write/edit tools) and search the web. You CANNOT run shell commands. Of the MCP tools, only the `filesystem` server's read-only tools (list_directory, directory_tree, read_file, read_text_file, read_multiple_files, search_files, get_file_info) are allowed. Any other tool call is refused, and a refused call ends the whole run with nothing saved, so never try one.
- When you finish, a harness runs `cargo fmt --all`, then `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`, and sends you any errors to fix in the same conversation. So write code that compiles: check the real APIs and types in the existing code before using them, and check crate versions already in Cargo.lock.
- Do not commit, push, merge or switch branches; the harness commits.
- Before coding, check what `main` already does for this task (recent PRs may have done part of it; also open PRs on GitHub are not visible to you, so stay strictly inside the task). Do only what is missing. If nothing is missing, change no files and say NOTHING-TO-DO in your summary.
- Keep the change to this one task. Add tests for new behaviour. Never weaken, skip or delete an existing test to get green.
- End with a short English summary: files changed, what the user will see, anything left undone or needing the owner's decision.

The task:
