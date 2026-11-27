# Task Management Feature: Final Acceptance Report

Date: 2026-11-27  
Delivered scope: Stages 1-3  
Local test URL: http://127.0.0.1:8090  
Local service: `kb` PID 10599  
Schema version: 3  
Deployment type: local test instance only  
Production deployment: not performed  
Git commit: not performed

## Final Result

PASS for local review. Task management now supports project membership, assignment, workflow status, comments, activity history, CSRF-protected task mutations, and list/board/calendar views.

## Delivered Capabilities

### Projects and members

- Project detail pages.
- Admin and owner project-member management.
- Owner/member permission roles.
- Existing projects backfilled with an owner.
- New projects automatically receive their creator as owner.
- A project cannot lose its final owner.
- A project with tasks cannot be hard-deleted.

### Tasks

- Global task list with project, assignee, status, priority, keyword, and overdue filters.
- Task creation.
- Task field editing.
- Five statuses: todo, in progress, in review, done, cancelled.
- Four priorities: low, medium, high, urgent.
- Start date and due date.
- Single assignee.
- Automatic completion date.
- Comments.
- Activity history.
- Permission-based UI and server-side operation checks.

### Views

- List: table and filters.
- Board: five status columns, desktop drag-and-drop, and accessible status dropdown fallback.
- Calendar: six-week month grid and previous/next navigation.
- Project detail: task list, summary metrics, member workload, and recent activity.

## Final Verification Evidence

### Automated

- `cargo test --bin kb`: **21 passed, 0 failed**
- `cargo build --release --bin kb`: succeeded
- `rustfmt --edition 2021 --check src/db.rs src/tasks.rs`: succeeded
- Migration target version: 3
- SQLite integrity check: ok
- SQLite foreign-key check: no violations

### Browser and route checks

- Login: HTTP 200.
- Unauthenticated protected routes:
  - `/admin/articles`: 303
  - `/admin/tasks`: 303
  - `/admin/tasks?view=board`: 303
  - `/admin/tasks?view=calendar`: 303
  - `/admin/projects/3`: 303
- Task creation, edit form visibility, comment, status, and history tested.
- Board grouped all tasks correctly.
- Board card dropdown updated task status and persisted it.
- DragEvent sequence updated task 5 from In Review to Done.
- Task 5 received completion date `2026-11-27`.
- Drag change persisted `status_changed` activity.
- Calendar showed 2026-12 in six weeks and placed tasks by due date.
- Previous/next month navigation linked to 2026-11 and 2027-01.
- Project tracking showed 4 total, 2 completed, 50% completion, member workload and recent activity.
- 531x593 viewport showed no page-level horizontal overflow.

### Non-admin permission test

A real `stage4-member` account was registered and added as a project member.

Confirmed through the browser:

- Project list remains admin-only.
- Member can view project and task pages.
- Member can comment.
- Member can update status only for tasks assigned to them.
- Member sees no task field editing form.
- Member sees no project member management controls.
- Unassigned tasks do not show the member status editor.

### CSRF

- All new task and project-member POST forms include a session-bound token.
- A request without the token is rejected by form validation.
- A request with the wrong token redirects to `?error=csrf`.
- Wrong-token test did not change the task status.

### Backup recovery

Recovered from `backups/kb.stage3-final-20261127_223822.db` into a temporary database:

- First startup: HTTP 200, schema version 3.
- Second startup: HTTP 200, version and row counts unchanged.
- Integrity check: ok.
- Foreign-key check: no violations.
- Restored content:
  - 150 articles
  - 1 user in the backup
  - 4 tasks
  - 5 activities

## Final Live Data

- Users: 2
- Articles: 150
- Projects: 1
- Tasks: 4
- Project members: 2
- Comments: 1
- Activities: 5
- Schema version: 3

Test project, member and tasks are intentionally retained so the feature can be reviewed at http://127.0.0.1:8090/admin/tasks.

## Files Added

- `src/db.rs`
- `src/tasks.rs`
- `templates/admin/tasks.html`
- `templates/admin/project_detail.html`
- `templates/admin/task_detail.html`
- `templates/admin/task_board.html`
- `templates/admin/task_calendar.html`
- `TEST_REPORT_STAGE1.md`
- `TEST_REPORT_STAGE2.md`
- `TEST_REPORT_STAGE3.md`
- `TEST_REPORT_FINAL.md`

## Known Limitations and Follow-up Work

1. Production deployment was not run. The existing `deploy.sh` targets a Linux/systemd environment and would require separate approval.
2. The old local instance on port 8080 is still running and shares the same database. It was not stopped or modified.
3. Screenshots are absent because the in-app browser viewport remained hidden. Functional verification used accessibility snapshots, form interaction and JavaScript event assertions.
4. The legacy article editor appended rather than replaced content in this automated edit test; the article update route itself succeeded. This appears to be a pre-existing EasyMDE interaction issue and was not part of the task-module changes.
5. Existing project create/delete forms are still legacy and CSRF-protected only for the new task/member workflow.
6. Sessions currently have no expiry cleanup, a pre-existing project issue.
7. Drag-and-drop is HTML5-based. A dedicated touch-drag improvement may be worthwhile on real mobile devices.
8. No code has been committed.

## Release Readiness

The feature is ready for manual product review on the local instance. Before production:

1. Stop using two application instances against the same SQLite database.
2. Run the final production database backup.
3. Deploy and migrate during a controlled window.
4. Re-run the protected-route, CSRF, board-drag and calendar checks in the deployed environment.
5. Confirm commit/push and production deployment separately.

## Post-Acceptance Cleanup

- Cleanup backup: `backups/kb.pre-test-cleanup-20261127_224401.db`
- Local test instance on port 8090 stopped.
- Existing port 8080 instance left running and untouched.
- Deleted the acceptance-test project, all four tasks, all test comments and activities.
- Deleted the `stage4-member` test account and its sessions.
- Removed the temporary deployment logs under `target/`.
- Final cleaned database state:
  - Users: 1 (`admin`)
  - Articles: 150
  - Projects: 0
  - Tasks: 0
  - Project members: 0
  - Comments: 0
  - Activities: 0
  - Schema version: 3
- `PRAGMA integrity_check`: ok
- `PRAGMA foreign_key_check`: no violations
