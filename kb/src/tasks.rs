#![allow(dead_code)]

use chrono::{Datelike, Duration, NaiveDate, Utc};
use rusqlite::{named_params, params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectMemberRole {
    Owner,
    Member,
}

impl ProjectMemberRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "owner" => Ok(Self::Owner),
            "member" => Ok(Self::Member),
            _ => Err(format!("Unknown project member role: {}", value)),
        }
    }
}

impl fmt::Display for ProjectMemberRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Owner => "负责人",
            Self::Member => "成员",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Todo,
    InProgress,
    InReview,
    Done,
    Cancelled,
}

impl TaskStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "todo" => Ok(Self::Todo),
            "in_progress" => Ok(Self::InProgress),
            "in_review" => Ok(Self::InReview),
            "done" => Ok(Self::Done),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(format!("Unknown task status: {}", value)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskPriority {
    Low,
    Medium,
    High,
    Urgent,
}

impl TaskPriority {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "urgent" => Ok(Self::Urgent),
            _ => Err(format!("Unknown task priority: {}", value)),
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Todo => "待办",
            Self::InProgress => "进行中",
            Self::InReview => "待验收",
            Self::Done => "已完成",
            Self::Cancelled => "已取消",
        })
    }
}

impl fmt::Display for TaskPriority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Low => "低",
            Self::Medium => "中",
            Self::High => "高",
            Self::Urgent => "紧急",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    pub id: i64,
    pub project_id: i64,
    pub title: String,
    pub description: String,
    pub status: TaskStatus,
    pub priority: TaskPriority,
    pub assignee_id: Option<i64>,
    pub start_date: Option<String>,
    pub due_date: Option<String>,
    pub created_by_id: Option<i64>,
    pub created_by_name: String,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub github_url: Option<String>,
    pub github_synced_at: Option<String>,
}

pub fn classification_fingerprint(task: &TaskRecord) -> String {
    let mut hasher = DefaultHasher::new();
    task.id.hash(&mut hasher);
    task.title.hash(&mut hasher);
    task.description.hash(&mut hasher);
    task.status.as_str().hash(&mut hasher);
    task.priority.as_str().hash(&mut hasher);
    task.start_date.hash(&mut hasher);
    task.due_date.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

impl TaskRecord {
    pub fn start_date_value(&self) -> String {
        self.start_date.clone().unwrap_or_default()
    }

    pub fn due_date_value(&self) -> String {
        self.due_date.clone().unwrap_or_default()
    }

    pub fn completed_at_value(&self) -> String {
        self.completed_at.clone().unwrap_or_else(|| "-".to_string())
    }

    pub fn assignee_id_value(&self) -> String {
        self.assignee_id
            .map(|assignee_id| assignee_id.to_string())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct ProjectMember {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub role: ProjectMemberRole,
    pub responsible: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectAccess {
    pub user_id: i64,
    pub project_id: i64,
    pub is_admin: bool,
    pub member_role: Option<ProjectMemberRole>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectAction {
    View,
    ManageMembers,
    CreateTask,
    EditTask,
    AssignTask,
    CancelTask,
    DeleteTask,
    Comment,
}

impl ProjectAccess {
    pub fn is_member(&self) -> bool {
        self.member_role.is_some()
    }

    pub fn can(&self, action: ProjectAction) -> bool {
        if self.is_admin {
            return true;
        }

        match action {
            ProjectAction::View | ProjectAction::Comment => self.is_member(),
            ProjectAction::ManageMembers
            | ProjectAction::CreateTask
            | ProjectAction::EditTask
            | ProjectAction::AssignTask
            | ProjectAction::CancelTask
            | ProjectAction::DeleteTask => self.member_role == Some(ProjectMemberRole::Owner),
        }
    }
}

pub fn project_member_role(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
) -> Result<Option<ProjectMemberRole>, String> {
    let role = conn
        .query_row(
            "SELECT role FROM project_members WHERE project_id = ?1 AND user_id = ?2",
            params![project_id, user_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| format!("Failed to load project membership: {}", error))?;

    match role {
        None => Ok(None),
        Some(role) => ProjectMemberRole::parse(&role).map(Some),
    }
}

pub fn build_project_access(
    conn: &Connection,
    user_id: i64,
    project_id: i64,
    is_admin: bool,
) -> Result<ProjectAccess, String> {
    let member_role = project_member_role(conn, project_id, user_id)?;
    Ok(ProjectAccess {
        user_id,
        project_id,
        is_admin,
        member_role,
    })
}

pub fn can_update_task_status(access: &ProjectAccess, assignee_id: Option<i64>) -> bool {
    access.is_admin
        || access.member_role == Some(ProjectMemberRole::Owner)
        || assignee_id == Some(access.user_id)
}

pub fn project_exists(conn: &Connection, project_id: i64) -> Result<bool, String> {
    let value: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
            [project_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to load project: {}", error))?;
    Ok(value != 0)
}

pub fn get_task(conn: &Connection, task_id: i64) -> Result<Option<TaskRecord>, String> {
    conn.query_row(
        "SELECT id, project_id, title, description, status, priority, assignee_id,
                start_date, due_date, created_by_id, created_by_name, created_at,
                updated_at, completed_at, github_issue_url, github_synced_at
         FROM tasks WHERE id = ?1",
        [task_id],
        map_task,
    )
    .optional()
    .map_err(|error| format!("Failed to load task: {}", error))
}

fn map_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    let status: String = row.get(4)?;
    let priority: String = row.get(5)?;
    let status = TaskStatus::parse(&status).map_err(|error| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error)))
    })?;
    let priority = TaskPriority::parse(&priority).map_err(|error| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error)))
    })?;

    Ok(TaskRecord {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        status,
        priority,
        assignee_id: row.get(6)?,
        start_date: row.get(7)?,
        due_date: row.get(8)?,
        created_by_id: row.get(9)?,
        created_by_name: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        completed_at: row.get(13)?,
        github_url: row.get(14)?,
        github_synced_at: row.get(15)?,
    })
}

pub fn count_tasks_for_project(conn: &Connection, project_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT COUNT(*) FROM tasks WHERE project_id = ?1",
        [project_id],
        |row| row.get(0),
    )
    .map_err(|error| format!("Failed to count project tasks: {}", error))
}

pub fn add_project_member(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
    role: ProjectMemberRole,
) -> Result<(), String> {
    if !project_exists(conn, project_id)? {
        return Err("Project does not exist".to_string());
    }

    let user_exists: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id = ?1)",
            [user_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to load user: {}", error))?;
    if user_exists == 0 {
        return Err("User does not exist".to_string());
    }

    conn.execute(
        "INSERT INTO project_members (project_id, user_id, role)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(project_id, user_id) DO UPDATE SET role = excluded.role",
        params![project_id, user_id, role.as_str()],
    )
    .map_err(|error| format!("Failed to save project membership: {}", error))?;
    Ok(())
}

pub fn ensure_project_owner(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
) -> Result<(), String> {
    add_project_member(conn, project_id, user_id, ProjectMemberRole::Owner)
}

/// Mirrors the Feishu directory into project membership.
/// Existing rows keep their role so a hand-promoted owner is never demoted.
pub fn add_feishu_members(conn: &Connection, project_id: Option<i64>) -> Result<usize, String> {
    conn.execute(
        "INSERT INTO project_members (project_id, user_id, role)
         SELECT p.id, u.id, 'member'
           FROM projects p
           CROSS JOIN users u
          WHERE u.feishu_open_id IS NOT NULL
            AND (:project_id IS NULL OR p.id = :project_id)
            AND NOT EXISTS (
                    SELECT 1 FROM project_members pm
                    WHERE pm.project_id = p.id AND pm.user_id = u.id
                )",
        named_params! { ":project_id": project_id },
    )
    .map_err(|error| format!("Failed to mirror Feishu members into projects: {}", error))
}

pub fn remove_project_member(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
) -> Result<(), String> {
    let current_role = project_member_role(conn, project_id, user_id)?;
    if current_role == Some(ProjectMemberRole::Owner) {
        let owner_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM project_members WHERE project_id = ?1 AND role = 'owner'",
                [project_id],
                |row| row.get(0),
            )
            .map_err(|error| format!("Failed to count project owners: {}", error))?;
        if owner_count <= 1 {
            return Err("A project must retain at least one owner".to_string());
        }
    }

    conn.execute(
        "DELETE FROM project_members WHERE project_id = ?1 AND user_id = ?2",
        params![project_id, user_id],
    )
    .map_err(|error| format!("Failed to remove project member: {}", error))?;
    Ok(())
}

pub fn list_project_members(
    conn: &Connection,
    project_id: i64,
) -> Result<Vec<ProjectMember>, String> {
    let mut statement = conn
        .prepare(
            "SELECT pm.user_id, u.username, u.display_name, pm.role, pm.responsible
             FROM project_members pm
             JOIN users u ON u.id = pm.user_id
             WHERE pm.project_id = ?1
             ORDER BY CASE pm.role WHEN 'owner' THEN 0 ELSE 1 END, u.display_name, u.username",
        )
        .map_err(|error| format!("Failed to prepare project members: {}", error))?;

    let rows = statement
        .query_map([project_id], |row| {
            let role: String = row.get(3)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                role,
                row.get::<_, i64>(4)? != 0,
            ))
        })
        .map_err(|error| format!("Failed to query project members: {}", error))?;

    rows.map(|row| {
        row.map_err(|error| format!("Failed to read project member: {}", error))
            .and_then(|(user_id, username, display_name, role, responsible)| {
                ProjectMemberRole::parse(&role).map(|role| ProjectMember {
                    user_id,
                    username,
                    display_name,
                    role,
                    responsible,
                })
            })
    })
    .collect()
}

pub fn set_project_member_responsible(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
    responsible: bool,
) -> Result<(), String> {
    if project_member_role(conn, project_id, user_id)?.is_none() {
        return Err("User is not a project member".to_string());
    }

    conn.execute(
        "UPDATE project_members SET responsible = ?1 WHERE project_id = ?2 AND user_id = ?3",
        params![responsible as i64, project_id, user_id],
    )
    .map_err(|error| format!("Failed to update responsible team: {}", error))?;
    Ok(())
}

fn project_has_responsible_team(conn: &Connection, project_id: i64) -> Result<bool, String> {
    let value: i64 = conn
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM project_members
                 WHERE project_id = ?1 AND responsible = 1
             )",
            [project_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to check responsible team: {}", error))?;
    Ok(value != 0)
}

fn list_responsible_member_ids(conn: &Connection, project_id: i64) -> Result<Vec<i64>, String> {
    let mut statement = conn
        .prepare(
            "SELECT user_id FROM project_members
             WHERE project_id = ?1 AND responsible = 1
             ORDER BY user_id",
        )
        .map_err(|error| format!("Failed to prepare responsible team: {}", error))?;
    let rows = statement
        .query_map([project_id], |row| row.get::<_, i64>(0))
        .map_err(|error| format!("Failed to query responsible team: {}", error))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read responsible team: {}", error))
}

/// Once a project configures a responsible team, GitHub issues may only go to
/// that team; an empty team keeps the earlier all-members behaviour.
pub fn is_responsible_assignee(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
) -> Result<bool, String> {
    if !project_has_responsible_team(conn, project_id)? {
        return Ok(true);
    }
    let value: i64 = conn
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM project_members
                 WHERE project_id = ?1 AND user_id = ?2 AND responsible = 1
             )",
            params![project_id, user_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to check responsible membership: {}", error))?;
    Ok(value != 0)
}

pub fn validate_assignee_is_project_member(
    conn: &Connection,
    project_id: i64,
    assignee_id: Option<i64>,
) -> Result<(), String> {
    let Some(assignee_id) = assignee_id else {
        return Ok(());
    };

    if project_member_role(conn, project_id, assignee_id)?.is_none() {
        return Err("Task assignee must be a project member".to_string());
    }
    Ok(())
}

pub fn validate_github_assignee_binding(
    conn: &Connection,
    github_url: Option<&str>,
    current_assignee_id: Option<i64>,
    next_assignee_id: Option<i64>,
) -> Result<(), String> {
    if github_url.is_none() {
        return Ok(());
    }
    let Some(next_assignee_id) = next_assignee_id else {
        return Ok(());
    };
    // A pre-existing assignment made before the binding rule may stay until
    // somebody actually reassigns the issue.
    if Some(next_assignee_id) == current_assignee_id {
        return Ok(());
    }
    let bound: i64 = conn
        .query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM users
                 WHERE id = ?1 AND COALESCE(TRIM(github_login), '') <> ''
             )",
            [next_assignee_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to check GitHub binding: {}", error))?;
    if bound == 0 {
        return Err("GitHub issue 只能指派给已绑定 GitHub 账号的成员".to_string());
    }
    Ok(())
}

pub fn validate_github_assignee_team(
    conn: &Connection,
    project_id: i64,
    github_url: Option<&str>,
    current_assignee_id: Option<i64>,
    next_assignee_id: Option<i64>,
) -> Result<(), String> {
    if github_url.is_none() {
        return Ok(());
    }
    let Some(next_assignee_id) = next_assignee_id else {
        return Ok(());
    };
    // Same legacy allowance as the binding rule: changing other fields must not
    // force a reassignment of an issue handed out before the team existed.
    if Some(next_assignee_id) == current_assignee_id {
        return Ok(());
    }
    if !is_responsible_assignee(conn, project_id, next_assignee_id)? {
        return Err("GitHub issue 只能指派给该项目负责团队的成员".to_string());
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct TaskInput {
    pub project_id: i64,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: String,
    pub assignee_id: Option<i64>,
    pub start_date: String,
    pub due_date: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskLabelChip {
    pub id: i64,
    pub name: String,
    pub group_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskView {
    pub id: i64,
    pub project_id: i64,
    pub project_name: String,
    pub title: String,
    pub status: TaskStatus,
    pub priority: TaskPriority,
    pub assignee_id: Option<i64>,
    pub assignee_name: String,
    pub assignee_avatar_url: Option<String>,
    pub due_date: Option<String>,
    pub overdue: bool,
    pub can_update: bool,
    pub can_edit: bool,
    pub github_url: Option<String>,
    pub live_tooltip: String,
    pub live_days: Option<i64>,
    pub labels: Vec<TaskLabelChip>,
    pub github_assignee_ids: Vec<i64>,
}

impl TaskView {
    pub fn assignee_id_value(&self) -> String {
        self.assignee_id
            .map(|assignee_id| assignee_id.to_string())
            .unwrap_or_default()
    }

    pub fn can_assign_github(&self, user_id: &i64) -> bool {
        self.github_assignee_ids.contains(user_id)
    }

    pub fn due_date_value(&self) -> String {
        self.due_date.clone().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct TaskFilters {
    pub project_id: Option<i64>,
    pub assignee_id: Option<i64>,
    pub status: String,
    pub priority: String,
    pub keyword: String,
    pub overdue: bool,
    pub unfinished: bool,
    pub unassigned: bool,
    pub source: String,
    pub mine: bool,
    pub label_id: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskSummary {
    pub total: i64,
    pub unfinished: i64,
    pub todo: i64,
    pub in_progress: i64,
    pub in_review: i64,
    pub done: i64,
    pub cancelled: i64,
    pub overdue: i64,
    pub urgent: i64,
    pub high: i64,
    pub high_priority: i64,
}

pub fn summarize_tasks(tasks: &[TaskView]) -> TaskSummary {
    let mut summary = TaskSummary::default();
    for task in tasks {
        summary.total += 1;
        match task.status {
            TaskStatus::Todo => summary.todo += 1,
            TaskStatus::InProgress => summary.in_progress += 1,
            TaskStatus::InReview => summary.in_review += 1,
            TaskStatus::Done => summary.done += 1,
            TaskStatus::Cancelled => summary.cancelled += 1,
        }
        if !matches!(task.status, TaskStatus::Done | TaskStatus::Cancelled) {
            summary.unfinished += 1;
        }
        if task.overdue {
            summary.overdue += 1;
        }
        match task.priority {
            TaskPriority::Urgent => summary.urgent += 1,
            TaskPriority::High => summary.high += 1,
            TaskPriority::Medium | TaskPriority::Low => {}
        }
    }
    summary.high_priority = summary.urgent + summary.high;
    summary
}

#[derive(Debug, Clone)]
pub struct TaskComment {
    pub id: i64,
    pub author_name: String,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct TaskActivity {
    pub id: i64,
    pub actor_name: String,
    pub action: String,
    pub details: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSummary {
    pub total_tasks: i64,
    pub todo_count: i64,
    pub in_progress_count: i64,
    pub in_review_count: i64,
    pub done_count: i64,
    pub cancelled_count: i64,
    pub overdue_count: i64,
    pub completion_percent: i64,
}

#[derive(Debug, Clone)]
pub struct UserOption {
    pub id: i64,
    pub display_name: String,
    pub username: String,
    pub github_login: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProjectOption {
    pub id: i64,
    pub name: String,
}

fn normalize_date(value: &str) -> Result<Option<String>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() != 10 {
        return Err("日期必须使用 YYYY-MM-DD 格式".to_string());
    }
    Ok(Some(value.to_string()))
}

fn validate_text(value: &str, minimum: usize, maximum: usize, label: &str) -> Result<(), String> {
    let length = value.trim().chars().count();
    if length < minimum || length > maximum {
        return Err(format!(
            "{}长度必须在 {} 到 {} 个字符之间",
            label, minimum, maximum
        ));
    }
    Ok(())
}

fn in_transaction<T, F>(conn: &Connection, operation: F) -> Result<T, String>
where
    F: FnOnce(&Connection) -> Result<T, String>,
{
    conn.execute_batch("SAVEPOINT task_service")
        .map_err(|error| format!("Failed to start task transaction: {}", error))?;

    match operation(conn) {
        Ok(value) => {
            conn.execute_batch("RELEASE SAVEPOINT task_service")
                .map_err(|error| format!("Failed to commit task transaction: {}", error))?;
            Ok(value)
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT task_service");
            let _ = conn.execute_batch("RELEASE SAVEPOINT task_service");
            Err(error)
        }
    }
}

fn completed_at_for_status(status: TaskStatus, existing: Option<String>) -> Option<String> {
    if status != TaskStatus::Done {
        return None;
    }
    Some(existing.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string()))
}

pub(crate) fn log_activity(
    conn: &Connection,
    task_id: i64,
    actor_id: i64,
    actor_name: &str,
    action: &str,
    details: Value,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO task_activities (task_id, actor_id, actor_name, action, details) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![task_id, actor_id, actor_name, action, details.to_string()],
    )
    .map_err(|error| format!("Failed to record task activity: {}", error))?;
    Ok(())
}

pub fn create_task(
    conn: &Connection,
    input: TaskInput,
    access: &ProjectAccess,
) -> Result<TaskRecord, String> {
    if !access.can(ProjectAction::CreateTask) {
        return Err("无权限创建任务".to_string());
    }
    validate_text(&input.title, 1, 200, "任务标题")?;
    validate_text(input.description.trim(), 0, 20000, "任务描述")?;
    validate_assignee_is_project_member(conn, input.project_id, input.assignee_id)?;

    let status = TaskStatus::parse(&input.status)?;
    let priority = TaskPriority::parse(&input.priority)?;
    let start_date = normalize_date(&input.start_date)?;
    let due_date = normalize_date(&input.due_date)?;
    let completed_at = completed_at_for_status(status, None);
    let actor_name = actor_name_for_user(conn, access.user_id)?;

    in_transaction(conn, |conn| {
        conn.execute(
            "INSERT INTO tasks (
                project_id, title, description, status, priority, assignee_id,
                start_date, due_date, created_by_id, created_by_name, completed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                input.project_id,
                input.title.trim(),
                input.description,
                status.as_str(),
                priority.as_str(),
                input.assignee_id,
                start_date,
                due_date,
                access.user_id,
                actor_name,
                completed_at
            ],
        )
        .map_err(|error| format!("Failed to create task: {}", error))?;

        let task_id = conn.last_insert_rowid();
        log_activity(
            conn,
            task_id,
            access.user_id,
            &actor_name,
            "created",
            json!({ "status": status.as_str(), "priority": priority.as_str() }),
        )?;
        get_task(conn, task_id)?.ok_or_else(|| "Created task could not be loaded".to_string())
    })
}

pub fn update_task_fields(
    conn: &Connection,
    task_id: i64,
    input: TaskInput,
    access: &ProjectAccess,
) -> Result<TaskRecord, String> {
    let task = get_task(conn, task_id)?.ok_or_else(|| "Task not found".to_string())?;
    if task.project_id != input.project_id || !access.can(ProjectAction::EditTask) {
        return Err("无权限编辑任务".to_string());
    }
    validate_text(&input.title, 1, 200, "任务标题")?;
    validate_text(input.description.trim(), 0, 20000, "任务描述")?;
    validate_assignee_is_project_member(conn, input.project_id, input.assignee_id)?;
    validate_github_assignee_binding(
        conn,
        task.github_url.as_deref(),
        task.assignee_id,
        input.assignee_id,
    )?;
    validate_github_assignee_team(
        conn,
        task.project_id,
        task.github_url.as_deref(),
        task.assignee_id,
        input.assignee_id,
    )?;

    let status = TaskStatus::parse(&input.status)?;
    let priority = TaskPriority::parse(&input.priority)?;
    let start_date = normalize_date(&input.start_date)?;
    let due_date = normalize_date(&input.due_date)?;
    let completed_at = completed_at_for_status(status, task.completed_at);
    let mut changes = serde_json::Map::new();

    if task.title != input.title.trim() {
        changes.insert("title".to_string(), json!(input.title.trim()));
    }
    if task.description != input.description {
        changes.insert("description".to_string(), json!("changed"));
    }
    if task.status != status {
        changes.insert("status".to_string(), json!(status.as_str()));
    }
    if task.priority != priority {
        changes.insert("priority".to_string(), json!(priority.as_str()));
    }
    if task.assignee_id != input.assignee_id {
        changes.insert("assignee_id".to_string(), json!(input.assignee_id));
    }
    if task.start_date != start_date {
        changes.insert("start_date".to_string(), json!(start_date));
    }
    if task.due_date != due_date {
        changes.insert("due_date".to_string(), json!(due_date));
    }
    let actor_name = actor_name_for_user(conn, access.user_id)?;

    in_transaction(conn, |conn| {
        conn.execute(
            "UPDATE tasks SET title=?1, description=?2, status=?3, priority=?4, assignee_id=?5,
             start_date=?6, due_date=?7, completed_at=?8, updated_at=CURRENT_TIMESTAMP
             WHERE id=?9",
            params![
                input.title.trim(),
                input.description,
                status.as_str(),
                priority.as_str(),
                input.assignee_id,
                start_date,
                due_date,
                completed_at,
                task_id
            ],
        )
        .map_err(|error| format!("Failed to update task: {}", error))?;

        log_activity(
            conn,
            task_id,
            access.user_id,
            &actor_name,
            "updated",
            Value::Object(changes),
        )?;
        crate::feedback::sync_task_outcome(conn, task_id)?;
        get_task(conn, task_id)?.ok_or_else(|| "Updated task could not be loaded".to_string())
    })
}

pub fn update_task_status(
    conn: &Connection,
    task_id: i64,
    status: &str,
    access: &ProjectAccess,
) -> Result<TaskRecord, String> {
    let task = get_task(conn, task_id)?.ok_or_else(|| "Task not found".to_string())?;
    let project_access =
        build_project_access(conn, access.user_id, task.project_id, access.is_admin)?;
    if !can_update_task_status(&project_access, task.assignee_id) {
        return Err("无权限更新任务状态".to_string());
    }

    let status = TaskStatus::parse(status)?;
    let completed_at = completed_at_for_status(status, task.completed_at);
    let actor_name = actor_name_for_user(conn, access.user_id)?;

    in_transaction(conn, |conn| {
        conn.execute(
            "UPDATE tasks SET status=?1, completed_at=?2, updated_at=CURRENT_TIMESTAMP WHERE id=?3",
            params![status.as_str(), completed_at, task_id],
        )
        .map_err(|error| format!("Failed to update task status: {}", error))?;

        log_activity(
            conn,
            task_id,
            access.user_id,
            &actor_name,
            "status_changed",
            json!({ "from": task.status.as_str(), "to": status.as_str() }),
        )?;
        crate::feedback::sync_task_outcome(conn, task_id)?;
        get_task(conn, task_id)?.ok_or_else(|| "Updated task could not be loaded".to_string())
    })
}

pub fn apply_task_classification(
    conn: &Connection,
    task_id: i64,
    status: &str,
    priority: &str,
    expected_fingerprint: &str,
    access: &ProjectAccess,
) -> Result<TaskRecord, String> {
    let task = get_task(conn, task_id)?.ok_or_else(|| "Task not found".to_string())?;
    if task.project_id != access.project_id || !access.can(ProjectAction::EditTask) {
        return Err("无权限编辑任务".to_string());
    }

    let status = TaskStatus::parse(status)?;
    let priority = TaskPriority::parse(priority)?;
    if classification_fingerprint(&task) != expected_fingerprint {
        return Err("任务内容已在生成建议后发生变化，请重新生成".to_string());
    }

    let completed_at = completed_at_for_status(status, task.completed_at);
    let actor_name = actor_name_for_user(conn, access.user_id)?;

    in_transaction(conn, |conn| {
        conn.execute(
            "UPDATE tasks SET status=?1, priority=?2, completed_at=?3, updated_at=CURRENT_TIMESTAMP WHERE id=?4",
            params![status.as_str(), priority.as_str(), completed_at, task_id],
        )
        .map_err(|error| format!("Failed to apply task classification: {}", error))?;

        log_activity(
            conn,
            task_id,
            access.user_id,
            &actor_name,
            "classification_updated",
            json!({
                "status": { "from": task.status.as_str(), "to": status.as_str() },
                "priority": { "from": task.priority.as_str(), "to": priority.as_str() }
            }),
        )?;
        crate::feedback::sync_task_outcome(conn, task_id)?;
        get_task(conn, task_id)?.ok_or_else(|| "Classified task could not be loaded".to_string())
    })
}

/// Housekeeping for imported issues: the task disappears together with its
/// comments and activities, so the caller reports what was removed.
pub fn delete_task(
    conn: &Connection,
    task_id: i64,
    access: &ProjectAccess,
) -> Result<TaskRecord, String> {
    let task = get_task(conn, task_id)?.ok_or_else(|| "Task not found".to_string())?;
    if !access.can(ProjectAction::DeleteTask) || task.project_id != access.project_id {
        return Err("无权限删除任务".to_string());
    }

    conn.execute("DELETE FROM tasks WHERE id = ?1", [task_id])
        .map_err(|error| format!("Failed to delete task: {}", error))?;
    Ok(task)
}

pub fn add_task_comment(
    conn: &Connection,
    task_id: i64,
    content: &str,
    access: &ProjectAccess,
) -> Result<(), String> {
    let task = get_task(conn, task_id)?.ok_or_else(|| "Task not found".to_string())?;
    let project_access =
        build_project_access(conn, access.user_id, task.project_id, access.is_admin)?;
    if !project_access.can(ProjectAction::Comment) {
        return Err("无权限评论任务".to_string());
    }
    validate_text(content, 1, 5000, "评论内容")?;
    let actor_name = actor_name_for_user(conn, access.user_id)?;

    in_transaction(conn, |conn| {
        conn.execute(
            "INSERT INTO task_comments (task_id, author_id, author_name, content) VALUES (?1, ?2, ?3, ?4)",
            params![
                task_id,
                access.user_id,
                actor_name,
                content.trim()
            ],
        )
        .map_err(|error| format!("Failed to add comment: {}", error))?;

        log_activity(
            conn,
            task_id,
            access.user_id,
            &actor_name,
            "commented",
            json!({}),
        )
    })
}

fn actor_name_for_user(conn: &Connection, user_id: i64) -> Result<String, String> {
    conn.query_row(
        "SELECT display_name FROM users WHERE id = ?1",
        [user_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| format!("Failed to load actor name: {}", error))?
    .ok_or_else(|| "Actor user not found".to_string())
}

pub fn list_tasks(
    conn: &Connection,
    filters: &TaskFilters,
    user_id: i64,
    is_admin: bool,
) -> Result<Vec<TaskView>, String> {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let keyword = filters.keyword.trim();
    let keyword_like = format!("%{}%", keyword);
    let status = Some(filters.status.trim()).filter(|value| !value.is_empty());
    let priority = Some(filters.priority.trim()).filter(|value| !value.is_empty());
    if let Some(status) = status {
        TaskStatus::parse(status)?;
    }
    if let Some(priority) = priority {
        TaskPriority::parse(priority)?;
    }

    let mut statement = conn
        .prepare(
            "SELECT t.id, t.project_id, p.name, t.title, t.status, t.priority,
                    t.assignee_id, COALESCE(u.display_name, '未分配'), t.due_date,
                    CASE WHEN :include_admin = 1 OR t.assignee_id = :user_id OR EXISTS (
                        SELECT 1 FROM project_members pm_owner
                        WHERE pm_owner.project_id = t.project_id
                          AND pm_owner.user_id = :user_id
                          AND pm_owner.role = 'owner'
                    ) THEN 1 ELSE 0 END AS can_update,
                    CASE WHEN :include_admin = 1 OR EXISTS (
                        SELECT 1 FROM project_members pm_editor
                        WHERE pm_editor.project_id = t.project_id
                          AND pm_editor.user_id = :user_id
                          AND pm_editor.role = 'owner'
                    ) THEN 1 ELSE 0 END AS can_edit,
                    t.github_issue_url, u.avatar_url, t.github_created_at, t.completed_at
             FROM tasks t
             JOIN projects p ON p.id = t.project_id
             LEFT JOIN users u ON u.id = t.assignee_id
             WHERE (:include_admin = 1 OR EXISTS (
                       SELECT 1 FROM project_members pm
                       WHERE pm.project_id = t.project_id AND pm.user_id = :user_id
                   ))
               AND (:project_id IS NULL OR t.project_id = :project_id)
               AND (:assignee_id IS NULL OR t.assignee_id = :assignee_id)
               AND (:status IS NULL OR t.status = :status)
               AND (:priority IS NULL OR t.priority = :priority)
               AND (:keyword = '' OR t.title LIKE :keyword_like OR t.description LIKE :keyword_like)
               AND (:overdue = 0 OR (t.due_date IS NOT NULL AND t.due_date < :today AND t.status NOT IN ('done', 'cancelled')))
               AND (:unfinished = 0 OR t.status NOT IN ('done', 'cancelled'))
               AND (:unassigned = 0 OR t.assignee_id IS NULL)
               AND (:source != 'github' OR t.github_issue_url IS NOT NULL)
               AND (:label_id IS NULL OR EXISTS (
                       SELECT 1 FROM task_label_links tl
                       WHERE tl.task_id = t.id AND tl.label_id = :label_id
                   ))
             ORDER BY CASE t.priority
                        WHEN 'urgent' THEN 1 WHEN 'high' THEN 2
                        WHEN 'medium' THEN 3 ELSE 4
                      END,
                      t.due_date IS NULL, t.due_date, t.id DESC",
        )
        .map_err(|error| format!("Failed to prepare task list: {}", error))?;

    let rows = statement
        .query_map(
            named_params! {
                ":user_id": user_id,
                ":include_admin": is_admin as i64,
                ":project_id": filters.project_id,
                ":assignee_id": filters.assignee_id,
                ":status": status,
                ":priority": priority,
                ":keyword": keyword,
                ":keyword_like": keyword_like,
                ":overdue": filters.overdue as i64,
                ":unfinished": filters.unfinished as i64,
                ":unassigned": filters.unassigned as i64,
                ":source": filters.source,
                ":label_id": filters.label_id,
                ":today": today
            },
            map_task_view,
        )
        .map_err(|error| format!("Failed to query tasks: {}", error))?;

    let mut tasks = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read tasks: {}", error))?;
    annotate_github_assignees(conn, &mut tasks)?;
    annotate_task_labels(conn, &mut tasks)?;
    Ok(tasks)
}

fn map_task_view(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskView> {
    let status: String = row.get(4)?;
    let priority: String = row.get(5)?;
    let due_date: Option<String> = row.get(8)?;
    let github_created_at: Option<String> = row.get(13)?;
    let completed_at: Option<String> = row.get(14)?;
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let status = TaskStatus::parse(&status).map_err(|error| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error)))
    })?;
    let priority = TaskPriority::parse(&priority).map_err(|error| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(error)))
    })?;
    let live_days = github_live_days(
        github_created_at.as_deref(),
        completed_at.as_deref(),
        &status,
        &today,
    );
    let live_tooltip = github_live_tooltip(
        github_created_at.as_deref(),
        completed_at.as_deref(),
        &status,
    );

    Ok(TaskView {
        id: row.get(0)?,
        project_id: row.get(1)?,
        project_name: row.get(2)?,
        title: row.get(3)?,
        status,
        priority,
        assignee_id: row.get(6)?,
        assignee_name: row.get(7)?,
        assignee_avatar_url: row.get(12)?,
        overdue: due_date
            .as_deref()
            .map(|date| date < today.as_str())
            .unwrap_or(false)
            && !matches!(status, TaskStatus::Done | TaskStatus::Cancelled),
        due_date,
        can_update: row.get::<_, i64>(9)? != 0,
        can_edit: row.get::<_, i64>(10)? != 0,
        github_url: row.get(11)?,
        live_tooltip,
        live_days,
        labels: Vec::new(),
        github_assignee_ids: Vec::new(),
    })
}

fn github_live_tooltip(
    created_at: Option<&str>,
    completed_at: Option<&str>,
    status: &TaskStatus,
) -> String {
    let Some(created) = created_at.and_then(|value| value.get(..10)) else {
        return String::new();
    };
    let completed = completed_at.and_then(|value| value.get(..10));
    match (
        matches!(status, TaskStatus::Done | TaskStatus::Cancelled),
        completed,
    ) {
        (true, Some(completed)) => format!("Issue 创建于 {}，完成于 {}", created, completed),
        _ => format!("Issue 创建于 {}", created),
    }
}

/// Days a GitHub issue has been alive: creation → today while open, creation →
/// completion once done or cancelled.
fn github_live_days(
    created_at: Option<&str>,
    completed_at: Option<&str>,
    status: &TaskStatus,
    today: &str,
) -> Option<i64> {
    let created = NaiveDate::parse_from_str(created_at?.get(..10)?, "%Y-%m-%d").ok()?;
    let end_raw = if matches!(status, TaskStatus::Done | TaskStatus::Cancelled) {
        completed_at.unwrap_or(today)
    } else {
        today
    };
    let end = NaiveDate::parse_from_str(end_raw.get(..10).unwrap_or(end_raw), "%Y-%m-%d").ok()?;
    Some((end - created).num_days().max(0))
}

/// Fills the per-task GitHub assignee whitelist so the list template can tell
/// which dropdown entries are legal without knowing about teams itself.
fn annotate_github_assignees(conn: &Connection, tasks: &mut [TaskView]) -> Result<(), String> {
    if tasks.iter().all(|task| task.github_url.is_none()) {
        return Ok(());
    }

    #[derive(Default)]
    struct TeamState {
        configured: bool,
        bound_ids: Vec<i64>,
        responsible_bound_ids: Vec<i64>,
    }

    let mut statement = conn
        .prepare(
            "SELECT pm.project_id, pm.user_id, pm.responsible,
                    COALESCE(TRIM(u.github_login), '') <> ''
             FROM project_members pm
             JOIN users u ON u.id = pm.user_id",
        )
        .map_err(|error| format!("Failed to prepare GitHub assignee teams: {}", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)? != 0,
                row.get::<_, i64>(3)? != 0,
            ))
        })
        .map_err(|error| format!("Failed to query GitHub assignee teams: {}", error))?;

    let mut teams: HashMap<i64, TeamState> = HashMap::new();
    for row in rows {
        let (project_id, user_id, responsible, bound) =
            row.map_err(|error| format!("Failed to read GitHub assignee team: {}", error))?;
        let team = teams.entry(project_id).or_default();
        if responsible {
            team.configured = true;
        }
        if bound {
            team.bound_ids.push(user_id);
        }
        if bound && responsible {
            team.responsible_bound_ids.push(user_id);
        }
    }

    for task in tasks.iter_mut().filter(|task| task.github_url.is_some()) {
        if let Some(team) = teams.get(&task.project_id) {
            task.github_assignee_ids = if team.configured {
                team.responsible_bound_ids.clone()
            } else {
                team.bound_ids.clone()
            };
        }
    }
    Ok(())
}

/// Fills display chips for a whole list in one pass; label links are small and
/// fetched in bulk rather than per task.
fn annotate_task_labels(conn: &Connection, tasks: &mut [TaskView]) -> Result<(), String> {
    if tasks.is_empty() {
        return Ok(());
    }
    let mut statement = conn
        .prepare(
            "SELECT tl.task_id, l.id, l.name, l.group_name
             FROM task_label_links tl
             JOIN task_labels l ON l.id = tl.label_id
             ORDER BY l.sort_order, l.id",
        )
        .map_err(|error| format!("Failed to prepare task labels: {}", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                TaskLabelChip {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    group_name: row.get(3)?,
                },
            ))
        })
        .map_err(|error| format!("Failed to query task labels: {}", error))?;
    let mut labels: HashMap<i64, Vec<TaskLabelChip>> = HashMap::new();
    for row in rows {
        let (task_id, chip) =
            row.map_err(|error| format!("Failed to read task label: {}", error))?;
        labels.entry(task_id).or_default().push(chip);
    }
    for task in tasks {
        if let Some(chips) = labels.get(&task.id) {
            task.labels = chips.clone();
        }
    }
    Ok(())
}

pub fn assignee_options_for_task(
    conn: &Connection,
    project_id: i64,
    github_url: Option<&str>,
    current_assignee_id: Option<i64>,
    options: Vec<UserOption>,
) -> Result<Vec<UserOption>, String> {
    if github_url.is_none() {
        return Ok(options);
    }
    let restricted = project_has_responsible_team(conn, project_id)?;
    let responsible_ids = if restricted {
        list_responsible_member_ids(conn, project_id)?
    } else {
        Vec::new()
    };
    Ok(options
        .into_iter()
        .filter(|option| {
            if Some(option.id) == current_assignee_id {
                return true;
            }
            option.github_login.is_some() && (!restricted || responsible_ids.contains(&option.id))
        })
        .collect())
}

pub fn list_project_tasks(
    conn: &Connection,
    project_id: i64,
    user_id: i64,
    is_admin: bool,
) -> Result<Vec<TaskView>, String> {
    let mut statement = conn
        .prepare(
            "SELECT t.id, t.project_id, p.name, t.title, t.status, t.priority,
                    t.assignee_id, COALESCE(u.display_name, '未分配'), t.due_date,
                    CASE WHEN ?3 = 1 OR t.assignee_id = ?2 OR EXISTS (
                        SELECT 1 FROM project_members pm_owner
                        WHERE pm_owner.project_id = t.project_id
                          AND pm_owner.user_id = ?2
                          AND pm_owner.role = 'owner'
                    ) THEN 1 ELSE 0 END AS can_update,
                    CASE WHEN ?3 = 1 OR EXISTS (
                        SELECT 1 FROM project_members pm_editor
                        WHERE pm_editor.project_id = t.project_id
                          AND pm_editor.user_id = ?2
                          AND pm_editor.role = 'owner'
                    ) THEN 1 ELSE 0 END AS can_edit,
                    t.github_issue_url, u.avatar_url, t.github_created_at, t.completed_at
             FROM tasks t
             JOIN projects p ON p.id = t.project_id
             LEFT JOIN users u ON u.id = t.assignee_id
             WHERE t.project_id = ?1
               AND (?3 = 1 OR EXISTS (
                       SELECT 1 FROM project_members pm
                       WHERE pm.project_id = t.project_id AND pm.user_id = ?2
                   ))
             ORDER BY CASE t.priority
                        WHEN 'urgent' THEN 1 WHEN 'high' THEN 2
                        WHEN 'medium' THEN 3 ELSE 4
                      END,
                      t.due_date IS NULL, t.due_date, t.id DESC",
        )
        .map_err(|error| format!("Failed to prepare project tasks: {}", error))?;

    let rows = statement
        .query_map(params![project_id, user_id, is_admin as i64], map_task_view)
        .map_err(|error| format!("Failed to query project tasks: {}", error))?;

    let mut tasks = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read project tasks: {}", error))?;
    annotate_github_assignees(conn, &mut tasks)?;
    annotate_task_labels(conn, &mut tasks)?;
    Ok(tasks)
}

pub fn list_comments(conn: &Connection, task_id: i64) -> Result<Vec<TaskComment>, String> {
    let mut statement = conn
        .prepare(
            "SELECT id, author_name, content, created_at
             FROM task_comments WHERE task_id = ?1 ORDER BY created_at, id",
        )
        .map_err(|error| format!("Failed to prepare comments: {}", error))?;

    let rows = statement
        .query_map([task_id], |row| {
            Ok(TaskComment {
                id: row.get(0)?,
                author_name: row.get(1)?,
                content: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .map_err(|error| format!("Failed to query comments: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read comments: {}", error))
}

pub fn list_activities(conn: &Connection, task_id: i64) -> Result<Vec<TaskActivity>, String> {
    let mut statement = conn
        .prepare(
            "SELECT id, actor_name, action, details, created_at
             FROM task_activities WHERE task_id = ?1 ORDER BY created_at DESC, id DESC LIMIT 100",
        )
        .map_err(|error| format!("Failed to prepare activities: {}", error))?;

    let rows = statement
        .query_map([task_id], |row| {
            Ok(TaskActivity {
                id: row.get(0)?,
                actor_name: row.get(1)?,
                action: row.get(2)?,
                details: row.get(3)?,
                created_at: row.get(4)?,
            })
        })
        .map_err(|error| format!("Failed to query activities: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read activities: {}", error))
}

pub fn project_summary(conn: &Connection, project_id: i64) -> Result<ProjectSummary, String> {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    conn.query_row(
        "SELECT COUNT(*),
                SUM(CASE WHEN status='todo' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='in_progress' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='in_review' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='done' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='cancelled' THEN 1 ELSE 0 END),
                SUM(CASE WHEN due_date IS NOT NULL AND due_date < ?2 AND status NOT IN ('done','cancelled') THEN 1 ELSE 0 END),
                CASE WHEN COUNT(*) - SUM(CASE WHEN status='cancelled' THEN 1 ELSE 0 END) = 0
                     THEN 0
                     ELSE ROUND(100.0 * SUM(CASE WHEN status='done' THEN 1 ELSE 0 END) /
                                (COUNT(*) - SUM(CASE WHEN status='cancelled' THEN 1 ELSE 0 END)))
                END
         FROM tasks WHERE project_id = ?1",
        params![project_id, today],
        |row| {
            let completion_percent: f64 = row.get(7)?;
            Ok(ProjectSummary {
                total_tasks: row.get(0)?,
                todo_count: row.get(1)?,
                in_progress_count: row.get(2)?,
                in_review_count: row.get(3)?,
                done_count: row.get(4)?,
                cancelled_count: row.get(5)?,
                overdue_count: row.get(6)?,
                completion_percent: completion_percent.round() as i64,
            })
        },
    )
    .map_err(|error| format!("Failed to build project summary: {}", error))
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectDetail {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    pub archived_at: Option<String>,
}

pub fn get_project_detail(
    conn: &Connection,
    project_id: i64,
) -> Result<Option<ProjectDetail>, String> {
    conn.query_row(
        "SELECT id, name, COALESCE(description, ''), start_date, end_date, archived_at
         FROM projects WHERE id = ?1",
        [project_id],
        |row| {
            Ok(ProjectDetail {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                start_date: row.get(3)?,
                end_date: row.get(4)?,
                archived_at: row.get(5)?,
            })
        },
    )
    .optional()
    .map_err(|error| format!("Failed to load project: {}", error))
}

#[derive(Debug, Clone)]
pub struct ProjectDirectoryRow {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub article_count: i64,
    pub open_tasks: i64,
    pub overdue_tasks: i64,
    pub done_tasks: i64,
    pub my_role: Option<String>,
    pub archived: bool,
    pub can_manage: bool,
    pub responsible_count: i64,
}

pub fn project_directory(
    conn: &Connection,
    user_id: i64,
    is_admin: bool,
    include_archived: bool,
) -> Result<Vec<ProjectDirectoryRow>, String> {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let mut statement = conn
        .prepare(
            "SELECT p.id, p.name, COALESCE(p.description, ''),
                    (SELECT COUNT(*) FROM article_projects ap WHERE ap.project_id = p.id),
                    (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id
                        AND t.status NOT IN ('done', 'cancelled')),
                    (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id
                        AND t.due_date IS NOT NULL AND t.due_date < :today
                        AND t.status NOT IN ('done', 'cancelled')),
                    (SELECT COUNT(*) FROM tasks t WHERE t.project_id = p.id AND t.status = 'done'),
                    (SELECT pm.role FROM project_members pm
                        WHERE pm.project_id = p.id AND pm.user_id = :user_id),
                    (p.archived_at IS NOT NULL) AS archived,
                    (CASE WHEN :include_admin = 1 OR EXISTS (
                        SELECT 1 FROM project_members me
                        WHERE me.project_id = p.id AND me.user_id = :user_id AND me.role = 'owner'
                    ) THEN 1 ELSE 0 END) AS can_manage,
                    (SELECT COUNT(*) FROM project_members pm_resp
                        WHERE pm_resp.project_id = p.id AND pm_resp.responsible = 1)
             FROM projects p
             WHERE (:include_admin = 1 OR EXISTS (
                       SELECT 1 FROM project_members mine
                       WHERE mine.project_id = p.id AND mine.user_id = :user_id
                   ))
               AND (:include_archived = 1 OR p.archived_at IS NULL)
             ORDER BY p.name",
        )
        .map_err(|error| format!("Failed to prepare project directory: {}", error))?;

    let rows = statement
        .query_map(
            named_params! {
                ":user_id": user_id,
                ":include_admin": is_admin as i64,
                ":include_archived": include_archived as i64,
                ":today": today
            },
            |row| {
                Ok(ProjectDirectoryRow {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    article_count: row.get(3)?,
                    open_tasks: row.get(4)?,
                    overdue_tasks: row.get(5)?,
                    done_tasks: row.get(6)?,
                    my_role: row.get(7)?,
                    archived: row.get::<_, i64>(8)? != 0,
                    can_manage: row.get::<_, i64>(9)? != 0,
                    responsible_count: row.get(10)?,
                })
            },
        )
        .map_err(|error| format!("Failed to query project directory: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read project directory: {}", error))
}

pub fn set_project_archived(
    conn: &Connection,
    project_id: i64,
    archived: bool,
) -> Result<(), String> {
    let changed = conn
        .execute(
            "UPDATE projects
                SET archived_at = CASE WHEN ?2 = 1 THEN COALESCE(archived_at, CURRENT_TIMESTAMP) ELSE NULL END
              WHERE id = ?1",
            params![project_id, archived as i64],
        )
        .map_err(|error| format!("Failed to archive project: {}", error))?;
    if changed == 0 {
        return Err("项目不存在".to_string());
    }
    Ok(())
}

pub fn project_option(conn: &Connection, project_id: i64) -> Result<Option<ProjectOption>, String> {
    conn.query_row(
        "SELECT id, name FROM projects WHERE id = ?1",
        [project_id],
        |row| {
            Ok(ProjectOption {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(|error| format!("Failed to load project option: {}", error))
}

pub fn list_user_options(conn: &Connection) -> Result<Vec<UserOption>, String> {
    let mut statement = conn
        .prepare(
            "SELECT id, display_name, username, github_login, avatar_url
             FROM users ORDER BY display_name, username",
        )
        .map_err(|error| format!("Failed to prepare user options: {}", error))?;

    let rows = statement
        .query_map([], |row| {
            Ok(UserOption {
                id: row.get(0)?,
                display_name: row.get(1)?,
                username: row.get(2)?,
                github_login: row
                    .get::<_, Option<String>>(3)?
                    .map(|login| login.trim().to_string())
                    .filter(|login| !login.is_empty()),
                avatar_url: row.get(4)?,
            })
        })
        .map_err(|error| format!("Failed to query user options: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read user options: {}", error))
}

pub fn list_project_options(
    conn: &Connection,
    user_id: i64,
    is_admin: bool,
) -> Result<Vec<ProjectOption>, String> {
    let mut statement = conn
        .prepare(
            "SELECT p.id, p.name FROM projects p
             WHERE ?2 = 1 OR EXISTS (
                 SELECT 1 FROM project_members pm
                 WHERE pm.project_id = p.id AND pm.user_id = ?1
             )
             ORDER BY p.name",
        )
        .map_err(|error| format!("Failed to prepare project options: {}", error))?;

    let rows = statement
        .query_map(params![user_id, is_admin as i64], |row| {
            Ok(ProjectOption {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })
        .map_err(|error| format!("Failed to query project options: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read project options: {}", error))
}

#[derive(Debug, Clone)]
pub struct StatusColumn {
    pub status: TaskStatus,
    pub label: String,
    pub tasks: Vec<TaskView>,
}

pub fn tasks_by_status(tasks: Vec<TaskView>) -> Vec<StatusColumn> {
    let statuses = [
        TaskStatus::Todo,
        TaskStatus::InProgress,
        TaskStatus::InReview,
        TaskStatus::Done,
        TaskStatus::Cancelled,
    ];
    let mut columns = Vec::with_capacity(statuses.len());
    for status in statuses {
        columns.push(StatusColumn {
            label: status.to_string(),
            status,
            tasks: tasks
                .iter()
                .filter(|task| task.status == status)
                .cloned()
                .collect(),
        });
    }
    columns
}

#[derive(Debug, Clone)]
pub struct CalendarDay {
    pub date: String,
    pub day: i32,
    pub in_month: bool,
    pub is_today: bool,
    pub tasks: Vec<TaskView>,
}

pub fn build_calendar(tasks: &[TaskView], month: &str) -> Result<Vec<Vec<CalendarDay>>, String> {
    if month.len() != 7 || month.chars().nth(4) != Some('-') {
        return Err("日历月份必须使用 YYYY-MM 格式".to_string());
    }

    let first = NaiveDate::parse_from_str(&format!("{}-01", month), "%Y-%m-%d")
        .map_err(|_| "日历月份无效".to_string())?;
    let start = first - Duration::days(first.weekday().num_days_from_sunday() as i64);
    let today = Utc::now().date_naive();
    let mut days = Vec::with_capacity(42);

    for offset in 0..42 {
        let date = start + Duration::days(offset);
        let date_string = date.format("%Y-%m-%d").to_string();
        days.push(CalendarDay {
            day: date.day() as i32,
            in_month: date.year() == first.year() && date.month() == first.month(),
            is_today: date == today,
            tasks: tasks
                .iter()
                .filter(|task| task.due_date.as_deref() == Some(date_string.as_str()))
                .cloned()
                .collect(),
            date: date_string,
        });
    }

    Ok(days.chunks(7).map(<[CalendarDay]>::to_vec).collect())
}

pub fn shift_month(month: &str, offset_months: i32) -> Result<String, String> {
    let first = NaiveDate::parse_from_str(&format!("{}-01", month), "%Y-%m-%d")
        .map_err(|_| "日历月份无效".to_string())?;
    let year = first.year();
    let month_number = first.month() as i32;
    let mut target_year = year;
    let mut target_month = month_number + offset_months;
    while target_month < 1 {
        target_month += 12;
        target_year -= 1;
    }
    while target_month > 12 {
        target_month -= 12;
        target_year += 1;
    }
    NaiveDate::from_ymd_opt(target_year, target_month as u32, 1)
        .map(|date| date.format("%Y-%m").to_string())
        .ok_or_else(|| "目标月份无效".to_string())
}

pub fn current_month() -> String {
    Utc::now().format("%Y-%m").to_string()
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemberWorkload {
    pub user_id: i64,
    pub display_name: String,
    pub open_tasks: i64,
    pub overdue_tasks: i64,
    pub completed_tasks: i64,
}

#[derive(Debug, Clone)]
pub struct ProjectActivity {
    pub task_id: i64,
    pub task_title: String,
    pub actor_name: String,
    pub action: String,
    pub created_at: String,
}

pub fn project_member_load(
    conn: &Connection,
    project_id: i64,
) -> Result<Vec<MemberWorkload>, String> {
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let mut statement = conn
        .prepare(
            "SELECT pm.user_id, u.display_name,
                    SUM(CASE WHEN t.status NOT IN ('done','cancelled') THEN 1 ELSE 0 END) AS open_tasks,
                    SUM(CASE WHEN t.due_date IS NOT NULL AND t.due_date < ?2 AND t.status NOT IN ('done','cancelled') THEN 1 ELSE 0 END) AS overdue_tasks,
                    SUM(CASE WHEN t.status='done' THEN 1 ELSE 0 END) AS completed_tasks
             FROM project_members pm
             JOIN users u ON u.id = pm.user_id
             LEFT JOIN tasks t ON t.project_id = pm.project_id AND t.assignee_id = pm.user_id
             WHERE pm.project_id = ?1
             GROUP BY pm.user_id, u.display_name
             ORDER BY SUM(CASE WHEN t.status NOT IN ('done','cancelled') THEN 1 ELSE 0 END) DESC, u.display_name",
        )
        .map_err(|error| format!("Failed to prepare member workload: {}", error))?;

    let rows = statement
        .query_map(params![project_id, today], |row| {
            Ok(MemberWorkload {
                user_id: row.get(0)?,
                display_name: row.get(1)?,
                open_tasks: row.get(2)?,
                overdue_tasks: row.get(3)?,
                completed_tasks: row.get(4)?,
            })
        })
        .map_err(|error| format!("Failed to query member workload: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read member workload: {}", error))
}

pub fn project_recent_activities(
    conn: &Connection,
    project_id: i64,
    limit: i64,
) -> Result<Vec<ProjectActivity>, String> {
    let mut statement = conn
        .prepare(
            "SELECT ta.task_id, t.title, ta.actor_name, ta.action, ta.created_at
             FROM task_activities ta
             JOIN tasks t ON t.id = ta.task_id
             WHERE t.project_id = ?1
             ORDER BY ta.created_at DESC, ta.id DESC
             LIMIT ?2",
        )
        .map_err(|error| format!("Failed to prepare project activities: {}", error))?;

    let rows = statement
        .query_map(params![project_id, limit], |row| {
            Ok(ProjectActivity {
                task_id: row.get(0)?,
                task_title: row.get(1)?,
                actor_name: row.get(2)?,
                action: row.get(3)?,
                created_at: row.get(4)?,
            })
        })
        .map_err(|error| format!("Failed to query project activities: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read project activities: {}", error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn initialized_conn() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        db::initialize(&mut conn).unwrap();
        conn
    }

    fn insert_user(conn: &Connection, username: &str, role: &str) -> i64 {
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role) VALUES (?1, 'test', ?1, ?2)",
            params![username, role],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn insert_project(conn: &Connection, name: &str) -> i64 {
        conn.execute("INSERT INTO projects (name) VALUES (?1)", [name])
            .unwrap();
        conn.last_insert_rowid()
    }

    fn insert_task(conn: &Connection, project_id: i64, assignee_id: Option<i64>) -> i64 {
        conn.execute(
            "INSERT INTO tasks (project_id, title, assignee_id) VALUES (?1, 'test task', ?2)",
            params![project_id, assignee_id],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn github_issue_live_time_runs_until_today_or_completion() {
        let open = TaskStatus::Todo;
        assert_eq!(
            github_live_days(Some("2026-11-01 08:30:00"), None, &open, "2026-12-03"),
            Some(32)
        );
        let done = TaskStatus::Done;
        assert_eq!(
            github_live_days(
                Some("2026-10-01 00:00:00"),
                Some("2026-11-20 10:00:00"),
                &done,
                "2026-12-03"
            ),
            Some(50),
            "a finished issue stops ageing at its completion date"
        );
        assert_eq!(
            github_live_days(Some("2026-10-01 00:00:00"), None, &done, "2026-12-03"),
            Some(63),
            "a finished issue without a completion date falls back to today"
        );
        assert_eq!(
            github_live_days(None, None, &open, "2026-12-03"),
            None,
            "manual tasks carry no issue age"
        );
        assert_eq!(
            github_live_days(Some("2026-12-10 00:00:00"), None, &open, "2026-12-03"),
            Some(0),
            "a clock skew must not yield a negative age"
        );
        assert_eq!(
            github_live_tooltip(Some("2026-10-01 00:00:00"), Some("2026-11-20"), &done),
            "Issue 创建于 2026-10-01，完成于 2026-11-20"
        );
        assert_eq!(
            github_live_tooltip(Some("2026-10-01 00:00:00"), None, &open),
            "Issue 创建于 2026-10-01"
        );
        assert_eq!(github_live_tooltip(None, None, &open), "");
    }

    #[test]
    fn deleting_a_task_needs_owner_rights_and_clears_child_rows() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "delete me");
        let owner_id = insert_user(&conn, "boss", "user");
        let member_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();

        let task_id = insert_task(&conn, project_id, Some(member_id));
        conn.execute(
            "INSERT INTO task_comments (task_id, author_id, author_name, content) VALUES (?1, ?2, 'worker', 'note')",
            params![task_id, member_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO task_activities (task_id, actor_id, actor_name, action) VALUES (?1, ?2, 'worker', 'created')",
            params![task_id, member_id],
        )
        .unwrap();

        let member = build_project_access(&conn, member_id, project_id, false).unwrap();
        assert_eq!(
            delete_task(&conn, task_id, &member).unwrap_err(),
            "无权限删除任务"
        );
        assert!(get_task(&conn, task_id).unwrap().is_some());

        // Owning another project must not allow deleting across the boundary.
        let other_project = insert_project(&conn, "other project");
        add_project_member(&conn, other_project, owner_id, ProjectMemberRole::Owner).unwrap();
        let foreign_task = insert_task(&conn, other_project, None);
        let wrong_scope = build_project_access(&conn, owner_id, project_id, false).unwrap();
        assert!(delete_task(&conn, foreign_task, &wrong_scope).is_err());
        assert!(get_task(&conn, foreign_task).unwrap().is_some());

        let owner = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let removed = delete_task(&conn, task_id, &owner).unwrap();
        assert_eq!(removed.id, task_id);
        assert!(get_task(&conn, task_id).unwrap().is_none());

        let comments: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_comments WHERE task_id = ?1",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        let activities: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_activities WHERE task_id = ?1",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(comments, 0);
        assert_eq!(activities, 0);

        let admin = build_project_access(&conn, 1, other_project, true).unwrap();
        assert!(delete_task(&conn, foreign_task, &admin).is_ok());
    }

    #[test]
    fn archived_projects_leave_the_default_list_until_restored() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "archive me");
        let owner_id = insert_user(&conn, "boss", "user");
        let member_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();

        let visible = project_directory(&conn, owner_id, false, false).unwrap();
        assert_eq!(visible.len(), 1);
        assert!(visible[0].can_manage);
        assert!(!visible[0].archived);
        assert!(!project_directory(&conn, member_id, false, false).unwrap()[0].can_manage);

        set_project_archived(&conn, project_id, true).unwrap();
        assert!(project_directory(&conn, owner_id, false, false)
            .unwrap()
            .is_empty());
        let shown = project_directory(&conn, owner_id, false, true).unwrap();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].archived);

        set_project_archived(&conn, project_id, false).unwrap();
        assert_eq!(
            project_directory(&conn, owner_id, false, false)
                .unwrap()
                .len(),
            1
        );
        assert!(set_project_archived(&conn, 999, true).is_err());
    }

    #[test]
    fn admin_has_full_access_without_membership() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "admin project");

        let access = build_project_access(&conn, 1, project_id, true).unwrap();
        assert!(access.can(ProjectAction::View));
        assert!(access.can(ProjectAction::CreateTask));
        assert!(access.can(ProjectAction::ManageMembers));
    }

    #[test]
    fn project_roles_follow_the_approved_matrix() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "permissions");
        let owner_id = insert_user(&conn, "owner", "user");
        let member_id = insert_user(&conn, "member", "user");
        let outsider_id = insert_user(&conn, "outsider", "user");

        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();

        let owner = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let member = build_project_access(&conn, member_id, project_id, false).unwrap();
        let outsider = build_project_access(&conn, outsider_id, project_id, false).unwrap();

        assert!(owner.can(ProjectAction::ManageMembers));
        assert!(owner.can(ProjectAction::AssignTask));
        assert!(member.can(ProjectAction::View));
        assert!(member.can(ProjectAction::Comment));
        assert!(!member.can(ProjectAction::CreateTask));
        assert!(!outsider.can(ProjectAction::View));
    }

    #[test]
    fn assigned_member_can_only_update_their_task_status() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "task access");
        let member_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();
        let access = build_project_access(&conn, member_id, project_id, false).unwrap();

        let assigned = insert_task(&conn, project_id, Some(member_id));
        let unassigned = insert_task(&conn, project_id, None);

        assert!(can_update_task_status(&access, Some(member_id)));
        assert!(!can_update_task_status(&access, Some(assigned)));
        assert!(!can_update_task_status(&access, None));

        let task = get_task(&conn, assigned).unwrap().unwrap();
        assert_eq!(task.id, assigned);
        assert_eq!(task.status, TaskStatus::Todo);
        assert_eq!(task.priority, TaskPriority::Medium);
        assert!(get_task(&conn, unassigned).unwrap().is_some());
    }

    #[test]
    fn responsible_team_limits_github_assignments_once_configured() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "responsible team");
        let owner_id = insert_user(&conn, "owner", "user");
        let member_id = insert_user(&conn, "member", "user");
        let teammate_id = insert_user(&conn, "teammate", "user");
        conn.execute(
            "UPDATE users SET github_login = 'member-gh' WHERE id = ?1",
            [member_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE users SET github_login = 'teammate-gh' WHERE id = ?1",
            [teammate_id],
        )
        .unwrap();
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();
        add_project_member(&conn, project_id, teammate_id, ProjectMemberRole::Member).unwrap();
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();

        // No responsible team yet: every bound member stays eligible.
        let issue = create_task(&conn, task_input(project_id, None), &access).unwrap();
        conn.execute(
            "UPDATE tasks SET github_issue_url = 'https://github.com/acme/repo/issues/7'
             WHERE id = ?1",
            [issue.id],
        )
        .unwrap();
        let assigned = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(member_id)),
            &access,
        )
        .unwrap();
        assert_eq!(assigned.assignee_id, Some(member_id));

        set_project_member_responsible(&conn, project_id, teammate_id, true).unwrap();
        let members = list_project_members(&conn, project_id).unwrap();
        assert_eq!(
            members.iter().filter(|member| member.responsible).count(),
            1
        );
        assert!(
            members
                .iter()
                .find(|member| member.user_id == teammate_id)
                .unwrap()
                .responsible
        );

        // A legacy assignee outside the team may stay while other fields change.
        let kept = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(member_id)),
            &access,
        )
        .unwrap();
        assert_eq!(kept.assignee_id, Some(member_id));

        conn.execute(
            "UPDATE tasks SET assignee_id = NULL WHERE id = ?1",
            [issue.id],
        )
        .unwrap();
        let error = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(member_id)),
            &access,
        )
        .unwrap_err();
        assert!(error.contains("负责团队"));

        let updated = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(teammate_id)),
            &access,
        )
        .unwrap();
        assert_eq!(updated.assignee_id, Some(teammate_id));

        // Local tasks may still be assigned to any project member.
        let local = create_task(&conn, task_input(project_id, None), &access).unwrap();
        let local_updated = update_task_fields(
            &conn,
            local.id,
            task_input(project_id, Some(member_id)),
            &access,
        )
        .unwrap();
        assert_eq!(local_updated.assignee_id, Some(member_id));

        assert!(set_project_member_responsible(&conn, project_id, 9999, true).is_err());
    }

    #[test]
    fn github_issue_assignee_options_follow_the_responsible_team() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "options");
        let owner_id = insert_user(&conn, "owner", "user");
        let bound_id = insert_user(&conn, "bound", "user");
        let teammate_id = insert_user(&conn, "teammate", "user");
        let unbound_id = insert_user(&conn, "unbound", "user");
        conn.execute(
            "UPDATE users SET github_login = 'bound-gh' WHERE id = ?1",
            [bound_id],
        )
        .unwrap();
        conn.execute(
            "UPDATE users SET github_login = 'teammate-gh' WHERE id = ?1",
            [teammate_id],
        )
        .unwrap();
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        for user_id in [bound_id, teammate_id, unbound_id] {
            add_project_member(&conn, project_id, user_id, ProjectMemberRole::Member).unwrap();
        }
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let issue = create_task(&conn, task_input(project_id, None), &access).unwrap();
        conn.execute(
            "UPDATE tasks SET github_issue_url = 'https://github.com/acme/repo/issues/8'
             WHERE id = ?1",
            [issue.id],
        )
        .unwrap();
        let local = create_task(&conn, task_input(project_id, None), &access).unwrap();

        let filters = TaskFilters {
            project_id: Some(project_id),
            ..TaskFilters::default()
        };
        let views = list_tasks(&conn, &filters, owner_id, false).unwrap();
        let issue_view = views.iter().find(|view| view.id == issue.id).unwrap();
        let local_view = views.iter().find(|view| view.id == local.id).unwrap();
        assert!(issue_view.can_assign_github(&bound_id));
        assert!(issue_view.can_assign_github(&teammate_id));
        assert!(!issue_view.can_assign_github(&unbound_id));
        assert!(local_view.github_assignee_ids.is_empty());

        let options = list_user_options(&conn).unwrap();
        let option_ids =
            |options: &[UserOption]| options.iter().map(|option| option.id).collect::<Vec<_>>();

        let eligible = assignee_options_for_task(
            &conn,
            project_id,
            issue_view.github_url.as_deref(),
            None,
            options.clone(),
        )
        .unwrap();
        let eligible_ids = option_ids(&eligible);
        assert!(eligible_ids.contains(&bound_id));
        assert!(eligible_ids.contains(&teammate_id));
        assert!(!eligible_ids.contains(&unbound_id));

        set_project_member_responsible(&conn, project_id, teammate_id, true).unwrap();
        let eligible = assignee_options_for_task(
            &conn,
            project_id,
            issue_view.github_url.as_deref(),
            None,
            options.clone(),
        )
        .unwrap();
        let eligible_ids = option_ids(&eligible);
        assert!(eligible_ids.contains(&teammate_id));
        assert!(!eligible_ids.contains(&bound_id));

        let with_legacy = assignee_options_for_task(
            &conn,
            project_id,
            issue_view.github_url.as_deref(),
            Some(bound_id),
            options.clone(),
        )
        .unwrap();
        assert!(option_ids(&with_legacy).contains(&bound_id));

        let local_options =
            assignee_options_for_task(&conn, project_id, None, None, options).unwrap();
        assert!(option_ids(&local_options).contains(&unbound_id));
    }

    #[test]
    fn assignee_must_belong_to_the_project() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "assignee");
        let outsider_id = insert_user(&conn, "outsider", "user");
        let member_id = insert_user(&conn, "member", "user");
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();

        assert!(validate_assignee_is_project_member(&conn, project_id, None).is_ok());
        assert!(validate_assignee_is_project_member(&conn, project_id, Some(member_id)).is_ok());
        assert!(validate_assignee_is_project_member(&conn, project_id, Some(outsider_id)).is_err());
    }

    #[test]
    fn github_assignments_require_a_bound_github_login() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "github binding");
        let owner_id = insert_user(&conn, "owner", "user");
        let unbound_id = insert_user(&conn, "unbound", "user");
        let bound_id = insert_user(&conn, "bound", "user");
        conn.execute(
            "UPDATE users SET github_login = 'bound-gh' WHERE id = ?1",
            [bound_id],
        )
        .unwrap();
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, unbound_id, ProjectMemberRole::Member).unwrap();
        add_project_member(&conn, project_id, bound_id, ProjectMemberRole::Member).unwrap();
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();

        let issue = create_task(&conn, task_input(project_id, None), &access).unwrap();
        conn.execute(
            "UPDATE tasks SET github_issue_url = 'https://github.com/acme/repo/issues/1'
             WHERE id = ?1",
            [issue.id],
        )
        .unwrap();

        let error = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(unbound_id)),
            &access,
        )
        .unwrap_err();
        assert!(error.contains("GitHub"));
        assert_eq!(
            get_task(&conn, issue.id).unwrap().unwrap().assignee_id,
            None
        );

        let updated = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(bound_id)),
            &access,
        )
        .unwrap();
        assert_eq!(updated.assignee_id, Some(bound_id));

        // A legacy assignment made before the rule may stay while other fields change.
        conn.execute(
            "UPDATE tasks SET assignee_id = ?1 WHERE id = ?2",
            params![unbound_id, issue.id],
        )
        .unwrap();
        let kept = update_task_fields(
            &conn,
            issue.id,
            task_input(project_id, Some(unbound_id)),
            &access,
        )
        .unwrap();
        assert_eq!(kept.assignee_id, Some(unbound_id));

        let local = create_task(&conn, task_input(project_id, None), &access).unwrap();
        let local_updated = update_task_fields(
            &conn,
            local.id,
            task_input(project_id, Some(unbound_id)),
            &access,
        )
        .unwrap();
        assert_eq!(local_updated.assignee_id, Some(unbound_id));
    }

    #[test]
    fn last_project_owner_cannot_be_removed() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "owner retention");
        let owner_id = insert_user(&conn, "owner", "user");
        let member_id = insert_user(&conn, "member", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();

        assert!(remove_project_member(&conn, project_id, owner_id).is_err());

        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Owner).unwrap();
        remove_project_member(&conn, project_id, owner_id).unwrap();
        let members = list_project_members(&conn, project_id).unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].user_id, member_id);
    }

    #[test]
    fn project_task_count_supports_deletion_protection() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "count tasks");
        insert_task(&conn, project_id, None);
        assert_eq!(count_tasks_for_project(&conn, project_id).unwrap(), 1);
    }

    fn task_input(project_id: i64, assignee_id: Option<i64>) -> TaskInput {
        TaskInput {
            project_id,
            title: "implement phase 2".to_string(),
            description: "detail".to_string(),
            status: "todo".to_string(),
            priority: "high".to_string(),
            assignee_id,
            start_date: "2026-11-27".to_string(),
            due_date: "2026-12-01".to_string(),
        }
    }

    #[test]
    fn owner_creates_task_with_activity() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "create task");
        let owner_id = insert_user(&conn, "owner", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();

        let task = create_task(&conn, task_input(project_id, Some(owner_id)), &access).unwrap();
        assert_eq!(task.project_id, project_id);
        assert_eq!(task.priority, TaskPriority::High);

        let activities = list_activities(&conn, task.id).unwrap();
        assert_eq!(activities.len(), 1);
        assert_eq!(activities[0].action, "created");
    }

    #[test]
    fn member_cannot_create_task() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "member create");
        let member_id = insert_user(&conn, "member", "user");
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();
        let access = build_project_access(&conn, member_id, project_id, false).unwrap();

        assert!(create_task(&conn, task_input(project_id, Some(member_id)), &access).is_err());
    }

    #[test]
    fn task_validation_rejects_bad_dates_and_assignees() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "validation");
        let owner_id = insert_user(&conn, "owner", "user");
        let outsider_id = insert_user(&conn, "outsider", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let mut input = task_input(project_id, Some(owner_id));
        input.due_date = "2026-12-01 00:00".to_string();
        assert!(create_task(&conn, input, &access).is_err());

        let mut input = task_input(project_id, Some(outsider_id));
        input.due_date = "2026-12-01".to_string();
        assert!(create_task(&conn, input, &access).is_err());
    }

    #[test]
    fn status_changes_record_history_and_completion_date() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "status");
        let owner_id = insert_user(&conn, "owner", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let task = create_task(&conn, task_input(project_id, Some(owner_id)), &access).unwrap();

        let task = update_task_status(&conn, task.id, "done", &access).unwrap();
        assert_eq!(task.status, TaskStatus::Done);
        assert!(task.completed_at.is_some());
        let activities = list_activities(&conn, task.id).unwrap();
        assert_eq!(activities[0].action, "status_changed");

        let task = update_task_status(&conn, task.id, "todo", &access).unwrap();
        assert_eq!(task.status, TaskStatus::Todo);
        assert_eq!(task.completed_at, None);
    }

    #[test]
    fn ai_classification_requires_edit_permission_and_records_the_change() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "classification");
        let owner_id = insert_user(&conn, "owner", "user");
        let member_id = insert_user(&conn, "member", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();
        let owner = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let member = build_project_access(&conn, member_id, project_id, false).unwrap();
        let task = create_task(&conn, task_input(project_id, Some(member_id)), &owner).unwrap();
        let fingerprint = classification_fingerprint(&task);

        assert!(
            apply_task_classification(&conn, task.id, "done", "urgent", &fingerprint, &member,)
                .is_err()
        );

        let task =
            apply_task_classification(&conn, task.id, "done", "urgent", &fingerprint, &owner)
                .unwrap();
        assert_eq!(task.status, TaskStatus::Done);
        assert_eq!(task.priority, TaskPriority::Urgent);
        assert!(task.completed_at.is_some());
        let activities = list_activities(&conn, task.id).unwrap();
        assert_eq!(activities[0].action, "classification_updated");
        let details: Value = serde_json::from_str(&activities[0].details).unwrap();
        assert_eq!(details["status"]["from"], "todo");
        assert_eq!(details["status"]["to"], "done");
        assert_eq!(details["priority"]["from"], "high");
        assert_eq!(details["priority"]["to"], "urgent");
        assert!(details.get("source").is_none());
    }

    #[test]
    fn ai_classification_rejects_a_stale_suggestion() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "stale classification");
        let owner_id = insert_user(&conn, "owner", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        let access = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let task = create_task(&conn, task_input(project_id, Some(owner_id)), &access).unwrap();
        let fingerprint = classification_fingerprint(&task);
        let mut changed_input = task_input(project_id, Some(owner_id));
        changed_input.title = "changed after the suggestion".to_string();
        update_task_fields(&conn, task.id, changed_input, &access).unwrap();

        assert!(
            apply_task_classification(&conn, task.id, "done", "urgent", &fingerprint, &access,)
                .is_err()
        );
        let unchanged = get_task(&conn, task.id).unwrap().unwrap();
        assert_eq!(unchanged.status, TaskStatus::Todo);
        assert_eq!(unchanged.priority, TaskPriority::High);
        assert_eq!(list_activities(&conn, task.id).unwrap().len(), 2);
    }

    #[test]
    fn comments_and_summary_use_project_permissions() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "summary");
        let owner_id = insert_user(&conn, "owner", "user");
        let member_id = insert_user(&conn, "member", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();
        let owner = build_project_access(&conn, owner_id, project_id, false).unwrap();
        let member = build_project_access(&conn, member_id, project_id, false).unwrap();
        let task = create_task(&conn, task_input(project_id, Some(member_id)), &owner).unwrap();

        add_task_comment(&conn, task.id, "progress update", &member).unwrap();
        let comments = list_comments(&conn, task.id).unwrap();
        assert_eq!(comments[0].content, "progress update");

        update_task_status(&conn, task.id, "done", &member).unwrap();
        let summary = project_summary(&conn, project_id).unwrap();
        assert_eq!(summary.total_tasks, 1);
        assert_eq!(summary.done_count, 1);
        assert_eq!(summary.completion_percent, 100);
    }

    #[test]
    fn project_tracking_aggregates_workload_and_recent_activity() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "tracking");
        let member_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, member_id, ProjectMemberRole::Member).unwrap();
        let access = build_project_access(&conn, member_id, project_id, true).unwrap();
        let mut input = task_input(project_id, Some(member_id));
        input.due_date = "2020-01-01".to_string();
        let task = create_task(&conn, input, &access).unwrap();
        update_task_status(&conn, task.id, "in_progress", &access).unwrap();

        let workload = project_member_load(&conn, project_id).unwrap();
        assert_eq!(workload[0].open_tasks, 1);
        assert_eq!(workload[0].overdue_tasks, 1);

        let activities = project_recent_activities(&conn, project_id, 10).unwrap();
        assert_eq!(activities.len(), 2);
        assert_eq!(activities[0].action, "status_changed");
        assert_eq!(activities[0].task_id, task.id);
    }

    #[test]
    fn board_groups_tasks_by_status() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "board");
        let user_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, user_id, ProjectMemberRole::Owner).unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status) VALUES (?1, 'first', 'todo'), (?1, 'second', 'in_progress'), (?1, 'third', 'done')",
            [project_id],
        )
        .unwrap();

        let tasks = list_tasks(&conn, &TaskFilters::default(), user_id, false).unwrap();
        let columns = tasks_by_status(tasks);
        assert_eq!(columns.len(), 5);
        assert_eq!(columns[0].tasks.len(), 1);
        assert_eq!(columns[1].tasks.len(), 1);
        assert_eq!(columns[3].tasks.len(), 1);
        assert!(columns[0].tasks[0].can_update);
    }

    #[test]
    fn calendar_places_due_tasks_in_week_cells() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "calendar");
        let user_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, user_id, ProjectMemberRole::Owner).unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, due_date) VALUES (?1, 'scheduled', '2026-12-05')",
            [project_id],
        )
        .unwrap();
        let tasks = list_tasks(&conn, &TaskFilters::default(), user_id, false).unwrap();

        let weeks = build_calendar(&tasks, "2026-12").unwrap();
        assert_eq!(weeks.len(), 6);
        assert_eq!(weeks.iter().map(|week| week.len()).sum::<usize>(), 42);
        assert_eq!(
            weeks
                .iter()
                .flatten()
                .filter(|day| day.date == "2026-12-05")
                .flat_map(|day| day.tasks.iter())
                .count(),
            1
        );
    }

    #[test]
    fn calendar_month_navigation_wraps_year() {
        assert_eq!(shift_month("2026-12", 1).unwrap(), "2027-01");
        assert_eq!(shift_month("2026-01", -1).unwrap(), "2025-12");
    }

    #[test]
    fn filters_only_return_tasks_visible_to_the_user() {
        let conn = initialized_conn();
        let visible_project = insert_project(&conn, "visible");
        let hidden_project = insert_project(&conn, "hidden");
        let member_id = insert_user(&conn, "member", "user");
        add_project_member(&conn, visible_project, member_id, ProjectMemberRole::Member).unwrap();
        insert_task(&conn, visible_project, Some(member_id));
        insert_task(&conn, hidden_project, None);

        let tasks = list_tasks(&conn, &TaskFilters::default(), member_id, false).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].project_id, visible_project);
    }

    #[test]
    fn github_source_filter_returns_only_issues_in_priority_order() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "github overview");
        let user_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, user_id, ProjectMemberRole::Owner).unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, priority, github_issue_url) VALUES
             (?1, 'local urgent', 'urgent', NULL),
             (?1, 'github low', 'low', 'https://github.com/example/repo/issues/1'),
             (?1, 'github urgent', 'urgent', 'https://github.com/example/repo/issues/2'),
             (?1, 'github high', 'high', 'https://github.com/example/repo/issues/3')",
            [project_id],
        )
        .unwrap();

        let filters = TaskFilters {
            source: "github".to_string(),
            ..TaskFilters::default()
        };
        let tasks = list_tasks(&conn, &filters, user_id, false).unwrap();
        let titles = tasks
            .iter()
            .map(|task| task.title.as_str())
            .collect::<Vec<_>>();
        assert_eq!(titles, ["github urgent", "github high", "github low"]);
        assert!(tasks.iter().all(|task| task.github_url.is_some()));
    }

    #[test]
    fn task_summary_counts_status_priority_and_overdue_work() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "summary overview");
        let user_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, user_id, ProjectMemberRole::Owner).unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority, due_date) VALUES
             (?1, 'todo', 'todo', 'urgent', '2020-01-01'),
             (?1, 'progress', 'in_progress', 'high', NULL),
             (?1, 'review', 'in_review', 'medium', NULL),
             (?1, 'done', 'done', 'urgent', '2020-01-01'),
             (?1, 'cancelled', 'cancelled', 'high', '2020-01-01')",
            [project_id],
        )
        .unwrap();

        let tasks = list_tasks(&conn, &TaskFilters::default(), user_id, false).unwrap();
        let summary = summarize_tasks(&tasks);
        assert_eq!(summary.total, 5);
        assert_eq!(summary.unfinished, 3);
        assert_eq!(summary.todo, 1);
        assert_eq!(summary.in_progress, 1);
        assert_eq!(summary.in_review, 1);
        assert_eq!(summary.done, 1);
        assert_eq!(summary.cancelled, 1);
        assert_eq!(summary.overdue, 1);
        assert_eq!(summary.urgent, 2);
        assert_eq!(summary.high, 2);
        assert_eq!(summary.high_priority, 4);
    }

    #[test]
    fn unfinished_filter_excludes_done_and_cancelled_and_combines_with_status() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "unfinished");
        let user_id = insert_user(&conn, "worker", "user");
        add_project_member(&conn, project_id, user_id, ProjectMemberRole::Owner).unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status) VALUES
             (?1, 'todo', 'todo'),
             (?1, 'in progress', 'in_progress'),
             (?1, 'in review', 'in_review'),
             (?1, 'done', 'done'),
             (?1, 'cancelled', 'cancelled')",
            [project_id],
        )
        .unwrap();

        assert_eq!(
            list_tasks(&conn, &TaskFilters::default(), user_id, false)
                .unwrap()
                .len(),
            5
        );

        let filters = TaskFilters {
            unfinished: true,
            ..TaskFilters::default()
        };
        let tasks = list_tasks(&conn, &filters, user_id, false).unwrap();
        let mut statuses = tasks
            .iter()
            .map(|task| task.status.as_str())
            .collect::<Vec<_>>();
        statuses.sort_unstable();
        assert_eq!(statuses, ["in_progress", "in_review", "todo"]);

        let filters = TaskFilters {
            status: "done".to_string(),
            unfinished: true,
            ..TaskFilters::default()
        };
        assert!(list_tasks(&conn, &filters, user_id, false)
            .unwrap()
            .is_empty());
    }

    fn insert_feishu_user(conn: &Connection, username: &str, open_id: &str) -> i64 {
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, feishu_open_id)
             VALUES (?1, 'test', ?1, 'user', ?2)",
            params![username, open_id],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn feishu_directory_members_mirror_into_projects() {
        let conn = initialized_conn();
        let local_only = insert_user(&conn, "local-only", "user");
        let feishu_a = insert_feishu_user(&conn, "feishu-a", "ou_a");
        let feishu_b = insert_feishu_user(&conn, "feishu-b", "ou_b");
        let first = insert_project(&conn, "first");
        let second = insert_project(&conn, "second");

        add_feishu_members(&conn, Some(first)).unwrap();
        assert_eq!(list_project_members(&conn, first).unwrap().len(), 2);
        assert!(list_project_members(&conn, second).unwrap().is_empty());

        let added = add_feishu_members(&conn, None).unwrap();
        assert_eq!(added, 2);
        assert_eq!(list_project_members(&conn, second).unwrap().len(), 2);
        assert_eq!(
            project_member_role(&conn, second, local_only).unwrap(),
            None
        );

        add_project_member(&conn, first, feishu_a, ProjectMemberRole::Owner).unwrap();
        assert_eq!(add_feishu_members(&conn, None).unwrap(), 0);
        assert_eq!(
            project_member_role(&conn, first, feishu_a).unwrap(),
            Some(ProjectMemberRole::Owner)
        );

        remove_project_member(&conn, first, feishu_b).unwrap();
        assert!(project_member_role(&conn, first, feishu_b)
            .unwrap()
            .is_none());
        assert_eq!(add_feishu_members(&conn, None).unwrap(), 1);
        assert_eq!(
            project_member_role(&conn, first, feishu_b).unwrap(),
            Some(ProjectMemberRole::Member)
        );
    }

    #[test]
    fn user_options_treat_blank_github_login_as_unbound_and_keep_avatar() {
        let conn = initialized_conn();
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, github_login, avatar_url)
             VALUES ('blank', 'x', 'Blank', 'user', '   ', 'https://example.com/a.png')",
            [],
        )
        .unwrap();

        let users = list_user_options(&conn).unwrap();
        let blank = users.iter().find(|user| user.username == "blank").unwrap();
        assert_eq!(blank.github_login, None);
        assert_eq!(
            blank.avatar_url.as_deref(),
            Some("https://example.com/a.png")
        );
    }

    #[test]
    fn task_list_filters_by_label_and_carries_chips() {
        let conn = initialized_conn();
        let project_id = insert_project(&conn, "label filter");
        let owner_id = insert_user(&conn, "boss", "user");
        add_project_member(&conn, project_id, owner_id, ProjectMemberRole::Owner).unwrap();
        let labeled = insert_task(&conn, project_id, None);
        let plain = insert_task(&conn, project_id, None);
        let label_id: i64 = conn
            .query_row(
                "SELECT id FROM task_labels WHERE name = '软件问题'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO task_label_links (task_id, label_id, source) VALUES (?1, ?2, 'manual')",
            params![labeled, label_id],
        )
        .unwrap();

        let filters = TaskFilters {
            label_id: Some(label_id),
            ..TaskFilters::default()
        };
        let tasks = list_tasks(&conn, &filters, owner_id, false).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, labeled);
        assert_eq!(tasks[0].labels.len(), 1);
        assert_eq!(tasks[0].labels[0].name, "软件问题");
        assert_eq!(tasks[0].labels[0].group_name, "type");

        let all = list_tasks(&conn, &TaskFilters::default(), owner_id, false).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all
            .iter()
            .find(|task| task.id == plain)
            .unwrap()
            .labels
            .is_empty());
    }
}
