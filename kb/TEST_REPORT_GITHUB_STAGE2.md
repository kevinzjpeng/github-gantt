# GitHub Connector Test Report — Stage 2 (task module surfaces and owner sync)

Date: 2026-11-28  
Requirement: 同步进来的任务要能在任务管理里看出来，项目要能看到自己对接了哪些 GitHub 仓库  
Environment: same isolated instance as stage 1, rebuilt binary  
URL: http://127.0.0.1:46100  
Process: `target/release/kb` (restarted for this stage), log `server3.log`  
Database: `/tmp/kb-gh-test/kb.db`, schema version 5, 2 watched repositories, 69 imported tasks  
Production deployment: not performed

## Result

PASS. Imported issues are identifiable in all three task views, the project page shows which repositories feed it, and a project owner can refresh the import without backend access.

| Measurement | Value |
| --- | --- |
| `cargo test` | 45 passed / 0 failed (+1 over stage 1) |
| GitHub badges rendered | 56 in the list view and 56 in the board view for project 4 |
| Calendar marker | `🐙 Issue #141` after giving a synced task a due date |
| Project panel | `GitHub 仓库（1）` with repository, connector, label filter, task count, last sync, last result |
| Owner-triggered sync | project 5 owned by `viewer01` (role `user`, not admin) → `新增 0 · 更新 0 · 无变化 13 · 忽略 0` |
| Non-member sync attempt | 303 → `/projects/4?error=permission` |
| Sync-all after stage 2 | `新增 0 · 更新 0 · 无变化 69 · 本地较新 0 · 忽略 72` |
| Scheduled rounds accumulated | 10 `auto` runs, 9 `manual` runs |
| Pages returning 200 | `/`, `/tasks`, `/projects`, `/projects/4`, `/tasks/75`, `/tasks?view=calendar`, `/admin/github`, `/admin/users`, `/login` |
| `gho_` / `ghp_` in `server3.log` | 0 |

## What Changed

`src/tasks.rs` — `TaskView` gained `github_url`, `TaskRecord` gained `github_url` and `github_synced_at`, and both task SELECTs now read `t.github_issue_url`.

`src/github.rs` — `project_sync_plans(conn, project_id)` returns the enabled repositories feeding one project.

`src/main.rs` — `POST /projects/:id/github/sync` (`project_github_sync`) reuses the same engine as the backend button: session + CSRF + `ProjectAction::CreateTask` on that project, then one run per watched repository, aggregated into a single message. `redirect_to_notice` / `decoded_notice` replaced the admin-only notice helper so the task module can carry a message too. `run_sync_plans` aggregates counters and caps the failure list at three entries.

Templates:
- [tasks.html](file:///Users/pengtianyu/projects/management/kb/templates/tasks/tasks.html), [task_board.html](file:///Users/pengtianyu/projects/management/kb/templates/tasks/task_board.html) — a `↗` link next to the title pointing at the issue.
- [task_calendar.html](file:///Users/pengtianyu/projects/management/kb/templates/tasks/task_calendar.html) — a `🐙` prefix inside the day cell.
- [task_detail.html](file:///Users/pengtianyu/projects/management/kb/templates/tasks/task_detail.html) — a GitHub row with the issue link, the last sync time and the rule: GitHub owns title/description/status/priority/assignee, the knowledge base owns project and dates.
- [project_detail.html](file:///Users/pengtianyu/projects/management/kb/templates/tasks/project_detail.html) — a repository panel with the sync button (only rendered when the visitor may create tasks) plus the notice banner.

## Checks

| # | Check | Evidence | Status |
| --- | --- | --- | --- |
| 1 | Synced tasks are marked in the list | 56 `↗` anchors on `/tasks?project_id=4` | CONFIRMED |
| 2 | Synced tasks are marked on the board | 56 `↗` anchors on `/tasks?view=board&project_id=4` | CONFIRMED |
| 3 | Synced tasks are marked in the calendar | `🐙 Issue #141` on `/tasks?view=calendar&month=2026-11` | CONFIRMED |
| 4 | Task detail links out to the issue | `在 GitHub 查看该 issue`, `最近同步 2026-11-27 23:57:44（UTC）`, ownership note | CONFIRMED |
| 5 | Project page lists its repositories | `GitHub 仓库（1）` row: `TechxArtisanStudio/Openterface_MacOS · 公司 GitHub`, 全部, 56, timestamp, result | CONFIRMED |
| 6 | Owner can sync from the project page | `viewer01` (role `user`, owner of project 5) → `无变化 13` | CONFIRMED |
| 7 | Non-member cannot trigger a sync | 303 → `/projects/4?error=permission` | CONFIRMED |
| 8 | CSRF required on the new route | `csrf_token=wrong` → `CSRF 校验失败，请重新打开项目页面` | CONFIRMED |
| 9 | Local edits survive a later round | task 75 retitled/reprioritised/dated locally, then `同步全部仓库` → `无变化 69`, row unchanged | CONFIRMED |
| 10 | Scheduled sync keeps covering new repositories | 10 auto runs covering both repositories after the QT watch was added | CONFIRMED |
| 11 | No regression in existing pages | 9-URL status matrix all 200 | CONFIRMED |
| 12 | GitHub wins once the issue moves later | covered by `synced_issue_upsert_follows_the_conflict_rule` (needs a live issue update to reproduce) | UNIT ONLY |
| 13 | Interactive clicking of the new buttons | the in-app browser debugger stayed in `Browser target debugger is already in use` after an earlier form submit, so this stage was verified against the rendered HTML of the same authenticated endpoints; the equivalent buttons were clicked through the DOM in stage 1 | PENDING |
| 14 | Narrow-viewport layout of the new panel | same debugger limitation; no mobile screenshot taken | PENDING |

## Follow-Ups Worth Deciding

1. **GitHub login ↔ knowledge-base account mapping.** Assignment only lands when a local `username` / `en_name` / `display_name` equals the GitHub login. Feishu accounts will rarely match, so most imported tasks arrive unassigned (1 of 69 matched here only because a username was renamed for the test). A small mapping table, or a `github_login` column on `users`, fixes it.
2. **Anonymous connectors and the interval.** Each round costs one request per 100 issues. With two watched repositories that is roughly three requests, so a 1-minute interval burns the 60 requests/hour anonymous allowance in about twenty minutes. Set an interval only on a connector that has a token.
3. **Nothing from GitHub but issues.** No pull requests, comments, milestones or assignee e-mails; no reverse direction (creating an issue from a task).
4. **Failure visibility.** A failed round only appears in the 同步记录 table. A red banner on the project page when the last run errored would be the cheap improvement.
5. **MCP exposure.** `kb-mcp` still only covers articles; a `sync_github` / `list_github_repos` tool pair would let agents trigger the same path.
6. **Time zone.** Every timestamp shown is UTC, as elsewhere in this app.

## Cleanup And Rollback

- `/tmp/kb-gh-test/` contains a copy of `kb.db` holding a live GitHub token; delete the directory and its three logs when the review ends.
- Instances: the test process listens on 46100; the repository instance on 8080 was restarted after being stopped by a broad `pkill`.
- Commits for this feature: `e8e694f` (schema + github module), `d3c836f` (backend page + engine), `5187c7b` (stage 1 report), plus the two commits created for this stage. Nothing is pushed and production is untouched.
