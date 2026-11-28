# Task Module Administration Test Report — Stage A (delete task, archive project, per-project sync history)

Date: 2026-11-28  
Requirement: 「A 先做，删除任务加进去」 — module-side administration only, no new backend page  
Environment: isolated scratch instance, own binary copy, own SQLite file and own port; the shared local instance on 8080 was used only for the permission re-check  
URL: http://127.0.0.1:46111 (scratch), http://127.0.0.1:8080 (permission re-check)  
Process: `/tmp/kb-browser-check/kb`, log `/tmp/kb-browser-check/server2.log`  
Database: `/tmp/kb-browser-check/kb.db`, schema version 5, 1 project, 2 tasks, 1 watched repository, 4 recorded sync runs  
Production deployment: not performed

## Result

PASS. A project owner can delete a task and archive a project from inside the module, a plain member can neither see nor perform either, and the project panel now shows what the last few GitHub rounds actually did.

| Measurement | Value |
| --- | --- |
| `cargo test` | 49 passed / 0 failed (45 before stage A, +3 stage A +1 ordering regression) |
| `cargo build --release` | exit 0 |
| `cargo check` at each stage A commit | exit 0 for all 6 commits |
| Admin delete (browser session, HTTP layer) | 303 → `/projects/1?notice=已删除任务「浏览器里要删掉的任务」` |
| Cascade after that delete | `tasks` 1→0, `task_comments` 1→0, `task_activities` 2→0; `github_repos` still 1, `github_sync_runs` still 4 |
| Delete of a GitHub-sourced task | notice `已删除任务「演示：来自 GitHub 的 issue #4213」（来自 GitHub）` |
| Member delete attempt with a valid member CSRF token | 303 → `/tasks/2?error=permission`, task still present |
| Member archive attempt with a valid member CSRF token | 303 → `/projects/1?error=permission`, `archived_at` unchanged |
| Member's task detail page | delete form absent (`/tasks/2/delete` not in the rendered HTML) |
| Member's project list | no archive form; the 显示已归档 toggle is rendered but harmless (see Notes) |
| Archive | 303 → `/projects?notice=已归档项目「浏览器验收项目」，点列表上方的「显示已归档」可找回` |
| Default list after archive | project absent |
| `/projects?archived=1` | project present, `已归档` badge present, row carries `opacity-60`, 恢复项目 form present |
| Unarchive | 303 → notice `已恢复项目「浏览器验收项目」`, project back in the default list, `archived_at IS NULL` = 1 |
| Project panel sync history | `GitHub 仓库（1）` + `最近 4 轮` + 4 rows with 定时/手动 badge, message and duration |
| Pages returning 200 | `/`, `/login`, `/projects`, `/projects?archived=1`, `/projects/1`, `/tasks?project_id=1`, `/tasks/1`, `/tasks/2` |
| Token material in the scratch log and HTML | 0 occurrences (the scratch connector has no token at all) |

## What Changed

| Commit | Concern |
| --- | --- |
| `2dafea9` | fix: the project list template closed `</html>` twice |
| `31f6f06` | feat: `github::list_project_runs` plus the 同步记录 block on the project panel |
| `6c93f9b` | feat: `ProjectAction::DeleteTask`, `tasks::delete_task`, `POST /tasks/:id/delete`, the delete block on the task detail page |
| `86be7e3` | test: the deletion regression had lost its `#[test]` attribute while the work was being split |
| `8d7825e` | feat: `tasks::set_project_archived`, `project_directory(include_archived)` with `archived`/`can_manage`, `POST /projects/:id/archive` and `/unarchive`, the archive column and toggle in the project list |
| `002719a` | fix: sync run history ordered by row id instead of `started_at` |

Permission model, unchanged from the existing matrix: `DeleteTask` requires the project `owner` role (or a global admin); archiving reuses `ManageMembers`, so owners and admins get it and plain members do not. Both routes verify the session CSRF token before touching data.

## Defects Found And Fixed During This Stage

`list_project_runs` and `list_runs` sorted by `s.id DESC`. A round is recorded when it finishes, so a long auto round that started before a short manual round gets the higher id and used to appear on top. Synthetic rows with out-of-order timestamps reproduced it (the panel led with `03:30` while the newest round was `06:18`); the fix sorts by `started_at DESC, id DESC` and the new regression inserts the older round last so id order and time order disagree.

## Evidence Detail

In-app browser pass (scratch instance, logged in as the seeded local admin):

- `/projects/1` rendered the repository row and the four-round history; the extracted list text was `06:18:35 定时 新增 2 · 更新 1 · 未变 97 14s` first and `03:30:35 定时 新增 1 · 更新 3 · 未变 96 · 本地较新 1 17s` last after the ordering fix.
- The error round is styled red (`限流：60 次/小时已用完`), manual rounds carry the 手动 badge.
- `/tasks/1` for the admin shows the warning line 「删除会连同评论与动态一起移除。注意：只要该仓库仍在观察，来自 GitHub 的这条 issue 下一轮同步会再被导入。」 and the 删除任务 button.
- Screenshots: `/tmp/kb-shots/project-github-runs.png`, `/tmp/kb-shots/runs-newest-first.png`.

HTTP-layer pass (same instances, real sessions with cookie jars, following redirects and parsing the rendered HTML): the table above. The 8080 instance re-check used a pre-existing plain member of a real project and produced `member_sees_delete_button: False` and, with the member's own CSRF token, `/tasks/7?error=permission` while the task stayed alive.

## Not Covered

| Item | Status | Why |
| --- | --- | --- |
| Clicking through the `confirm()` dialog in the browser | NOT COVERED (tooling) | The in-app browser cannot drive a native JS confirm dialog: the click times out and the tab then stops responding to `handle_dialog`, `press_key` and `navigate_page`. The guarded POST was verified with the same session's token instead. |
| Mobile / narrow viewport | PENDING | No viewport control in the current browser tooling; needs a real device or an explicit resize. |
| Live `LocalNewer` round on the project panel | UNIT ONLY | Covered by `github.rs` tests; a real out-of-order GitHub edit was not staged for this report. |
| Production behaviour | PENDING | Not deployed; see Next. |

## Security Notes

- No credential is stored, displayed or logged by this stage. The scratch connector was created with an empty token, so the panel and history work token-free against public data.
- Both new POSTs are CSRF-guarded and the permission check runs before any write; a rejected attempt redirects with `error=permission` and leaves the row untouched (verified above).
- Deleting a task is irreversible by design, so the button sits behind a confirm and the page states the GitHub re-import consequence.

## Cleanup And Rollback

- Scratch instance stopped and `/tmp/kb-browser-check` removed after the run; the shared 8080 instance was left running and untouched.
- Rollback is `git revert` of the six commits; no migration was added in this stage, so no schema step is involved (`archived_at` already existed since migration 1 and is now actually used).
- The scratch project and tasks were deleted with the instance directory; nothing from this stage wrote to the production database.

## Next

1. Production deployment of stage A needs explicit approval — it is a behaviour change for every project owner (two new buttons) and the archive column starts empty, so nothing is hidden by default.
2. Deleting a synced task only helps until the next round re-imports it. A per-repository ignore list (tombstone) is the follow-up that makes the delete stick.
3. GitHub login → account mapping is still missing, so imported issues keep `未分配`.
