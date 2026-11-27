# Feishu Directory as Project Membership: Test Report

Date: 2026-11-27  
Requirement: 飞书里面的成员就是项目的成员  
Environment: local test deployment on an isolated database copy  
URL: http://localhost:8093  
Process: `target/debug/kb`, test PID 24105 (stopped after the run)  
Database: `/tmp/kb-feishu-test/kb.db` (copy of `kb.db`, seeded), schema version 3 → 4  
Production deployment: not performed  
Git commit: not performed

## Result

PASS for local review. Every user that carries a Feishu identity (`users.feishu_open_id`) is now automatically a `member` of every project, through four independent paths: startup migration, project creation, Feishu contact sync, and Feishu login. Local-only accounts (username/password registration) are still excluded and still see no projects.

## Behaviour Implemented

| Trigger | Code path | Effect |
| --- | --- | --- |
| App start, upgrade to schema 4 | `db::initialize` → `backfill_feishu_project_members` | One-time catch-up: existing Feishu accounts join existing projects |
| Admin creates a project | `admin_create_project` → `tasks::add_feishu_members(db, Some(id))` | New project starts with creator as `owner` plus all Feishu accounts as `member` |
| Admin clicks 同步飞书用户 | `admin_sync_feishu_users` → `tasks::add_feishu_members(db, None)` | Directory users written to `users`, then mirrored into all projects |
| Feishu OAuth login | `auth_feishu_callback` → `tasks::add_feishu_members(db, None)` | A first-time Feishu login joins every existing project |

Rules held by all four paths:

- Only users with a non-null `feishu_open_id` are mirrored.
- Existing membership rows are never rewritten, so a hand-promoted `owner` is not demoted.
- The statement is `INSERT ... SELECT ... WHERE NOT EXISTS`, so re-running it adds nothing.
- Removing a member stays effective until the next trigger, which re-mirrors the Feishu directory. This is stated in the project page copy.

## Files Changed

- [src/tasks.rs](file:///Users/pengtianyu/projects/management/kb/src/tasks.rs) — `add_feishu_members`, plus membership test.
- [src/db.rs](file:///Users/pengtianyu/projects/management/kb/src/db.rs) — schema version 4 and the upgrade backfill, plus migration test.
- [src/main.rs](file:///Users/pengtianyu/projects/management/kb/src/main.rs) — three call sites, `UsersQuery`, sync notice.
- [templates/admin/users.html](file:///Users/pengtianyu/projects/management/kb/templates/admin/users.html) — result banner and confirm text.
- [templates/admin/project_detail.html](file:///Users/pengtianyu/projects/management/kb/templates/admin/project_detail.html) — membership source hint.

## Automated Verification

Command: `cargo test`

```
test result: ok. 23 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

New tests:

- `tasks::tests::feishu_directory_members_mirror_into_projects` — single-project scope, all-project scope, Feishu-only filter, owner preserved, zero rows on re-run, removed member re-added.
- `db::tests::feishu_members_are_backfilled_when_upgrading` — version 3 → 4 adds the memberships, re-running the step adds no duplicate rows.

## Upgrade Evidence (real binary, real migration)

Test copy seeded at schema version 3 with 2 Feishu users, 1 project, 0 memberships, then started with the pre-change binary:

```
Database ready: version=3, users=2, articles=150, projects=1, tasks=0
```
`project_members` rows after that run: `0`.

Same directory started with the new binary:

```
Backfilled 2 Feishu project memberships
Database ready: version=4, users=2, articles=150, projects=1, tasks=0
```

`project_members` after the upgrade:

```
4 | 迁移前既有项目 | 飞书-爱丽丝 | member
4 | 迁移前既有项目 | 飞书-鲍勃 | member
```

## Browser Verification

Executed in the in-app browser against http://localhost:8093. Native pointer input is unavailable while the in-app viewport is detached (`NATIVE_BROWSER_VIEWPORT_UNAVAILABLE`), so form submission used the page's own `form.submit()` through the browser scripting bridge; every assertion below was read back from the rendered DOM, not from the database.

| # | Check | Result |
| --- | --- | --- |
| 1 | Register `admin` → session, `/admin/projects` reachable | CONFIRMED |
| 2 | Pre-existing project `/admin/projects/4` shows 项目成员（2）with both Feishu users as 成员 | CONFIRMED |
| 3 | Membership hint text rendered on the project page | CONFIRMED |
| 4 | Create project 飞书成员自动加入项目 → 项目成员（3）: creator 负责人 + both Feishu users 成员 | CONFIRMED |
| 5 | 新建任务 assignee dropdown lists both Feishu users | CONFIRMED |
| 6 | Create task assigned to 飞书-爱丽丝 → lands on `/admin/tasks/6`, 负责人：飞书-爱丽丝, activity `created` | CONFIRMED |
| 7 | `/admin/users?sync_success=true&updated=2&created=1&members=6` renders the notice 飞书同步完成…新增项目成员关系 6 条 | CONFIRMED |
| 8 | Sync button confirm text mentions project membership | CONFIRMED |
| 9 | Register `localuser` (no Feishu identity) → project 5 shows 项目成员（3）unchanged, no membership row | CONFIRMED |
| 10 | `localuser` opening `/admin/projects/5` is redirected to `/`; `/admin/tasks` shows 暂无可见任务 and only 全部 in the project filter | CONFIRMED |
| 11 | Regression after re-login as admin: board `/admin/tasks?view=board` renders 5 columns with the new task in 待办 | CONFIRMED |
| 12 | Regression: calendar `/admin/tasks?view=calendar` renders 任务日历 for 2026-11 with the month grid and month navigation | CONFIRMED |

Not exercised locally:

- PENDING — the live 同步飞书用户 button end to end. `FEISHU_APP_ID` / `FEISHU_APP_SECRET` are not present in this shell, so the handler returns before the mirroring call. The code path and its notice are covered by the unit test and checks 7-8; a run with real credentials is still needed on the deployment host.
- PENDING — the Feishu OAuth login catch-up. It requires a real browser OAuth round trip against the tenant app; only the SQL call site was reviewed and unit-tested.

## Cleanup

- Test process on 8093 stopped; port verified free.
- `/tmp/kb-feishu-test` (database copy, symlinks, logs) deleted.
- The untouched working database was re-checked afterwards: `users=1, projects=0, tasks=0, members=0, version=3`.
- The pre-existing local instance `./target/release/kb` (PID 70727, port 8080) was left running and was never sent a request.

## Remaining Steps

1. Confirm the interpretation: 全部飞书通讯录成员 = 每个项目的成员 (no per-project selection).
2. Run the Feishu sync once on the deployment host to close the two PENDING checks.
3. Commit the change set separately from the earlier task-management work.
4. Production deployment only on explicit approval.
