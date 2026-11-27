# Stage 3 Test Report: Board, Calendar and Project Tracking

Date: 2026-11-27  
Environment: local test deployment  
URL: http://127.0.0.1:8090  
Process: `kb` PID 10599  
Database: `kb.db`, schema version 3  
Reports: `TEST_REPORT_STAGE1.md`, `TEST_REPORT_STAGE2.md`

## Result

Stage 3 passed. The task module now supports three working views and project tracking.

| Area | Result | Evidence |
|---|---:|---|
| Unit and migration tests | PASS | `cargo test --bin kb`: 21 passed, 0 failed |
| Release build | PASS | `cargo build --release --bin kb` completed |
| Backend formatting | PASS | `rustfmt --edition 2021 --check src/db.rs src/tasks.rs` completed |
| View navigation | PASS | List, board and calendar links appear on all task views |
| Board grouping | PASS | Five fixed status columns rendered |
| Board dropdown update | PASS | Task 3 moved Todo → In Progress through card form |
| Drag handlers | PASS | Five drop zones and four draggable cards were present |
| Drag event chain | PASS | Simulated dragstart/dragover/drop moved task 5 In Review → Done |
| Drag CSRF endpoint | PASS | Fetch completed successfully and page reload occurred |
| Drag activity persistence | PASS | Task 5 recorded `status_changed` with `{"from":"in_review","to":"done"}` |
| Calendar month layout | PASS | 2026-12 produced six 7-day weeks |
| Calendar due-date placement | PASS | Tasks appeared on 2026-11-30, 12-05, 12-10 and 12-20 |
| Calendar navigation | PASS | Links moved to 2026-11 and 2027-01 |
| Project summary | PASS | 4 total tasks, 2 in progress, 0 overdue, 25% completion |
| Member workload | PASS | Workload table rendered; zero open tasks correctly shown for unassigned tasks |
| Recent project activity | PASS | Status, comment and creation activities displayed in reverse chronological order |
| Unauthenticated access | PASS | Calendar and board routes returned HTTP 303 |
| Mobile layout | PASS | 531x593 viewport showed no document-level horizontal overflow |
| Existing content | PASS | 150 articles and 1 user remained after migration and testing |

## Browser Flows Executed

1. Logged in to the local deployment.
2. Navigated list → board → calendar and back.
3. Verified board columns:
   - Todo
   - In Progress
   - In Review
   - Done
   - Cancelled
4. Used a board card dropdown to move `看板待办任务` to In Progress.
5. Reloaded the board and confirmed counts:
   - Todo: 0
   - In Progress: 2
   - In Review: 1
   - Done: 1
   - Cancelled: 0
6. Verified JavaScript drag handlers and CSRF embedding:
   - `dragTask` present
   - `dropTask` present
   - five status drop zones
   - four draggable task cards
7. Dispatched the HTML5 `dragstart`, `dragover` and `drop` sequence from the In Review card to the Done column.
8. Confirmed automatic reload and server-side change:
   - Task 5 status: Done
   - Completed date: 2026-11-27
   - Activity: `status_changed`
9. Opened calendar for 2026-12.
10. Confirmed tasks were placed on their due dates and the grid had 42 date cells.
11. Opened project 3 and verified tracking cards:
    - Total: 4
    - In progress: 2
    - Overdue: 0
    - Completion: 25%
12. Verified project member workload and recent activity lists.

## Final Data State

- Users: 1
- Articles: 150
- Projects: 1
- Tasks: 4
- Comments: 1
- Activities: 5
- Schema version: 3
- `PRAGMA integrity_check`: ok
- `PRAGMA foreign_key_check`: no violations

## Limitations

1. The in-app Browser viewport remained hidden, so native pointer drag and screenshots were unavailable. The drag logic was tested by dispatching the browser DragEvent API and verifying the CSRF-protected endpoint reload path.
2. Calendar mobile testing at 531px had no page overflow, but individual calendar cells become compact. A future responsive enhancement can switch to an agenda view below the mobile breakpoint.
3. Three existing admin sidebar links were updated globally; no unrelated layout refactor was performed.
4. The pre-existing 8080 instance remains active and shares this database. It was not stopped.

## Stage Gate Decision

Stage 3 is accepted. The first usable Jira-like task workflow is deployed locally and can be reviewed at:

- List: http://127.0.0.1:8090/admin/tasks
- Board: http://127.0.0.1:8090/admin/tasks?view=board
- Calendar: http://127.0.0.1:8090/admin/tasks?view=calendar
- Project: http://127.0.0.1:8090/admin/projects/3
