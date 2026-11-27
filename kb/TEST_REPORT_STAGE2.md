# Stage 2 Test Report: Task CRUD, Comments, Members and CSRF

Date: 2026-11-27  
Environment: local test deployment  
URL: http://127.0.0.1:8090  
Process: `kb` PID 7026  
Database: `kb.db`, schema version 3  
Latest backup before deployment changes: `backups/kb.pre-task-phase1-20261127_220953.db`

## Result

Stage 2 passed with two non-blocking browser-tool limitations.

| Area | Result | Evidence |
|---|---:|---|
| Unit/service tests | PASS | `cargo test --bin kb`: 17 passed, 0 failed |
| Release build | PASS | `cargo build --release --bin kb` succeeded |
| Session CSRF migration | PASS | Startup report shows schema version 3 |
| Task creation | PASS | Browser form created task ID 2 with high priority and 2026-12-05 due date |
| Task detail | PASS | Project, assignee, status, priority, dates, description and creator render correctly |
| Activity logging | PASS | Final database contains 3 activities: created, commented, status_changed |
| Comments | PASS | Browser comment rendered and stored |
| Status update | PASS | Status changed to Done; completed date `2026-11-27` |
| Global task list | PASS | Task appears with project, assignee, status, priority and due date |
| Query filters | PASS | `status=done` returned the completed task; empty numeric filters accepted after fix |
| Project summary | PASS | One task, zero overdue, completion rate 100% |
| Last-owner protection | PASS | Removal redirected to `?error=last_owner`; membership retained |
| Unauthenticated access | PASS | `/admin/tasks` returned HTTP 303 and redirected away from task data |
| CSRF validation | PASS | Wrong token redirected to `?error=csrf`; task remained Done |
| Mobile layout | PASS | Browser viewport 531x593 had no horizontal document overflow |
| Existing articles | PASS | 150 articles remain; article and dashboard pages verified in Stage 1 |

## Browser Flow Executed

1. Logged in at `/login`.
2. Opened `/admin/projects` and created `阶段2验收项目`.
3. Confirmed the project row links to `/admin/projects/3`.
4. Opened the project detail page.
5. Verified project membership form and owner status.
6. Submitted the task creation form:
   - Title: `完成浏览器验收任务`
   - Priority: 高
   - Due date: 2026-12-05
   - Description: 验证任务创建、评论、状态和活动记录。
7. Reached `/admin/tasks/2` after creation.
8. Verified the activity `Admin · created`.
9. Added a comment and verified it appeared with a `commented` activity.
10. Changed the task to 已完成.
11. Verified:
    - Status: 已完成
    - Completion date: 2026-11-27
    - Activity `status_changed`
    - Project summary completion: 100%
12. Opened `/admin/tasks` and verified the task appears.
13. Applied the 已完成 status filter and verified the same task remains visible.
14. Attempted to remove the only project owner.
15. Verified the page displays `项目必须保留至少一名负责人` and the membership is not removed.
16. Submitted a task status request with an invalid CSRF token.
17. Verified the redirect contains `error=csrf` and the task status was unchanged.

## Final Data State

- Users: 1
- Articles: 150
- Projects: 1 (`阶段2验收项目`)
- Project members: 1
- Tasks: 1 (`完成浏览器验收任务`, Done)
- Comments: 1
- Activities: 3
- Schema version: 3
- `PRAGMA integrity_check`: ok
- `PRAGMA foreign_key_check`: no violations
- Unauthenticated `/admin/tasks`: HTTP 303

## Issues Found and Fixed

1. The first filter submission returned HTTP 422 because empty numeric query fields (`project_id=` and `assignee_id=`) were deserialized directly as `Option<i64>`.
   - Fix: query IDs are parsed from strings after trimming.
   - The filter page was verified again successfully after rebuild and redeploy.

## Limitations

1. The in-app Browser was not providing a visible attached surface during pointer operations. Form fill and DOM submission succeeded, and accessibility snapshots were captured, but native pointer clicks and screenshots were unavailable. The in-app Browser pane must be visible for future drag-and-drop and visual screenshot acceptance.
2. A missing CSRF field currently produces HTTP 422 from form deserialization before the handler can render the friendlier redirect. A wrong but present token correctly produces the `csrf` error redirect. This is acceptable for Stage 2 security behavior but can be improved.
3. Legacy project create/delete forms remain without CSRF protection. CSRF is enforced for the new task and project-member routes.
4. The pre-existing local instance on port 8080 still shares the same database and was not stopped.

## Stage Gate Decision

Stage 2 is accepted for Stage 3:

- Task create, edit, status update, comments and activity history are usable through SSR pages.
- Server-side permission checks and project membership management are in place.
- The approved test data is intentionally retained so the UI can be reviewed.
- Next stage should add the board view, calendar view and project tracking enhancements.
