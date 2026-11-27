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

## Production Deployment (2026-11-28)

Deployed to `kb.techxartisan.com` on the `bbot@xian` host.

| Item | Value |
| --- | --- |
| Working tree on host | `/home/bbot/projects/kb` — not a git repository, so the change was delivered by `rsync --checksum` |
| Files transferred | `src/main.rs`, `src/db.rs`, `src/tasks.rs`, 17 templates under `templates/` |
| Files already identical | `src/mcp.rs`, `Cargo.toml`, `Cargo.lock` (rsync listed nothing to send) |
| Post-sync hash check | `src/main.rs a83eb27d…`, `src/db.rs 9407d266…`, `src/tasks.rs 24a6610d…` — byte-identical to the committed tree |
| Build | `cargo build --release` → `Finished release profile in 26.13s`, exit 0 |
| Tests on host | `cargo test --release` → `23 passed; 0 failed`, exit 0 |
| Pre-deploy snapshot | `~/projects/kb/backups/kb.pre-task-deploy-20261127_224631.db` (1,015,808 bytes, python `sqlite3.backup`, consistent online copy) |
| Service | `systemctl --user restart kb` → `active`, new PID 945168, listening on `0.0.0.0:46000` |

`deploy.sh` was deliberately not executed. It writes `/etc/systemd/system/kb.service` with `FEISHU_APP_ID=your_app_id` placeholders and restarts that system unit, while production actually runs the **user** unit `~/.config/systemd/user/kb.service` (`KB_PORT=46000`, real Feishu credentials, placeholder count `0`). Running it would have shadowed the live service with a credential-less duplicate.

### Migration result on production data

Dry run first, against a copy of the real `kb.db`:

```
Backfilled 156 Feishu project memberships
Database ready: version=4, users=14, articles=145, projects=12, tasks=0
```

Same two lines appeared in the live journal after the restart. Database state after the upgrade:

```
version=4  users=14  feishu_users=13  projects=12  articles=145
members_total=168  owners=12  member_role_rows=156
projects_without_any_member=0
feishu_user_missing_from_a_project=0
member_counts_per_project=[14, 14, 14, 14, 14]
```

That is the rule exactly: 12 projects × 13 Feishu accounts = 156 `member` rows, plus the owner row each previously ownerless project received from the stage-1 backfill. No article or user was lost.

### Live HTTP checks

| Request | Result |
| --- | --- |
| `https://kb.techxartisan.com/` | 303 |
| `https://kb.techxartisan.com/login` | 200, in-app browser rendered 登录 - TxA企业知识库 with the Feishu login button |
| `/admin/tasks`, `/admin/tasks/1` | 303 → `/login` (route exists, gated) |
| `/admin/projects`, `/admin/users` | 303 → `/` (route exists, gated) |
| `/admin/definitely-not-a-route` | 404 (contrast: unknown paths do not redirect) |

## Follow-ups

1. Commit split is done: `0aa40e6` MCP, `b4f508d` backup/ops, `8e8e5d9` task management, `c3e068e` Feishu membership rule. `main` is 7 commits ahead of `origin/main` — not pushed, awaiting approval.
2. Left uncommitted on purpose: `kb/.mcp.json`, `kb/mcp-config.json` (local SSH client config), `kb/check_db.py`, `kb/check_article_images.py`, `kb/convert_all_images_to_webp.py`, `.DS_Store`.
3. PENDING — click 同步飞书用户 once in production to close the live-sync path (the host has real credentials, so the button now works end to end).
4. Done in the follow-up commit: `deploy.sh` now matches how the host actually runs. It deploys the systemd **user** unit, reads credentials from `~/.config/kb/kb.env` (0600) instead of inlining placeholders, snapshots `kb.db` before the restart, verifies `/login` and the Feishu redirect, and prints the rollback command. `kb-backup.service` was also carrying a Mac path (`/Users/pengtianyu/...`), which would have failed the first 03:00 backup run; it now points at `/home/bbot/projects/kb/backup.sh`. Verified by two consecutive runs from the dev machine: `SECOND_RUN_EXIT=0`, second run reported `keeping existing …/kb.env` with no unit change, service `active`, `Feishu login redirects correctly`.
5. Done in `d13ebe2`: the Feishu callback no longer logs token endpoint bodies. `feishu_response_status` reports only `code`, `msg` and byte length, and parse failures log the serde error instead of the raw body. Production proof after the restart at 23:02:

   ```
   Feishu app_access_token response: code=0 msg=ok bytes=166
   Feishu user_access_token response: code=20003 msg=The code passed is invalid. ... bytes=105
   ```

   Residual exposure: entries written before the fix are still in the user journal, with the last leaked login at 22:53. Access tokens expire within 7200s and refresh tokens within 259200s, so the window closes on its own; clearing them needs journal rotation/vacuum, which requires root on the host.
6. Linger is enabled (`Linger=yes`), verified by three further `./deploy.sh` runs that no longer warn and by `default.target.wants/kb.service` plus `timers.target.wants/kb-backup.timer`.
7. `src/main.rs:1904` still prints whole Feishu department API responses, which carries directory data rather than credentials.

