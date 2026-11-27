# GitHub Connector Test Report — Stage 1 (backend, admin page, sync engine)

Date: 2026-11-28  
Requirement: 任务的项目可以对接 GitHub；后台有 GitHub 连接器；定义要观察的仓库；把相关 issue 同步到任务管理  
Environment: isolated local instance, copy of `kb.db`, new binary  
URL: http://127.0.0.1:46100  
Process: `target/release/kb` PID 60604 (started for this run)  
Database: `/tmp/kb-gh-test/kb.db` — startup log `Database ready: version=5, users=1, articles=150, projects=0, tasks=0`, so the copy upgraded 3 → 4 → 5 in place  
Production deployment: not performed  
Git commit: local only

## Result

PASS. An administrator can add a GitHub connector, choose which repositories to watch and which task project each one feeds, and see real GitHub issues become real tasks. Verified against `github.com` live, not against fixtures.

| Measurement | Value |
| --- | --- |
| `cargo test` | 44 passed / 0 failed (was 27 before this feature, +17) |
| Issues imported, first sync | 56 tasks from `TechxArtisanStudio/Openterface_MacOS`, 72 ignored (pull requests), 4 s |
| Second sync of the same repository | 新增 0 · 更新 0 · 无变化 56 · 忽略 72, 2 s — no duplicate task |
| Label-filtered repository | `TechxArtisanStudio/Openterface_QT` with `labels=bug` → 13 tasks, 0 ignored |
| Sync runs recorded | 9 rows, of which 4 with `trigger_kind = auto` |
| Token occurrences in HTTP responses | 0 (checked the redirect body and the rendered page against the live token) |
| Token occurrences in `server.log` / `server2.log` | 0, including the `gho_` / `ghp_` prefixes |

## Data Model

`src/db.rs` migration `4 → 5`, `CURRENT_SCHEMA_VERSION = 5`.

| Table | Purpose | Key columns |
| --- | --- | --- |
| `github_connectors` | one GitHub credential + API base | `name` UNIQUE, `base_url`, `token`, `account_login`, `enabled`, `last_checked_at`, `last_error` |
| `github_repos` | a watched repository mapped to a task project | UNIQUE (`connector_id`, `full_name`, `project_id`), `labels`, `enabled`, `last_synced_at`, `last_result` |
| `github_sync_runs` | audit trail, one row per completed round | `trigger_kind` ∈ manual/auto, `status` ∈ ok/error, five counters, `duration_seconds`, `message` |
| `tasks` (new columns) | the link back to GitHub | `source`, `github_repo_id`, `github_issue_number`, `github_issue_url`, `github_updated_at`, `github_synced_at` + partial UNIQUE index on (`github_repo_id`, `github_issue_number`) |

Deleting a connector cascades its watched repositories; imported tasks survive with `github_repo_id` set to NULL (`ON DELETE SET NULL`), which `github_upgrade_keeps_existing_tasks_linkable` asserts.

## Mapping Rules

Implemented in [src/github.rs](file:///Users/pengtianyu/projects/management/kb/src/github.rs), each covered by a unit test.

| GitHub | Task |
| --- | --- |
| issue with `pull_request` present, or blank title | ignored, counted as 忽略 |
| `state=open`, assignees present | `in_progress` |
| `state=open`, no assignee | `todo` |
| `state=closed` | `done` |
| `state=closed`, `state_reason=not_planned` | `cancelled` |
| label words `urgent` / `critical` / `p0` / `blocker` | `urgent`; `high` / `p1` → `high`; `low` / `p3` / `trivial` / `nice` → `low`; otherwise `medium` |
| issue body + label list | `description` (`GitHub 标签：…` footer, capped) |
| `html_url` | `github_issue_url` |
| `user.login` | `created_by_name`, and `created_by_id` when a local user matches |
| first `assignees[].login` | `assignee_id`, only when that user is a member of the target project |
| `closed_at` | `completed_at` (date part) |

Conflict rule: GitHub overwrites a task only when `issue.updated_at` is newer than the stored watermark **and** newer than the local `tasks.updated_at`. `project_id`, `start_date` and `due_date` are never written by the sync — planning stays in the knowledge base.

## Checks

| # | Check | How | Status |
| --- | --- | --- | --- |
| 1 | Migration upgrades a real copy without data loss | copied `kb.db` (v3) → startup log `version=5`, 150 articles intact | CONFIRMED |
| 2 | `/admin/github` renders for an admin | browser `fetch` → 200, title `GitHub 同步 - 知识库管理` | CONFIRMED |
| 3 | Connector create + live credential probe | real form submit, empty token → banner `连接器已保存，GitHub 账号：匿名（只读公开仓库）` | CONFIRMED |
| 4 | Repository input normalised | pasted `https://github.com/.../Openterface_MacOS/issues/1` → stored `TechxArtisanStudio/Openterface_MacOS` | CONFIRMED |
| 5 | Real sync writes tasks | 56 tasks, 72 PRs ignored, 4 s, run row recorded | CONFIRMED |
| 6 | Re-sync is idempotent | 无变化 56, task count still 56 | CONFIRMED |
| 7 | Synced issues show in the task module | `/tasks?project=1` → 56 rows, statuses 待办/已完成/已取消; `/tasks?view=board` → 56 cards | CONFIRMED |
| 8 | Local edit survives the next sync | task 6 set to 进行中 through the task page form, then synced → still `in_progress` in the database | CONFIRMED |
| 9 | Label filter reaches GitHub | `labels=bug` → 13 tasks out of 76 open issues | CONFIRMED |
| 10 | Scheduled sync runs by itself | interval saved as 1 → `trigger_kind=auto` run within one minute, log line `Automatic GitHub sync of ...: 新增 0 · 更新 0 · 无变化 56 · 忽略 72` | CONFIRMED |
| 11 | CSRF required | POST with `csrf_token=wrong` → `CSRF 校验失败，请重新打开后台页面`, no row created, run count unchanged | CONFIRMED |
| 12 | Administrator only | non-admin session: `/admin/github`, `/admin/github/repos`, `/admin/github/repos/1/sync` all 303 → `/`; anonymous → 303 → `/login` | CONFIRMED |
| 13 | Token is write-only and masked | inputs are `type=password` and render empty; page shows `gho••••nQW`; raw token absent from the POST response body and the page | CONFIRMED |
| 14 | Token never logged | `grep` for the live token and for `gho_`/`ghp_` in both log files → 0 | CONFIRMED |
| 15 | Token rotation re-probes the account | `令牌已更新，GitHub 账号：kevinzjpeng` from `GET /user` | CONFIRMED |
| 16 | Assignee login mapping on live data | renamed the local user to `kevinzjpeng`, deleted issue #141's task, re-synced → `assignee_id=1`, `status=in_progress`, `created_by_name=slohse` | CONFIRMED |
| 17 | Bad form input stays readable | missing project choice → `请选择目标任务项目`; `full_name=oops` → `请填写 owner/repo，示例：…` (before the fix Axum returned `Failed to deserialize form body`) | CONFIRMED |
| 18 | Local edits newer than GitHub win (live) | needs a GitHub-side change; the ordering is proven by `synced_issue_upsert_follows_the_conflict_rule` | UNIT ONLY |
| 19 | Mobile-width layout of the new page | in-app browser viewport unavailable (`Browser target debugger is already in use` after a form submit); re-check after the stage 2 deploy | PENDING |
| 20 | Private repository sync from production | not attempted; production has no connector yet | PENDING |

## Interface

New page [templates/admin/github.html](file:///Users/pengtianyu/projects/management/kb/templates/admin/github.html), reachable from the 系统管理 section of every admin page (`🐙 GitHub 同步`, inserted in all 9 inline sidebars and in `templates/admin/macros.html`).

Routes in [src/main.rs](file:///Users/pengtianyu/projects/management/kb/src/main.rs):

| Route | Handler | Effect |
| --- | --- | --- |
| `GET /admin/github` | `admin_github_page` | connectors, watched repositories, projects, schedule, last 20 runs |
| `POST /admin/github/connectors` | `admin_github_connector_add` | save, then probe `GET /user` |
| `POST /admin/github/connectors/:id/test` | `admin_github_connector_test` | re-probe and store the outcome |
| `POST /admin/github/connectors/:id/token` | `admin_github_connector_token` | replace token (blank keeps it), then probe |
| `POST /admin/github/connectors/:id/toggle` · `/delete` | `admin_github_connector_toggle` · `admin_github_connector_delete` | stop / remove without touching tasks |
| `POST /admin/github/repos` | `admin_github_repo_add` | watch a repository into a project |
| `POST /admin/github/repos/:id/sync` · `/toggle` · `/delete` | `admin_github_repo_sync` … | one repository |
| `POST /admin/github/sync` | `admin_github_sync_all` | every enabled repository |
| `POST /admin/github/settings` | `admin_github_settings` | `github_sync_interval_minutes`, 0 = off |

`github_auto_sync_loop` is spawned in `main` and wakes every 60 s. It reads the plan list, releases the `Mutex<Connection>`, then does HTTP, so a slow GitHub answer cannot stall a page render.

## Not In This Stage

- No GitHub badge, issue link or repository panel inside `/tasks`, `/projects/:id` yet — stage 2. The data is already in `tasks.github_issue_url`.
- Auto-sync defaults to `0` (off). Nothing runs until an administrator sets an interval.
- Issue dates are not imported: GitHub has no due date, so `start_date` / `due_date` stay empty and the calendar view shows no synced task.
- Milestones, epics and comments are not synced; only the issue itself.
- No reverse direction (creating a GitHub issue from a task).
- Assignee matching needs the local `username` / `en_name` / `display_name` to equal the GitHub login. Feishu-created accounts will usually not match, so most imported tasks arrive unassigned.
- Timestamps are stored and displayed in UTC, matching `CURRENT_TIMESTAMP` everywhere else in this app.
- The GitHub token lives in the SQLite file (same placement as `settings.ai_api_key`), so it is inside the nightly backup.

## Cleanup And Rollback

- Test instance: PID 60604 on 46100, `/tmp/kb-gh-test/` holds a copy of `kb.db` that contains a real GitHub token — delete the directory when the review ends.
- The token was supplied through `$(gh auth token)` shell expansion, so it was never typed into a file, the repository or a log. It does appear in this chat transcript as an MCP config block; rotate it from GitHub → Settings → Developer settings if the session log is shared.
- The local instance that had been listening on 8080 was stopped by a broad `pkill -f target/release/kb`; it was restarted from the repository directory and now reports `version=5` on `kb.db`.
- Code rollback: `git revert` the two commits below; no production change exists yet.
