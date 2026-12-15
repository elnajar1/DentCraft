# Task queue for unattended agents

Each `NN-name.md` is one small task. Two workers take tasks from here:

- the owner's PC runs Antigravity CLI through a local runner whenever the PC is on (front of the list);
- a nightly Claude Code cloud task takes one task (back of the list) when the PC is off.

A task is claimed by pushing a branch named `agy/<name>` or `cloud/<name>`; a worker skips any task that
already has such a branch on origin, or whose PR is merged. Results arrive as pull requests, which the daily
review routine reviews and merges only when CI is green and the review is clean.

`_common.md` is the shared preamble every task prompt starts with. Add tasks by committing a new file
to the `task-queue` branch; never put confidential data (patient scans, 4K tooth STLs, vendor samples) here.
