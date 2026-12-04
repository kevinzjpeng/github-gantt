#![allow(dead_code)]

//! GitHub connector storage and issue → task synchronisation.
//!
//! A connector holds one GitHub credential and API base, so GitHub Enterprise can
//! be added without new tables. A watched repository maps one GitHub repository
//! onto one knowledge-base project; issues of that repository become tasks.

use crate::tasks::{is_responsible_assignee, TaskPriority, TaskStatus};
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};

pub const DEFAULT_BASE_URL: &str = "https://api.github.com";
pub const BOT_NAME: &str = "GitHub 同步";
pub const MAX_ISSUES_PER_SYNC: usize = 1000;

const PER_PAGE: usize = 100;
const MAX_PAGES: usize = 10;
const MAX_TITLE_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 19000;
const SQLITE_TIME_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

#[derive(Debug, Clone, PartialEq)]
pub struct Connector {
    pub id: i64,
    pub name: String,
    pub base_url: String,
    pub token_mask: String,
    pub has_token: bool,
    pub account_login: Option<String>,
    pub enabled: bool,
    pub last_checked_at: Option<String>,
    pub last_error: Option<String>,
    pub repo_count: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WatchedRepo {
    pub id: i64,
    pub connector_id: i64,
    pub connector_name: String,
    pub project_id: i64,
    pub project_name: String,
    pub full_name: String,
    pub labels: String,
    pub enabled: bool,
    pub last_synced_at: Option<String>,
    pub last_result: String,
    pub issue_task_count: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncRun {
    pub id: i64,
    pub full_name: String,
    pub project_name: String,
    pub trigger_kind: String,
    pub status: String,
    pub created_count: i64,
    pub updated_count: i64,
    pub unchanged_count: i64,
    pub local_newer_count: i64,
    pub ignored_count: i64,
    pub duration_seconds: i64,
    pub message: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Credential {
    pub api_base: String,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncPlan {
    pub repo_id: i64,
    pub project_id: i64,
    pub full_name: String,
    pub labels: String,
    pub credential: Credential,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    Created,
    Updated,
    Unchanged,
    LocalNewer,
    Ignored,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncSummary {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub local_newer: usize,
    pub ignored: usize,
    /// Issues whose cached comments were refreshed in this run.
    pub comments: usize,
    pub comment_errors: usize,
    pub truncated: bool,
    pub errors: Vec<String>,
    pub error: Option<String>,
}

impl SyncSummary {
    pub fn failed(error: String) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }

    /// An issue the database refused still counts as not imported.
    pub fn reject(&mut self, error: String) {
        self.ignored += 1;
        if self.errors.len() < 3 {
            self.errors.push(error);
        }
    }

    pub fn count(&mut self, outcome: UpsertOutcome) {
        match outcome {
            UpsertOutcome::Created => self.created += 1,
            UpsertOutcome::Updated => self.updated += 1,
            UpsertOutcome::Unchanged => self.unchanged += 1,
            UpsertOutcome::LocalNewer => self.local_newer += 1,
            UpsertOutcome::Ignored => self.ignored += 1,
        }
    }

    pub fn succeeded(&self) -> bool {
        self.error.is_none() && self.errors.is_empty()
    }

    pub fn message(&self) -> String {
        match &self.error {
            Some(error) => format!("同步失败：{}", error),
            None => {
                let mut message = format!(
                    "新增 {} · 更新 {} · 无变化 {} · 本地较新 {} · 忽略 {}",
                    self.created, self.updated, self.unchanged, self.local_newer, self.ignored
                );
                if self.comments > 0 {
                    message.push_str(&format!(" · 同步评论 {} 个 Issue", self.comments));
                }
                if self.comment_errors > 0 {
                    message.push_str(&format!(
                        "；{} 个 Issue 的评论同步失败",
                        self.comment_errors
                    ));
                }
                if self.truncated {
                    message.push_str(&format!("（只取最近 {} 条）", MAX_ISSUES_PER_SYNC));
                }
                if !self.errors.is_empty() {
                    message.push_str(&format!("；写入失败：{}", self.errors.join("；")));
                }
                message
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubLabel {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHubActor {
    #[serde(default)]
    pub login: Option<String>,
}

/// The subset of the issue payload the task board needs.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubIssue {
    pub number: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub state_reason: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub closed_at: Option<String>,
    /// The issues endpoint also returns pull requests; this field is the only
    /// reliable way to tell the two apart.
    #[serde(default)]
    pub pull_request: Option<Value>,
    #[serde(default)]
    pub labels: Vec<GitHubLabel>,
    #[serde(default)]
    pub assignees: Vec<GitHubActor>,
    #[serde(default)]
    pub user: Option<GitHubActor>,
    /// Number of comments GitHub reports for the issue. Comparing this with the
    /// cached count is how the sync decides whether comments need a refetch.
    #[serde(default)]
    pub comments: i64,
}

fn truncate_chars(value: &str, maximum: usize) -> String {
    if value.chars().count() <= maximum {
        return value.to_string();
    }
    // The suffix is appended after cutting, so the cut must leave room for it or
    // column CHECK constraints (e.g. title <= 200) would reject the result.
    const SUFFIX: &str = "\n…[内容过长已截断]";
    let cut_length = maximum.saturating_sub(SUFFIX.chars().count());
    let cut: String = value.chars().take(cut_length).collect();
    format!("{}{}", cut, SUFFIX)
}

pub fn sql_now() -> String {
    Utc::now().format(SQLITE_TIME_FORMAT).to_string()
}

fn trim_to_none(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// GitHub answers with RFC 3339 while SQLite stores bare UTC seconds, so both
/// sides of the conflict rule need one comparable representation.
pub fn github_time_to_sql(raw: &str) -> Option<String> {
    DateTime::parse_from_rfc3339(raw.trim()).ok().map(|time| {
        time.with_timezone(&Utc)
            .format(SQLITE_TIME_FORMAT)
            .to_string()
    })
}

pub fn github_date(raw: Option<&str>) -> Option<String> {
    let value = raw.and_then(github_time_to_sql)?;
    Some(value.chars().take(10).collect())
}

/// SQLite stores bare UTC seconds (`CURRENT_TIMESTAMP`), so a stored timestamp is
/// read back as a naive UTC time.
pub fn seconds_since(raw: &str) -> Option<i64> {
    NaiveDateTime::parse_from_str(raw.trim(), SQLITE_TIME_FORMAT)
        .ok()
        .map(|started| {
            Utc::now()
                .signed_duration_since(started.and_utc())
                .num_seconds()
        })
}

pub fn minutes_since(raw: &str) -> Option<i64> {
    seconds_since(raw).map(|seconds| seconds / 60)
}

fn elapsed_seconds(started_at: &str) -> i64 {
    seconds_since(started_at).unwrap_or(0).max(0)
}

/// `0` switches the scheduler off, and a missing or unreadable timestamp counts as
/// due so a damaged setting cannot silence synchronization forever.
pub fn auto_sync_due(interval_minutes: i64, last_run: Option<&str>) -> bool {
    if interval_minutes <= 0 {
        return false;
    }
    match last_run {
        None => true,
        Some(raw) => match minutes_since(raw) {
            Some(elapsed) => elapsed < 0 || elapsed >= interval_minutes,
            None => true,
        },
    }
}

pub fn normalize_base_url(raw: &str) -> Result<String, String> {
    let value = raw.trim().trim_end_matches('/');
    if value.is_empty() {
        return Ok(DEFAULT_BASE_URL.to_string());
    }
    let (rest, secure) = match value.strip_prefix("https://") {
        Some(rest) => (rest, true),
        None => match value.strip_prefix("http://") {
            Some(rest) => (rest, false),
            None => return Err("GitHub API 地址必须以 https:// 开头".to_string()),
        },
    };
    if !secure {
        let host = rest.split('/').next().unwrap_or_default();
        let local = host.starts_with("127.0.0.1")
            || host.starts_with("localhost")
            || host.starts_with("[::1]");
        if !local {
            return Err("只有本机测试地址可以用 http，线上连接器必须用 https://".to_string());
        }
    }
    if rest.is_empty()
        || rest.contains(char::is_whitespace)
        || value.contains('?')
        || value.contains('#')
    {
        return Err("GitHub API 地址格式不正确".to_string());
    }
    Ok(value.to_string())
}

/// Accepts `owner/repo` or any repository URL a paste may bring along, including
/// `.../owner/repo/issues/12`, and returns the canonical short form.
pub fn parse_repo_full_name(raw: &str) -> Result<String, String> {
    let example = "示例：TechxArtisanStudio/Openterface_QT";
    let mut value = raw.trim().trim_end_matches('/');
    for scheme in ["https://", "http://"] {
        if let Some(rest) = value.strip_prefix(scheme) {
            match rest.find('/') {
                Some(index) => value = rest[index + 1..].trim_end_matches('/'),
                None => return Err(format!("仓库地址缺少 owner/repo，{}", example)),
            }
            break;
        }
    }
    value = value.trim_end_matches(".git").trim_start_matches('/');

    let mut parts = value.split('/');
    let owner = parts.next().unwrap_or_default().trim();
    let repo = parts.next().unwrap_or_default().trim();
    if owner.is_empty() || repo.is_empty() {
        return Err(format!("请填写 owner/repo，{}", example));
    }
    for segment in [owner, repo] {
        let valid = !segment.is_empty()
            && segment
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || ".-_".contains(character));
        if !valid {
            return Err(format!("仓库名 {} 含非法字符", segment));
        }
    }
    Ok(format!("{}/{}", owner, repo))
}

pub fn mask_token(token: &str) -> String {
    let token = token.trim();
    if token.is_empty() {
        return "未配置（只读公开仓库）".to_string();
    }
    let characters: Vec<char> = token.chars().collect();
    if characters.len() <= 12 {
        return "••••••••".to_string();
    }
    let head: String = characters[..3].iter().collect();
    let tail: String = characters[characters.len() - 3..].iter().collect();
    format!("{}••••{}", head, tail)
}

fn validate_token(token: &str) -> Result<(), String> {
    if token.chars().any(char::is_whitespace) {
        return Err("访问令牌不能包含空格或换行".to_string());
    }
    if token.chars().count() > 255 {
        return Err("访问令牌过长，请确认粘贴内容".to_string());
    }
    Ok(())
}

pub fn is_pull_request(issue: &GitHubIssue) -> bool {
    issue.pull_request.is_some()
}

pub fn map_status(issue: &GitHubIssue) -> TaskStatus {
    if issue.state == "closed" {
        return if issue.state_reason.as_deref() == Some("not_planned") {
            TaskStatus::Cancelled
        } else {
            TaskStatus::Done
        };
    }
    let assigned = issue
        .assignees
        .iter()
        .any(|assignee| trim_to_none(assignee.login.as_deref().unwrap_or_default()).is_some());
    if assigned {
        TaskStatus::InProgress
    } else {
        TaskStatus::Todo
    }
}

fn label_words(labels: &[GitHubLabel]) -> Vec<String> {
    labels
        .iter()
        .flat_map(|label| {
            let normalized: String = label
                .name
                .to_lowercase()
                .chars()
                .map(|character| {
                    if character.is_ascii_alphanumeric() {
                        character
                    } else {
                        ' '
                    }
                })
                .collect();
            normalized
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<String>>()
        })
        .collect()
}

/// GitHub has no priority field, so the well-known priority label vocabulary
/// decides how urgent an imported task looks on the board.
pub fn map_priority(labels: &[GitHubLabel]) -> TaskPriority {
    let words = label_words(labels);
    let hits = |candidates: &[&str]| words.iter().any(|word| candidates.contains(&word.as_str()));
    if hits(&["urgent", "critical", "p0", "blocker"]) {
        TaskPriority::Urgent
    } else if hits(&["high", "p1"]) {
        TaskPriority::High
    } else if hits(&["low", "p3", "trivial", "nice"]) {
        TaskPriority::Low
    } else {
        TaskPriority::Medium
    }
}

fn first_assignee_login(issue: &GitHubIssue) -> Option<String> {
    issue
        .assignees
        .iter()
        .filter_map(|assignee| trim_to_none(assignee.login.as_deref().unwrap_or_default()))
        .next()
}

fn author_login(issue: &GitHubIssue) -> String {
    issue
        .user
        .as_ref()
        .and_then(|user| trim_to_none(user.login.as_deref().unwrap_or_default()))
        .unwrap_or_else(|| "GitHub".to_string())
}

/// GitHub owns the text and the knowledge base owns the local dates, so the
/// synced description keeps the issue body plus its labels for search.
pub fn issue_description(issue: &GitHubIssue) -> String {
    let body = truncate_chars(
        issue.body.as_deref().unwrap_or("").trim(),
        MAX_DESCRIPTION_CHARS,
    );
    let names: Vec<&str> = issue
        .labels
        .iter()
        .map(|label| label.name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    let description = if names.is_empty() {
        body
    } else {
        format!("{}\n\nGitHub 标签：{}", body, names.join(", "))
    };
    truncate_chars(&description, MAX_DESCRIPTION_CHARS + 200)
}

pub fn normalize_github_login(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let login = trimmed.strip_prefix('@').unwrap_or(trimmed);
    let valid_chars = login
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-');
    let valid_edges = login
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphanumeric())
        && login
            .chars()
            .last()
            .is_some_and(|character| character.is_ascii_alphanumeric());
    if login.is_empty() || login.len() > 39 || !valid_chars || !valid_edges || login.contains("--")
    {
        return Err("GitHub 账号格式不正确".to_string());
    }
    Ok(Some(login.to_string()))
}

fn resolve_login(conn: &Connection, login: &str) -> Result<Option<i64>, String> {
    conn.query_row(
        "SELECT id FROM users
         WHERE lower(COALESCE(github_login, '')) = lower(?1)
            OR lower(username) = lower(?1)
            OR lower(COALESCE(en_name, '')) = lower(?1)
            OR lower(display_name) = lower(?1)
         ORDER BY CASE
                    WHEN lower(COALESCE(github_login, '')) = lower(?1) THEN 0
                    WHEN lower(username) = lower(?1) THEN 1
                    ELSE 2
                  END,
                  id
         LIMIT 1",
        [login],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .map_err(|error| format!("Failed to match GitHub login: {}", error))
}

fn is_project_member(conn: &Connection, project_id: i64, user_id: i64) -> Result<bool, String> {
    let value: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM project_members WHERE project_id = ?1 AND user_id = ?2)",
            params![project_id, user_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to check project membership: {}", error))?;
    Ok(value != 0)
}

/// GitHub issues are assigned only through an explicitly bound GitHub account;
/// name and username matches must not put work on somebody's plate.
fn resolve_assignee(conn: &Connection, login: &str) -> Result<Option<i64>, String> {
    conn.query_row(
        "SELECT id FROM users
         WHERE lower(COALESCE(github_login, '')) = lower(?1)
         ORDER BY id
         LIMIT 1",
        [login],
        |row| row.get::<_, i64>(0),
    )
    .optional()
    .map_err(|error| format!("Failed to match GitHub assignee: {}", error))
}

/// Only assign a synced task to somebody who can actually see the project and,
/// once the project has a responsible team, belongs to that team.
fn assignee_for_issue(
    conn: &Connection,
    project_id: i64,
    issue: &GitHubIssue,
) -> Result<Option<i64>, String> {
    let Some(login) = first_assignee_login(issue) else {
        return Ok(None);
    };
    let Some(user_id) = resolve_assignee(conn, &login)? else {
        return Ok(None);
    };
    if !is_project_member(conn, project_id, user_id)? {
        return Ok(None);
    }
    if !is_responsible_assignee(conn, project_id, user_id)? {
        return Ok(None);
    }
    Ok(Some(user_id))
}

fn log_sync_activity(
    conn: &Connection,
    task_id: i64,
    action: &str,
    details: Value,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO task_activities (task_id, actor_id, actor_name, action, details) VALUES (?1, NULL, ?2, ?3, ?4)",
        params![task_id, BOT_NAME, action, details.to_string()],
    )
    .map_err(|error| format!("Failed to record sync activity: {}", error))?;
    Ok(())
}

/// One issue becomes one task, keyed on (watched repository, issue number).
///
/// Conflict rule: GitHub overwrites a task only when the issue changed after the
/// last sync *and* after the local edit, so dragging a card on the board survives
/// the next scheduled run. `start_date`, `due_date` and the project stay local.
pub fn upsert_issue(
    conn: &Connection,
    plan: &SyncPlan,
    issue: &GitHubIssue,
) -> Result<UpsertOutcome, String> {
    if is_pull_request(issue) {
        return Ok(UpsertOutcome::Ignored);
    }
    let title = truncate_chars(issue.title.trim(), MAX_TITLE_CHARS);
    if title.trim().is_empty() {
        return Ok(UpsertOutcome::Ignored);
    }

    let status = map_status(issue);
    let priority = map_priority(&issue.labels);
    let description = issue_description(issue);
    let issue_created_at = github_time_to_sql(&issue.created_at);
    let issue_updated_at = github_time_to_sql(&issue.updated_at);
    let completed_at = matches!(status, TaskStatus::Done | TaskStatus::Cancelled)
        .then(|| github_date(issue.closed_at.as_deref()).or_else(|| issue_updated_at.clone()))
        .flatten();
    let synced_at = sql_now();

    let existing = conn
        .query_row(
            "SELECT id, updated_at, github_updated_at, assignee_id, github_created_at FROM tasks
             WHERE github_repo_id = ?1 AND github_issue_number = ?2",
            params![plan.repo_id, issue.number],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()
        .map_err(|error| format!("Failed to look up synced task: {}", error))?;

    conn.execute_batch("SAVEPOINT github_issue_upsert")
        .map_err(|error| format!("Failed to start issue update: {}", error))?;
    let result = (|| -> Result<UpsertOutcome, String> {
        let Some((task_id, local_updated_at, seen, existing_assignee, existing_created_at)) =
            existing
        else {
            let assignee_id = assignee_for_issue(conn, plan.project_id, issue)?;
            let author = author_login(issue);
            let created_by_id = resolve_login(conn, &author)?;
            conn.execute(
                "INSERT INTO tasks (
                    project_id, title, description, status, priority, assignee_id,
                    start_date, due_date, created_by_id, created_by_name, completed_at,
                    source, github_repo_id, github_issue_number, github_issue_url,
                    github_created_at, github_updated_at, github_synced_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7, ?8, ?9, 'github', ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    plan.project_id,
                    title,
                    description,
                    status.as_str(),
                    priority.as_str(),
                    assignee_id,
                    created_by_id,
                    truncate_chars(&author, 100),
                    completed_at,
                    plan.repo_id,
                    issue.number,
                    issue.html_url,
                    issue_created_at,
                    issue_updated_at,
                    synced_at
                ],
            )
            .map_err(|error| format!("Failed to import issue {}: {}", issue.number, error))?;

            let task_id = conn.last_insert_rowid();
            log_sync_activity(
                conn,
                task_id,
                "github_imported",
                json!({ "issue": issue.number, "repo": plan.full_name, "status": status.as_str() }),
            )?;
            return Ok(UpsertOutcome::Created);
        };

        if existing_created_at.is_none() {
            if let Some(created) = &issue_created_at {
                conn.execute(
                    "UPDATE tasks SET github_created_at=?1 WHERE id=?2 AND github_created_at IS NULL",
                    params![created, task_id],
                )
                .map_err(|error| {
                    format!(
                        "Failed to backfill issue {} creation time: {}",
                        issue.number, error
                    )
                })?;
            }
        }

        if let (Some(issue_updated_at), Some(seen)) = (&issue_updated_at, &seen) {
            if issue_updated_at <= seen {
                if existing_assignee.is_none() {
                    if let Some(mapped) = assignee_for_issue(conn, plan.project_id, issue)? {
                        conn.execute(
                            "UPDATE tasks SET assignee_id=?1, updated_at=CURRENT_TIMESTAMP
                             WHERE id=?2 AND assignee_id IS NULL",
                            params![mapped, task_id],
                        )
                        .map_err(|error| {
                            format!(
                                "Failed to backfill issue {} assignee: {}",
                                issue.number, error
                            )
                        })?;
                        log_sync_activity(
                            conn,
                            task_id,
                            "github_assigned",
                            json!({
                                "issue": issue.number,
                                "repo": plan.full_name,
                                "assignee_id": mapped
                            }),
                        )?;
                        return Ok(UpsertOutcome::Updated);
                    }
                }
                return Ok(UpsertOutcome::Unchanged);
            }
            if let Some(local_updated_at) = &local_updated_at {
                if local_updated_at > issue_updated_at {
                    return Ok(UpsertOutcome::LocalNewer);
                }
            }
        }

        let assignee_id = assignee_for_issue(conn, plan.project_id, issue)?;
        conn.execute(
            "UPDATE tasks SET title=?1, description=?2, status=?3, priority=?4, assignee_id=?5,
             completed_at=?6, github_issue_url=?7, github_updated_at=?8, github_synced_at=?9,
             updated_at=CURRENT_TIMESTAMP
             WHERE id=?10",
            params![
                title,
                description,
                status.as_str(),
                priority.as_str(),
                assignee_id,
                completed_at,
                issue.html_url,
                issue_updated_at,
                synced_at,
                task_id
            ],
        )
        .map_err(|error| format!("Failed to refresh issue {}: {}", issue.number, error))?;

        crate::feedback::sync_task_outcome(conn, task_id)?;
        log_sync_activity(
            conn,
            task_id,
            "github_synced",
            json!({ "issue": issue.number, "repo": plan.full_name, "status": status.as_str() }),
        )?;
        Ok(UpsertOutcome::Updated)
    })();
    match result {
        Ok(outcome) => {
            conn.execute_batch("RELEASE github_issue_upsert")
                .map_err(|error| format!("Failed to commit issue update: {}", error))?;
            Ok(outcome)
        }
        Err(error) => {
            conn.execute_batch("ROLLBACK TO github_issue_upsert; RELEASE github_issue_upsert")
                .map_err(|rollback_error| {
                    format!("{}; rollback failed: {}", error, rollback_error)
                })?;
            Err(error)
        }
    }
}

fn id_exists(conn: &Connection, table: &str, id: i64) -> Result<bool, String> {
    let value: i64 = conn
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {} WHERE id = ?1)", table),
            [id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to load {} {}: {}", table, id, error))?;
    Ok(value != 0)
}

fn name_taken(conn: &Connection, name: &str) -> Result<bool, String> {
    let value: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM github_connectors WHERE name = ?1)",
            [name],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to check connector name: {}", error))?;
    Ok(value != 0)
}

pub fn add_connector(
    conn: &Connection,
    name: &str,
    base_url: &str,
    token: &str,
) -> Result<i64, String> {
    let name = name.trim();
    let characters = name.chars().count();
    if characters == 0 || characters > 50 {
        return Err("连接器名称需要 1 到 50 个字符".to_string());
    }
    let api_base = normalize_base_url(base_url)?;
    let token = token.trim();
    validate_token(token)?;
    if name_taken(conn, name)? {
        return Err("同名连接器已存在，请换个名称或直接更新它的令牌".to_string());
    }

    conn.execute(
        "INSERT INTO github_connectors (name, base_url, token) VALUES (?1, ?2, ?3)",
        params![name, api_base, token],
    )
    .map_err(|error| format!("Failed to save connector: {}", error))?;
    Ok(conn.last_insert_rowid())
}

/// Blank submissions keep the stored token; the field is write-only in the UI.
pub fn update_connector_token(
    conn: &Connection,
    connector_id: i64,
    token: &str,
) -> Result<bool, String> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(false);
    }
    validate_token(token)?;
    conn.execute(
        "UPDATE github_connectors SET token = ?2, last_error = NULL, last_checked_at = NULL WHERE id = ?1",
        params![connector_id, token],
    )
    .map_err(|error| format!("Failed to replace token: {}", error))?;
    Ok(true)
}

pub fn set_connector_enabled(
    conn: &Connection,
    connector_id: i64,
    enabled: bool,
) -> Result<(), String> {
    conn.execute(
        "UPDATE github_connectors SET enabled = ?2 WHERE id = ?1",
        params![connector_id, enabled as i64],
    )
    .map_err(|error| format!("Failed to update connector state: {}", error))?;
    Ok(())
}

pub fn delete_connector(conn: &Connection, connector_id: i64) -> Result<(), String> {
    conn.execute(
        "DELETE FROM github_connectors WHERE id = ?1",
        [connector_id],
    )
    .map_err(|error| format!("Failed to delete connector: {}", error))?;
    Ok(())
}

pub fn record_connector_check(
    conn: &Connection,
    connector_id: i64,
    account_login: Option<&str>,
    error: Option<&str>,
) -> Result<(), String> {
    conn.execute(
        "UPDATE github_connectors
            SET account_login = COALESCE(?2, account_login), last_checked_at = ?3, last_error = ?4
          WHERE id = ?1",
        params![connector_id, account_login, sql_now(), error],
    )
    .map_err(|error| format!("Failed to store connector check result: {}", error))?;
    Ok(())
}

/// Disabled connectors still answer a connection test, so an administrator can fix
/// a token before switching synchronization back on.
pub fn connector_credential(
    conn: &Connection,
    connector_id: i64,
) -> Result<Option<Credential>, String> {
    conn.query_row(
        "SELECT base_url, token FROM github_connectors WHERE id = ?1",
        [connector_id],
        |row| {
            Ok(Credential {
                api_base: row.get(0)?,
                token: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(|error| format!("Failed to load connector credential: {}", error))
}

pub fn list_connectors(conn: &Connection) -> Result<Vec<Connector>, String> {
    let mut statement = conn
        .prepare(
            "SELECT c.id, c.name, c.base_url, c.token, c.account_login, c.enabled,
                    c.last_checked_at, c.last_error,
                    (SELECT COUNT(*) FROM github_repos r WHERE r.connector_id = c.id)
               FROM github_connectors c ORDER BY c.name",
        )
        .map_err(|error| format!("Failed to prepare connectors: {}", error))?;

    let rows = statement.query_map([], |row| {
        let token: String = row.get(3)?;
        Ok(Connector {
            id: row.get(0)?,
            name: row.get(1)?,
            base_url: row.get(2)?,
            token_mask: mask_token(&token),
            has_token: !token.trim().is_empty(),
            account_login: row.get(4)?,
            enabled: row.get::<_, i64>(5)? != 0,
            last_checked_at: row.get(6)?,
            last_error: row.get(7)?,
            repo_count: row.get(8)?,
        })
    });

    rows.map(|rows| rows.filter_map(|row| row.ok()).collect())
        .map_err(|error| format!("Failed to read connectors: {}", error))
}

pub fn add_repo(
    conn: &Connection,
    connector_id: i64,
    project_id: i64,
    full_name: &str,
    labels: &str,
) -> Result<i64, String> {
    if !id_exists(conn, "github_connectors", connector_id)? {
        return Err("请先创建 GitHub 连接器".to_string());
    }
    if !id_exists(conn, "projects", project_id)? {
        return Err("目标任务项目不存在".to_string());
    }

    let full_name = parse_repo_full_name(full_name)?;
    let labels = trim_to_none(labels).unwrap_or_default();
    if labels.chars().count() > 200 {
        return Err("标签过滤条件过长".to_string());
    }

    let duplicate: i64 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM github_repos
              WHERE connector_id = ?1 AND full_name = ?2 AND project_id = ?3)",
            params![connector_id, full_name, project_id],
            |row| row.get(0),
        )
        .map_err(|error| format!("Failed to check watched repository: {}", error))?;
    if duplicate != 0 {
        return Err("该仓库已经在这个项目里观察过了".to_string());
    }

    conn.execute(
        "INSERT INTO github_repos (connector_id, project_id, full_name, labels) VALUES (?1, ?2, ?3, ?4)",
        params![connector_id, project_id, full_name, labels],
    )
    .map_err(|error| format!("Failed to add watched repository: {}", error))?;
    Ok(conn.last_insert_rowid())
}

pub fn set_repo_enabled(conn: &Connection, repo_id: i64, enabled: bool) -> Result<(), String> {
    conn.execute(
        "UPDATE github_repos SET enabled = ?2 WHERE id = ?1",
        params![repo_id, enabled as i64],
    )
    .map_err(|error| format!("Failed to update repository state: {}", error))?;
    Ok(())
}

pub fn delete_repo(conn: &Connection, repo_id: i64) -> Result<(), String> {
    conn.execute("DELETE FROM github_repos WHERE id = ?1", [repo_id])
        .map_err(|error| format!("Failed to delete watched repository: {}", error))?;
    Ok(())
}

pub fn list_repos(conn: &Connection, project_id: Option<i64>) -> Result<Vec<WatchedRepo>, String> {
    let mut statement = conn
        .prepare(
            "SELECT r.id, r.connector_id, c.name, r.project_id, p.name, r.full_name, r.labels, r.enabled,
                    r.last_synced_at, r.last_result,
                    (SELECT COUNT(*) FROM tasks t WHERE t.github_repo_id = r.id)
               FROM github_repos r
               JOIN github_connectors c ON c.id = r.connector_id
               JOIN projects p ON p.id = r.project_id
              WHERE (?1 IS NULL OR r.project_id = ?1)
              ORDER BY p.name, r.full_name",
        )
        .map_err(|error| format!("Failed to prepare watched repositories: {}", error))?;

    let rows = statement.query_map(params![project_id], |row| {
        Ok(WatchedRepo {
            id: row.get(0)?,
            connector_id: row.get(1)?,
            connector_name: row.get(2)?,
            project_id: row.get(3)?,
            project_name: row.get(4)?,
            full_name: row.get(5)?,
            labels: row.get(6)?,
            enabled: row.get::<_, i64>(7)? != 0,
            last_synced_at: row.get(8)?,
            last_result: row.get::<_, String>(9)?,
            issue_task_count: row.get(10)?,
        })
    });

    rows.map(|rows| rows.filter_map(|row| row.ok()).collect())
        .map_err(|error| format!("Failed to read watched repositories: {}", error))
}

fn read_plan(conn: &Connection, id_clause: &str, id: Option<i64>) -> Result<Vec<SyncPlan>, String> {
    let sql = format!(
        "SELECT r.id, r.project_id, r.full_name, r.labels, c.base_url, c.token
           FROM github_repos r JOIN github_connectors c ON c.id = r.connector_id
          WHERE r.enabled = 1 AND c.enabled = 1 {}
          ORDER BY r.id",
        id_clause
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| format!("Failed to prepare sync plans: {}", error))?;

    let rows = match id {
        Some(id) => statement.query_map([id], map_plan),
        None => statement.query_map([], map_plan),
    }
    .map_err(|error| format!("Failed to query sync plans: {}", error))?;

    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("Failed to read sync plans: {}", error))
}

fn map_plan(row: &rusqlite::Row<'_>) -> rusqlite::Result<SyncPlan> {
    Ok(SyncPlan {
        repo_id: row.get(0)?,
        project_id: row.get(1)?,
        full_name: row.get(2)?,
        labels: row.get(3)?,
        credential: Credential {
            api_base: row.get(4)?,
            token: row.get(5)?,
        },
    })
}

pub fn sync_plan(conn: &Connection, repo_id: i64) -> Result<Option<SyncPlan>, String> {
    Ok(read_plan(conn, "AND r.id = ?1", Some(repo_id))?.pop())
}

pub fn list_sync_plans(conn: &Connection) -> Result<Vec<SyncPlan>, String> {
    read_plan(conn, "", None)
}

pub fn project_sync_plans(conn: &Connection, project_id: i64) -> Result<Vec<SyncPlan>, String> {
    read_plan(conn, "AND r.project_id = ?1", Some(project_id))
}

pub fn record_run(
    conn: &Connection,
    repo_id: i64,
    trigger: &str,
    started_at: &str,
    summary: &SyncSummary,
) -> Result<(), String> {
    let status = if summary.succeeded() { "ok" } else { "error" };
    let message = truncate_chars(&summary.message(), 500);

    conn.execute(
        "INSERT INTO github_sync_runs (
            repo_id, trigger_kind, status, created_count, updated_count, unchanged_count,
            local_newer_count, ignored_count, duration_seconds, message, started_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            repo_id,
            trigger,
            status,
            summary.created as i64,
            summary.updated as i64,
            summary.unchanged as i64,
            summary.local_newer as i64,
            summary.ignored as i64,
            elapsed_seconds(started_at).max(0),
            message,
            started_at
        ],
    )
    .map_err(|error| format!("Failed to record sync run: {}", error))?;

    conn.execute(
        "UPDATE github_repos SET last_synced_at = ?2, last_result = ?3 WHERE id = ?1",
        params![repo_id, started_at, message],
    )
    .map_err(|error| format!("Failed to update repository result: {}", error))?;
    Ok(())
}

/// Same rows as `list_runs`, narrowed to one project so the project page can show
/// its own synchronization history without reaching the backend.
pub fn list_project_runs(
    conn: &Connection,
    project_id: i64,
    limit: i64,
) -> Result<Vec<SyncRun>, String> {
    let mut statement = conn
        .prepare(
            "SELECT s.id, r.full_name, p.name, s.trigger_kind, s.status, s.created_count,
                    s.updated_count, s.unchanged_count, s.local_newer_count, s.ignored_count,
                    s.duration_seconds, s.message, s.started_at
               FROM github_sync_runs s
               JOIN github_repos r ON r.id = s.repo_id
               JOIN projects p ON p.id = r.project_id
              WHERE r.project_id = ?1
              ORDER BY s.started_at DESC, s.id DESC LIMIT ?2",
        )
        .map_err(|error| format!("Failed to prepare project sync runs: {}", error))?;

    let rows = statement.query_map(params![project_id, limit], |row| {
        Ok(SyncRun {
            id: row.get(0)?,
            full_name: row.get(1)?,
            project_name: row.get(2)?,
            trigger_kind: row.get(3)?,
            status: row.get(4)?,
            created_count: row.get(5)?,
            updated_count: row.get(6)?,
            unchanged_count: row.get(7)?,
            local_newer_count: row.get(8)?,
            ignored_count: row.get(9)?,
            duration_seconds: row.get(10)?,
            message: row.get(11)?,
            started_at: row.get(12)?,
        })
    });

    rows.map(|rows| rows.filter_map(|row| row.ok()).collect())
        .map_err(|error| format!("Failed to read project sync runs: {}", error))
}

pub fn list_runs(conn: &Connection, limit: i64) -> Result<Vec<SyncRun>, String> {
    let mut statement = conn
        .prepare(
            "SELECT s.id, r.full_name, p.name, s.trigger_kind, s.status, s.created_count,
                    s.updated_count, s.unchanged_count, s.local_newer_count, s.ignored_count,
                    s.duration_seconds, s.message, s.started_at
               FROM github_sync_runs s
               JOIN github_repos r ON r.id = s.repo_id
               JOIN projects p ON p.id = r.project_id
              ORDER BY s.started_at DESC, s.id DESC LIMIT ?1",
        )
        .map_err(|error| format!("Failed to prepare sync runs: {}", error))?;

    let rows = statement.query_map([limit], |row| {
        Ok(SyncRun {
            id: row.get(0)?,
            full_name: row.get(1)?,
            project_name: row.get(2)?,
            trigger_kind: row.get(3)?,
            status: row.get(4)?,
            created_count: row.get(5)?,
            updated_count: row.get(6)?,
            unchanged_count: row.get(7)?,
            local_newer_count: row.get(8)?,
            ignored_count: row.get(9)?,
            duration_seconds: row.get(10)?,
            message: row.get(11)?,
            started_at: row.get(12)?,
        })
    });

    rows.map(|rows| rows.filter_map(|row| row.ok()).collect())
        .map_err(|error| format!("Failed to read sync runs: {}", error))
}

fn request(client: &reqwest::Client, url: &str, token: Option<&str>) -> reqwest::RequestBuilder {
    let mut builder = client
        .get(url)
        .header("User-Agent", "kb-task-sync")
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = token.and_then(trim_to_none) {
        builder = builder.header("Authorization", format!("Bearer {}", token));
    }
    builder
}

/// GitHub error bodies can echo the request URL. The token only ever lives in the
/// header, so the status and the API message are safe to show an administrator.
async fn describe_error(response: reqwest::Response) -> String {
    let status = response.status().as_u16();
    let message = response
        .json::<Value>()
        .await
        .ok()
        .and_then(|body| body["message"].as_str().and_then(trim_to_none))
        .unwrap_or_else(|| "请求失败".to_string());
    format!("HTTP {} · {}", status, message)
}

/// `GET /user` proves the token works and shows which login will appear in issue
/// assignee lists. An empty token is legal, but only reads public repositories.
pub async fn verify_credential(
    client: &reqwest::Client,
    credential: &Credential,
) -> Result<String, String> {
    if trim_to_none(&credential.token).is_none() {
        let url = format!("{}/rate_limit", credential.api_base);
        return match request(client, &url, None).send().await {
            Ok(response) if response.status().is_success() => {
                Ok("匿名（只读公开仓库）".to_string())
            }
            Ok(response) => Err(describe_error(response).await),
            Err(error) => Err(format!("无法连接 GitHub API：{}", error)),
        };
    }

    let url = format!("{}/user", credential.api_base);
    match request(client, &url, Some(&credential.token)).send().await {
        Ok(response) => {
            let status = response.status();
            let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
            if !status.is_success() {
                let message = body["message"].as_str().unwrap_or("请求被拒绝");
                return Err(format!("HTTP {} · {}", status.as_u16(), message));
            }
            body["login"]
                .as_str()
                .and_then(trim_to_none)
                .ok_or_else(|| "GitHub 未返回账号信息".to_string())
        }
        Err(error) => Err(format!("无法连接 GitHub API：{}", error)),
    }
}

pub async fn fetch_issues(
    client: &reqwest::Client,
    plan: &SyncPlan,
) -> Result<(Vec<GitHubIssue>, bool), String> {
    let mut issues = Vec::new();
    let url = format!(
        "{}/repos/{}/issues",
        plan.credential.api_base, plan.full_name
    );

    for page in 1..=MAX_PAGES {
        let mut builder = request(client, &url, Some(&plan.credential.token)).query(&[
            ("state", "all".to_string()),
            ("sort", "updated".to_string()),
            ("direction", "desc".to_string()),
            ("per_page", PER_PAGE.to_string()),
            ("page", page.to_string()),
        ]);
        if let Some(labels) = trim_to_none(&plan.labels) {
            builder = builder.query(&[("labels", labels)]);
        }

        let response = builder
            .send()
            .await
            .map_err(|error| format!("无法连接 GitHub API：{}", error))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(format!(
                "仓库 {} 不存在，或令牌没有读取权限",
                plan.full_name
            ));
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err("令牌无效或已过期".to_string());
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(format!(
                "被 GitHub 限流或权限不足：{}",
                describe_error(response).await
            ));
        }
        if !status.is_success() {
            return Err(describe_error(response).await);
        }

        let page_issues: Vec<GitHubIssue> = response
            .json()
            .await
            .map_err(|error| format!("GitHub 响应解析失败：{}", error))?;
        let short_page = page_issues.len() < PER_PAGE;
        issues.extend(page_issues);
        if short_page {
            return Ok((issues, false));
        }
    }

    Ok((issues, true))
}

/// Bounds for the issue comment tool so a huge thread cannot blow up the AI
/// context or the request budget.
pub const MAX_ISSUE_COMMENTS: usize = 30;
pub const MAX_COMMENT_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub struct IssueComment {
    pub author: String,
    pub created_at: String,
    pub body: String,
}

async fn github_json(
    client: &reqwest::Client,
    credential: &Credential,
    url: &str,
) -> Result<Value, String> {
    let response = request(client, url, Some(&credential.token))
        .send()
        .await
        .map_err(|error| format!("无法连接 GitHub API：{}", error))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err("目标不存在（404），可能路径错误或令牌无权限".to_string());
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        return Err(format!("被 GitHub 限流或权限不足：{}", describe_error(response).await));
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err("令牌无效，或该接口需要授权的连接器".to_string());
    }
    if !status.is_success() {
        return Err(describe_error(response).await);
    }
    response
        .json::<Value>()
        .await
        .map_err(|error| format!("GitHub 响应解析失败：{}", error))
}

pub async fn fetch_issue_comments(
    client: &reqwest::Client,
    credential: &Credential,
    full_name: &str,
    issue_number: i64,
) -> Result<(Vec<IssueComment>, bool), String> {
    let url = format!(
        "{}/repos/{}/issues/{}/comments?per_page=100",
        credential.api_base, full_name, issue_number
    );
    let body = github_json(client, credential, &url).await?;
    let items = body.as_array().cloned().unwrap_or_default();
    let truncated = items.len() > MAX_ISSUE_COMMENTS;
    let comments = items
        .into_iter()
        .take(MAX_ISSUE_COMMENTS)
        .map(|item| IssueComment {
            author: item["user"]["login"].as_str().unwrap_or("unknown").to_string(),
            created_at: item["created_at"].as_str().unwrap_or("").to_string(),
            body: truncate_chars(item["body"].as_str().unwrap_or(""), MAX_COMMENT_CHARS),
        })
        .collect();
    Ok((comments, truncated))
}

/// A comment kept in the local cache. Latest comments win when a thread exceeds
/// one page, which is what the task page wants to show anyway.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncedComment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommentSyncCandidate {
    pub task_id: i64,
    pub issue_number: i64,
    pub github_total: i64,
}

pub const MAX_STORED_COMMENTS: usize = 100;
pub const MAX_STORED_COMMENT_CHARS: usize = 8000;

pub async fn fetch_issue_comments_for_storage(
    client: &reqwest::Client,
    credential: &Credential,
    full_name: &str,
    issue_number: i64,
) -> Result<Vec<SyncedComment>, String> {
    let url = format!(
        "{}/repos/{}/issues/{}/comments?per_page={}&sort=created&direction=desc",
        credential.api_base, full_name, issue_number, MAX_STORED_COMMENTS
    );
    let body = github_json(client, credential, &url).await?;
    let items = body.as_array().cloned().unwrap_or_default();
    Ok(items
        .into_iter()
        .take(MAX_STORED_COMMENTS)
        .filter_map(|item| {
            let id = item["id"].as_i64()?;
            Some(SyncedComment {
                id,
                author: item["user"]["login"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_string(),
                body: truncate_chars(
                    item["body"].as_str().unwrap_or(""),
                    MAX_STORED_COMMENT_CHARS,
                ),
                created_at: github_time_to_sql(item["created_at"].as_str().unwrap_or("")),
                updated_at: github_time_to_sql(item["updated_at"].as_str().unwrap_or("")),
            })
        })
        .collect())
}

/// Issues whose GitHub comment count differs from the cached count, either
/// because comments were added or removed.
pub fn comment_sync_candidates(
    conn: &Connection,
    plan: &SyncPlan,
    issues: &[GitHubIssue],
) -> Result<Vec<CommentSyncCandidate>, String> {
    let mut candidates = Vec::new();
    for issue in issues.iter().filter(|issue| !is_pull_request(issue)) {
        let stored = conn
            .query_row(
                "SELECT id, github_comments_total FROM tasks
                 WHERE github_repo_id = ?1 AND github_issue_number = ?2",
                params![plan.repo_id, issue.number],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(|error| format!("Failed to read cached comment count: {}", error))?;
        let Some((task_id, stored_total)) = stored else {
            continue;
        };
        if issue.comments != stored_total {
            candidates.push(CommentSyncCandidate {
                task_id,
                issue_number: issue.number,
                github_total: issue.comments,
            });
        }
    }
    Ok(candidates)
}

pub fn replace_issue_comments(
    conn: &Connection,
    task_id: i64,
    github_total: i64,
    comments: &[SyncedComment],
) -> Result<(), String> {
    conn.execute_batch("SAVEPOINT github_comment_sync")
        .map_err(|error| format!("Failed to start comment update: {}", error))?;
    let result = (|| -> Result<(), String> {
        conn.execute(
            "DELETE FROM github_issue_comments WHERE task_id = ?1",
            [task_id],
        )
        .map_err(|error| format!("Failed to clear cached comments: {}", error))?;
        let synced_at = sql_now();
        for comment in comments {
            conn.execute(
                "INSERT INTO github_issue_comments (
                    task_id, github_comment_id, author, body, github_created_at,
                    github_updated_at, synced_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    task_id,
                    comment.id,
                    comment.author,
                    comment.body,
                    comment.created_at,
                    comment.updated_at,
                    synced_at
                ],
            )
            .map_err(|error| format!("Failed to store issue comment {}: {}", comment.id, error))?;
        }
        // The marker stores GitHub's own count, not the number of cached rows:
        // a thread longer than one page would otherwise be refetched forever.
        conn.execute(
            "UPDATE tasks SET github_comments_total = ?1, github_comments_synced_at = ?2
             WHERE id = ?3",
            params![github_total, synced_at, task_id],
        )
        .map_err(|error| format!("Failed to record comment sync: {}", error))?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            conn.execute_batch("RELEASE github_comment_sync")
                .map_err(|error| format!("Failed to commit comment update: {}", error))?;
            Ok(())
        }
        Err(error) => {
            conn.execute_batch("ROLLBACK TO github_comment_sync; RELEASE github_comment_sync")
                .map_err(|rollback_error| {
                    format!("{}; rollback failed: {}", error, rollback_error)
                })?;
            Err(error)
        }
    }
}

pub fn list_issue_comments(conn: &Connection, task_id: i64) -> Result<Vec<SyncedComment>, String> {
    let mut statement = conn
        .prepare(
            "SELECT github_comment_id, author, body, github_created_at, github_updated_at
             FROM github_issue_comments
             WHERE task_id = ?1
             ORDER BY github_created_at ASC, github_comment_id ASC",
        )
        .map_err(|error| format!("Failed to read cached comments: {}", error))?;
    let rows = statement
        .query_map([task_id], |row| {
            Ok(SyncedComment {
                id: row.get(0)?,
                author: row.get(1)?,
                body: row.get(2)?,
                created_at: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })
        .map_err(|error| format!("Failed to read cached comments: {}", error))?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|error| format!("Failed to read cached comments: {}", error))
}

pub fn comment_sync_meta(conn: &Connection, task_id: i64) -> (i64, Option<String>) {
    conn.query_row(
        "SELECT github_comments_total, github_comments_synced_at FROM tasks WHERE id = ?1",
        [task_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap_or((0, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn issue(body: Value) -> GitHubIssue {
        serde_json::from_value(body).expect("test payload should match the GitHub issue shape")
    }

    fn sample_issue(number: i64, updated_at: &str) -> Value {
        json!({
            "number": number,
            "title": "键盘无法识别",
            "body": "插上 USB 后没有反应",
            "state": "open",
            "html_url": format!("https://github.com/acme/widgets/issues/{}", number),
            "updated_at": updated_at,
            "labels": [{ "name": "bug" }, { "name": "priority: high" }],
            "assignees": [{ "login": "kevinzjpeng" }],
            "user": { "login": "reporter" }
        })
    }

    fn connection() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        db::initialize(&mut conn).unwrap();
        conn.execute(
            "UPDATE users SET username = 'kevinzjpeng', github_login = 'kevinzjpeng'
             WHERE role = 'admin'",
            [],
        )
        .unwrap();
        conn
    }

    fn seeded_plan(conn: &Connection) -> SyncPlan {
        conn.execute("INSERT INTO projects (name) VALUES ('GitHub 同步测试')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        // create_project normally makes the creator an owner, so the fixture does too.
        conn.execute(
            "INSERT INTO project_members (project_id, user_id, role)
             VALUES (?1, (SELECT id FROM users WHERE role = 'admin'), 'owner')",
            [project_id],
        )
        .unwrap();
        add_connector(conn, "test", DEFAULT_BASE_URL, "test-token").unwrap();
        let repo_id = add_repo(conn, 1, project_id, "acme/widgets", "").unwrap();
        SyncPlan {
            repo_id,
            project_id,
            full_name: "acme/widgets".to_string(),
            labels: String::new(),
            credential: Credential {
                api_base: DEFAULT_BASE_URL.to_string(),
                token: "test-token".to_string(),
            },
        }
    }

    fn task_row(conn: &Connection, number: i64) -> (i64, String, String, Option<String>) {
        conn.query_row(
            "SELECT id, title, status, due_date FROM tasks WHERE github_issue_number = ?1",
            [number],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
    }

    #[test]
    fn repository_input_accepts_short_forms_and_urls() {
        assert_eq!(
            parse_repo_full_name("  TechxArtisanStudio/Openterface_QT ").unwrap(),
            "TechxArtisanStudio/Openterface_QT"
        );
        assert_eq!(
            parse_repo_full_name("https://github.com/acme/widgets/issues/12").unwrap(),
            "acme/widgets"
        );
        assert_eq!(
            parse_repo_full_name("https://github.com/acme/widgets.git").unwrap(),
            "acme/widgets"
        );
        assert!(parse_repo_full_name("acme").is_err());
        assert!(parse_repo_full_name("https://github.com").is_err());
        assert!(parse_repo_full_name("acme/widgets extra").is_err());
        assert!(parse_repo_full_name("").is_err());
    }

    #[test]
    fn api_base_stays_https_outside_localhost() {
        assert_eq!(normalize_base_url("").unwrap(), DEFAULT_BASE_URL);
        assert_eq!(
            normalize_base_url("https://github.example.com/api/v3/").unwrap(),
            "https://github.example.com/api/v3"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:8080/api").unwrap(),
            "http://127.0.0.1:8080/api"
        );
        assert!(normalize_base_url("http://github.example.com").is_err());
        assert!(normalize_base_url("github.com").is_err());
        assert!(normalize_base_url("https://api.github.com?access_token=x").is_err());
    }

    #[test]
    fn masked_token_never_contains_the_secret() {
        let token = "tok_abcdefghijklmnopqrstuvwxyz";
        let masked = mask_token(token);
        assert_eq!(masked, "tok••••xyz");
        assert!(!masked.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(mask_token("").contains("未配置"));
        assert_eq!(mask_token("short"), "••••••••");
    }

    #[test]
    fn connector_storage_validates_input_and_masks_secrets() {
        let conn = connection();
        assert!(add_connector(&conn, "  ", DEFAULT_BASE_URL, "").is_err());
        assert!(add_connector(&conn, "a", "ftp://host", "").is_err());
        assert!(add_connector(&conn, "a", DEFAULT_BASE_URL, "ghp has spaces").is_err());
        assert!(add_connector(&conn, "a", DEFAULT_BASE_URL, &"x".repeat(256)).is_err());

        let connector_id = add_connector(&conn, "a", DEFAULT_BASE_URL, "").unwrap();
        assert!(add_connector(&conn, "a", DEFAULT_BASE_URL, "").is_err());
        assert!(!list_connectors(&conn).unwrap()[0].has_token);

        assert!(!update_connector_token(&conn, connector_id, "").unwrap());
        assert!(
            update_connector_token(&conn, connector_id, "tok_abcdefghijklmnopqrstuvwxyz").is_ok()
        );
        let connector = list_connectors(&conn).unwrap().remove(0);
        assert!(connector.has_token);
        assert_eq!(connector.token_mask, "tok••••xyz");
        assert!(!connector.token_mask.contains("abcdefghijklmnopqrstuvwxyz"));

        record_connector_check(&conn, connector_id, Some("kevinzjpeng"), None).unwrap();
        let connector = &list_connectors(&conn).unwrap()[0];
        assert_eq!(connector.account_login.as_deref(), Some("kevinzjpeng"));
        assert!(connector.last_error.is_none());
        assert!(connector.last_checked_at.is_some());

        record_connector_check(
            &conn,
            connector_id,
            None,
            Some("HTTP 401 · Bad credentials"),
        )
        .unwrap();
        let connector = &list_connectors(&conn).unwrap()[0];
        assert_eq!(
            connector.last_error.as_deref(),
            Some("HTTP 401 · Bad credentials"),
            "a failed check must not erase the known account"
        );
    }

    #[test]
    fn issue_mapping_uses_github_semantics() {
        let open = issue(sample_issue(1, "2026-11-01T00:00:00Z"));
        assert_eq!(map_status(&open), TaskStatus::InProgress);
        assert_eq!(map_priority(&open.labels), TaskPriority::High);
        assert!(!is_pull_request(&open));
        assert!(issue_description(&open).contains("GitHub 标签：bug, priority: high"));
        assert!(issue_description(&open).starts_with("插上 USB 后没有反应"));

        let mut with_pr = sample_issue(2, "2026-11-01T00:00:00Z");
        with_pr["pull_request"] = json!({ "html_url": "x" });
        assert!(is_pull_request(&issue(with_pr)));

        let mut closed = sample_issue(3, "2026-11-01T00:00:00Z");
        closed["state"] = Value::String("closed".to_string());
        closed["closed_at"] = Value::String("2026-11-05T08:00:00Z".to_string());
        closed["assignees"] = Value::Array(vec![]);
        let closed = issue(closed);
        assert_eq!(map_status(&closed), TaskStatus::Done);
        assert_eq!(
            github_date(closed.closed_at.as_deref()).as_deref(),
            Some("2026-11-05")
        );

        let mut abandoned = closed.clone();
        abandoned.state_reason = Some("not_planned".to_string());
        assert_eq!(map_status(&abandoned), TaskStatus::Cancelled);

        let urgent = issue(json!({
            "number": 4, "title": "t", "state": "open", "updated_at": "2026-11-01T00:00:00Z",
            "labels": [{ "name": "Priority: P0" }]
        }));
        assert_eq!(map_priority(&urgent.labels), TaskPriority::Urgent);
        assert_eq!(
            map_status(&urgent),
            TaskStatus::Todo,
            "no assignee means todo"
        );

        let plain = issue(json!({
            "number": 6, "title": "t", "state": "open", "updated_at": "2026-11-01T00:00:00Z",
            "labels": [{ "name": "documentation" }, { "name": "height: 30px" }]
        }));
        assert_eq!(map_priority(&plain.labels), TaskPriority::Medium);

        let low = issue(json!({
            "number": 7, "title": "t", "state": "open", "updated_at": "2026-11-01T00:00:00Z",
            "labels": [{ "name": "good first issue" }]
        }));
        assert_eq!(map_priority(&low.labels), TaskPriority::Medium);
    }

    #[test]
    fn github_timestamps_compare_with_sqlite_clocks() {
        assert_eq!(
            github_time_to_sql("2026-11-28T03:04:05Z").as_deref(),
            Some("2026-11-28 03:04:05")
        );
        assert_eq!(
            github_time_to_sql("2026-11-28T11:04:05+08:00").as_deref(),
            Some("2026-11-28 03:04:05")
        );
        assert_eq!(github_time_to_sql("not a time"), None);
        assert_eq!(github_time_to_sql(""), None);
    }

    #[test]
    fn synced_issue_upsert_follows_the_conflict_rule() {
        let conn = connection();
        let plan = seeded_plan(&conn);

        let created = upsert_issue(
            &conn,
            &plan,
            &issue(sample_issue(11, "2026-11-01T00:00:00Z")),
        )
        .unwrap();
        assert_eq!(created, UpsertOutcome::Created);
        let (task_id, title, status, _) = task_row(&conn, 11);
        assert_eq!(title, "键盘无法识别");
        assert_eq!(status, "in_progress");

        conn.execute(
            "UPDATE tasks SET due_date = '2026-12-31' WHERE id = ?1",
            [task_id],
        )
        .unwrap();
        assert_eq!(
            upsert_issue(
                &conn,
                &plan,
                &issue(sample_issue(11, "2026-11-01T00:00:00Z"))
            )
            .unwrap(),
            UpsertOutcome::Unchanged,
            "an issue that did not move since the watermark is skipped"
        );

        conn.execute(
            "UPDATE tasks SET title = '本地改的标题', status = 'done', updated_at = '2026-11-10 00:00:00' WHERE id = ?1",
            [task_id],
        )
        .unwrap();
        assert_eq!(
            upsert_issue(
                &conn,
                &plan,
                &issue(sample_issue(11, "2026-11-05T00:00:00Z"))
            )
            .unwrap(),
            UpsertOutcome::LocalNewer
        );
        let (_, title, status, due_date) = task_row(&conn, 11);
        assert_eq!(title, "本地改的标题");
        assert_eq!(status, "done");
        assert_eq!(due_date.as_deref(), Some("2026-12-31"));

        assert_eq!(
            upsert_issue(
                &conn,
                &plan,
                &issue(sample_issue(11, "2026-11-20T00:00:00Z"))
            )
            .unwrap(),
            UpsertOutcome::Updated,
            "once GitHub moves past the local edit it wins again"
        );
        let (_, title, status, due_date) = task_row(&conn, 11);
        assert_eq!(title, "键盘无法识别");
        assert_eq!(status, "in_progress");
        assert_eq!(
            due_date.as_deref(),
            Some("2026-12-31"),
            "planning dates stay local"
        );

        let activities: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_activities WHERE task_id = ?1 AND actor_name = 'GitHub 同步'",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(activities, 2, "import plus one refresh");

        let tasks: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tasks WHERE github_repo_id = ?1",
                [plan.repo_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tasks, 1, "re-syncing must not duplicate the task");
    }

    #[test]
    fn failed_github_refresh_rolls_back_task_outcome_and_activity() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        upsert_issue(
            &conn,
            &plan,
            &issue(sample_issue(13, "2026-11-01T00:00:00Z")),
        )
        .unwrap();
        let (task_id, _, _, _) = task_row(&conn, 13);
        conn.execute(
            "UPDATE tasks SET updated_at='2026-11-01 00:00:00', github_synced_at='2026-11-01 00:00:00' WHERE id=?1",
            [task_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_feedback_events (source_type,source_id,task_id,suggested_priority,decision,final_priority) VALUES ('issue',1,?1,'high','accepted','high')",
            [task_id],
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_github_activity BEFORE INSERT ON task_activities
             WHEN NEW.action='github_synced' BEGIN SELECT RAISE(ABORT,'forced activity failure'); END;",
        )
        .unwrap();
        let mut closed = sample_issue(13, "2026-11-02T00:00:00Z");
        closed["state"] = Value::String("closed".to_string());
        closed["closed_at"] = Value::String("2026-11-02T00:00:00Z".to_string());
        assert!(upsert_issue(&conn, &plan, &issue(closed)).is_err());
        let (status, completed_at, synced_at): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT status,completed_at,github_synced_at FROM tasks WHERE id=?1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "in_progress");
        assert_eq!(completed_at, None);
        assert_eq!(synced_at.as_deref(), Some("2026-11-01 00:00:00"));
        let outcome: String = conn
            .query_row(
                "SELECT outcome FROM ai_feedback_events WHERE task_id=?1",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(outcome, "open");
        let activities: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_activities WHERE task_id=?1 AND action='github_synced'",
                [task_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(activities, 0);
    }

    #[test]
    fn closed_issues_import_as_done_with_the_closing_date() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        let mut closed = sample_issue(12, "2026-11-06T00:00:00Z");
        closed["state"] = Value::String("closed".to_string());
        closed["closed_at"] = Value::String("2026-11-05T16:30:00Z".to_string());

        assert_eq!(
            upsert_issue(&conn, &plan, &issue(closed)).unwrap(),
            UpsertOutcome::Created
        );
        let (status, completed_at): (String, Option<String>) = conn
            .query_row(
                "SELECT status, completed_at FROM tasks WHERE github_issue_number = 12",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "done");
        assert_eq!(completed_at.as_deref(), Some("2026-11-05"));
    }

    #[test]
    fn pull_requests_and_blank_titles_are_ignored() {
        let conn = connection();
        let plan = seeded_plan(&conn);

        let mut with_pr = sample_issue(20, "2026-11-01T00:00:00Z");
        with_pr["pull_request"] = json!({ "html_url": "x" });
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(with_pr)).unwrap(),
            UpsertOutcome::Ignored
        );

        let mut blank = sample_issue(21, "2026-11-01T00:00:00Z");
        blank["title"] = Value::String("   ".to_string());
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(blank)).unwrap(),
            UpsertOutcome::Ignored
        );
        let tasks: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM tasks WHERE github_repo_id = ?1",
                [plan.repo_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tasks, 0);
    }

    #[test]
    fn long_issue_titles_fit_the_task_constraint() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        let mut long = sample_issue(30, "2026-11-01T00:00:00Z");
        long["title"] = Value::String("问".repeat(300));
        long["body"] = Value::String("长".repeat(50000));

        assert_eq!(
            upsert_issue(&conn, &plan, &issue(long)).unwrap(),
            UpsertOutcome::Created
        );
        let (title_len, body_len): (i64, i64) = conn
            .query_row(
                "SELECT length(title), length(description) FROM tasks WHERE github_issue_number = 30",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(title_len, MAX_TITLE_CHARS as i64);
        assert!(body_len <= (MAX_DESCRIPTION_CHARS + 200) as i64);
    }

    #[test]
    fn synced_issues_store_and_backfill_their_creation_time() {
        let conn = connection();
        let plan = seeded_plan(&conn);

        let mut payload = sample_issue(50, "2026-11-01T00:00:00Z");
        payload["created_at"] = json!("2026-10-01T08:30:00Z");
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(payload.clone())).unwrap(),
            UpsertOutcome::Created
        );
        let stored: Option<String> = conn
            .query_row(
                "SELECT github_created_at FROM tasks WHERE github_issue_number = 50",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored.as_deref(), Some("2026-10-01 08:30:00"));

        conn.execute(
            "UPDATE tasks SET github_created_at = NULL WHERE github_issue_number = 50",
            [],
        )
        .unwrap();
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(payload)).unwrap(),
            UpsertOutcome::Unchanged
        );
        let stored: Option<String> = conn
            .query_row(
                "SELECT github_created_at FROM tasks WHERE github_issue_number = 50",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            stored.as_deref(),
            Some("2026-10-01 08:30:00"),
            "a re-sync backfills rows imported before the column existed"
        );
    }

    #[test]
    fn assignees_only_map_to_project_members() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, en_name) VALUES ('outsider', 'x', '外部', 'user', 'ghost')",
            [],
        )
        .unwrap();
        let outsider = conn.last_insert_rowid();
        conn.execute("DELETE FROM project_members WHERE user_id = ?1", [outsider])
            .unwrap();

        let mut mine = sample_issue(40, "2026-11-01T00:00:00Z");
        mine["assignees"] = json!([{ "login": "KEVINZJPENG" }]);
        upsert_issue(&conn, &plan, &issue(mine)).unwrap();
        let admin_id: i64 = conn
            .query_row(
                "SELECT id FROM users WHERE username = 'kevinzjpeng'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 40",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            assigned,
            Some(admin_id),
            "login matching is case insensitive"
        );

        let mut theirs = sample_issue(41, "2026-11-01T00:00:00Z");
        theirs["assignees"] = json!([{ "login": "outsider" }]);
        upsert_issue(&conn, &plan, &issue(theirs)).unwrap();
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 41",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assigned, None, "a non-member must not receive work");

        let (created_by, created_by_id): (String, Option<i64>) = conn
            .query_row(
                "SELECT created_by_name, created_by_id FROM tasks WHERE github_issue_number = 41",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(created_by, "reporter");
        assert_eq!(created_by_id, None);
    }

    #[test]
    fn github_login_validation_accepts_handles_and_rejects_invalid_forms() {
        assert_eq!(
            normalize_github_login(" TSTC123 ").unwrap(),
            Some("TSTC123".to_string())
        );
        assert_eq!(
            normalize_github_login("@mila-gh").unwrap(),
            Some("mila-gh".to_string())
        );
        assert_eq!(normalize_github_login("").unwrap(), None);
        assert!(normalize_github_login("mila_gh").is_err());
        assert!(normalize_github_login("-mila").is_err());
        assert!(normalize_github_login("mila-").is_err());
        assert!(normalize_github_login("mila--gh").is_err());
        assert!(normalize_github_login("https://github.com/TSTC123").is_err());
        assert!(normalize_github_login(&"a".repeat(40)).is_err());
    }

    fn add_project_member(conn: &Connection, project_id: i64, user_id: i64) {
        conn.execute(
            "INSERT INTO project_members (project_id, user_id, role) VALUES (?1, ?2, 'member')",
            params![project_id, user_id],
        )
        .unwrap();
    }

    #[test]
    fn assignees_need_a_bound_github_login_not_just_a_name_match() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, en_name)
             VALUES ('feishu_name_match', 'x', '名字匹配', 'user', 'name-match')",
            [],
        )
        .unwrap();
        let user_id = conn.last_insert_rowid();
        add_project_member(&conn, plan.project_id, user_id);

        let mut by_username = sample_issue(44, "2026-11-01T00:00:00Z");
        by_username["assignees"] = json!([{ "login": "feishu_name_match" }]);
        upsert_issue(&conn, &plan, &issue(by_username)).unwrap();
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 44",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            assigned, None,
            "an unbound username match must not receive a GitHub issue"
        );

        conn.execute(
            "UPDATE users SET github_login = 'name-match' WHERE id = ?1",
            [user_id],
        )
        .unwrap();
        let mut by_binding = sample_issue(44, "2026-11-01T00:00:00Z");
        by_binding["assignees"] = json!([{ "login": "NAME-MATCH" }]);
        upsert_issue(&conn, &plan, &issue(by_binding)).unwrap();
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 44",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            assigned,
            Some(user_id),
            "binding the account makes the assignee eligible"
        );
    }

    #[test]
    fn synced_assignees_must_belong_to_the_responsible_team() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, github_login)
             VALUES ('teammate', 'x', '队友', 'editor', 'teammate-gh')",
            [],
        )
        .unwrap();
        let teammate_id = conn.last_insert_rowid();
        add_project_member(&conn, plan.project_id, teammate_id);
        conn.execute(
            "UPDATE project_members SET responsible = 1
             WHERE project_id = ?1 AND user_id = ?2",
            params![plan.project_id, teammate_id],
        )
        .unwrap();

        // The admin owns the project and has a bound account, but is not on the team.
        let admin_issue = sample_issue(45, "2026-11-01T00:00:00Z");
        assert!(admin_issue["assignees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|assignee| assignee["login"] == "kevinzjpeng"));
        upsert_issue(&conn, &plan, &issue(admin_issue)).unwrap();
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 45",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            assigned, None,
            "a bound account outside the responsible team must not receive the issue"
        );

        let mut teammate_issue = sample_issue(46, "2026-11-01T00:00:00Z");
        teammate_issue["assignees"] = json!([{ "login": "teammate-gh" }]);
        upsert_issue(&conn, &plan, &issue(teammate_issue)).unwrap();
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 46",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assigned, Some(teammate_id));
    }

    #[test]
    fn explicit_github_login_takes_precedence_over_names() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role)
             VALUES ('feishu_decoy', 'x', 'TSTC123', 'editor')",
            [],
        )
        .unwrap();
        let decoy_id = conn.last_insert_rowid();
        add_project_member(&conn, plan.project_id, decoy_id);
        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, github_login)
             VALUES ('feishu_ou_mila', 'x', '谭林', 'editor', 'TSTC123')",
            [],
        )
        .unwrap();
        let mila_id = conn.last_insert_rowid();
        add_project_member(&conn, plan.project_id, mila_id);

        let mut assigned_issue = sample_issue(42, "2026-11-01T00:00:00Z");
        assigned_issue["assignees"] = json!([{ "login": "tstc123" }]);
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(assigned_issue)).unwrap(),
            UpsertOutcome::Created
        );

        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 42",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assigned, Some(mila_id), "the explicit mapping must win");
        assert_ne!(assigned, Some(decoy_id));
    }

    #[test]
    fn unchanged_issue_backfills_assignee_after_mapping_exists() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        let mut unassigned = sample_issue(43, "2026-11-01T00:00:00Z");
        unassigned["assignees"] = json!([]);
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(unassigned)).unwrap(),
            UpsertOutcome::Created
        );

        conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role, github_login)
             VALUES ('feishu_ou_mila', 'x', '谭林', 'editor', 'TSTC123')",
            [],
        )
        .unwrap();
        let mila_id = conn.last_insert_rowid();
        add_project_member(&conn, plan.project_id, mila_id);

        let mut mapped = sample_issue(43, "2026-11-01T00:00:00Z");
        mapped["assignees"] = json!([{ "login": "TSTC123" }]);
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(mapped)).unwrap(),
            UpsertOutcome::Updated
        );
        let assigned: Option<i64> = conn
            .query_row(
                "SELECT assignee_id FROM tasks WHERE github_issue_number = 43",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(assigned, Some(mila_id));

        let activity: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM task_activities
                 WHERE task_id=(SELECT id FROM tasks WHERE github_issue_number=43)
                   AND action='github_assigned'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(activity, 1);

        let mut again = sample_issue(43, "2026-11-01T00:00:00Z");
        again["assignees"] = json!([{ "login": "TSTC123" }]);
        assert_eq!(
            upsert_issue(&conn, &plan, &issue(again)).unwrap(),
            UpsertOutcome::Unchanged,
            "the backfill must run only once"
        );
    }

    #[test]
    fn watched_repositories_validate_links_and_run_history() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        let connector_id = conn
            .query_row(
                "SELECT id FROM github_connectors WHERE name = 'test'",
                [],
                |row| row.get(0),
            )
            .unwrap();

        assert!(add_repo(&conn, 999, plan.project_id, "acme/other", "").is_err());
        assert!(add_repo(&conn, connector_id, 999, "acme/other", "").is_err());
        assert!(add_repo(&conn, connector_id, plan.project_id, "bad name", "").is_err());
        let repo_id = add_repo(
            &conn,
            connector_id,
            plan.project_id,
            "https://github.com/acme/other",
            "bug, P1",
        )
        .unwrap();
        assert!(add_repo(&conn, connector_id, plan.project_id, "acme/other", "").is_err());

        let repos = list_repos(&conn, Some(plan.project_id)).unwrap();
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].full_name, "acme/other");
        assert_eq!(repos[0].labels, "bug, P1");
        assert_eq!(repos[0].connector_name, "test");
        assert_eq!(list_repos(&conn, None).unwrap().len(), 2);
        assert!(list_repos(&conn, Some(999)).unwrap().is_empty());

        let mut summary = SyncSummary::default();
        summary.count(UpsertOutcome::Created);
        summary.count(UpsertOutcome::Updated);
        summary.count(UpsertOutcome::Ignored);
        record_run(&conn, repo_id, "manual", &sql_now(), &summary).unwrap();
        let runs = list_runs(&conn, 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].trigger_kind, "manual");
        assert_eq!(runs[0].status, "ok");
        assert_eq!(runs[0].created_count, 1);
        assert_eq!(runs[0].updated_count, 1);
        assert_eq!(runs[0].ignored_count, 1);
        assert!(runs[0].message.contains("新增 1"));
        assert_eq!(
            list_repos(&conn, None).unwrap()[0].last_result,
            runs[0].message
        );
        assert!(list_repos(&conn, None).unwrap()[0].last_synced_at.is_some());

        record_run(
            &conn,
            repo_id,
            "auto",
            &sql_now(),
            &SyncSummary::failed("令牌无效".to_string()),
        )
        .unwrap();
        let runs = list_runs(&conn, 10).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].status, "error");
        assert_eq!(runs[0].trigger_kind, "auto");
        assert!(runs[0].message.contains("同步失败"));
    }

    #[test]
    fn disabled_connectors_stop_producing_sync_plans() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        assert_eq!(
            sync_plan(&conn, plan.repo_id).unwrap().unwrap().repo_id,
            plan.repo_id
        );
        assert_eq!(list_sync_plans(&conn).unwrap().len(), 1);

        set_repo_enabled(&conn, plan.repo_id, false).unwrap();
        assert!(sync_plan(&conn, plan.repo_id).unwrap().is_none());
        assert!(list_sync_plans(&conn).unwrap().is_empty());
        set_repo_enabled(&conn, plan.repo_id, true).unwrap();
        assert_eq!(list_sync_plans(&conn).unwrap().len(), 1);

        set_connector_enabled(&conn, 1, false).unwrap();
        assert!(list_sync_plans(&conn).unwrap().is_empty());
        assert!(sync_plan(&conn, plan.repo_id).unwrap().is_none());

        delete_connector(&conn, 1).unwrap();
        assert!(list_repos(&conn, None).unwrap().is_empty());
        assert_eq!(
            list_connectors(&conn).unwrap().len(),
            0,
            "watched repositories cascade with their connector"
        );
    }

    #[test]
    fn sync_summary_reports_truncation_and_failures() {
        let mut summary = SyncSummary::default();
        summary.truncated = true;
        summary.created = MAX_ISSUES_PER_SYNC;
        assert!(summary.succeeded());
        assert!(summary
            .message()
            .contains(&format!("只取最近 {} 条", MAX_ISSUES_PER_SYNC)));

        let failed = SyncSummary::failed("仓库不存在，或令牌没有读取权限".to_string());
        assert!(!failed.succeeded());
        assert_eq!(failed.message(), "同步失败：仓库不存在，或令牌没有读取权限");

        let mut partial = SyncSummary::default();
        partial.count(UpsertOutcome::Created);
        partial.reject("Failed to import issue 9: database is locked".to_string());
        assert_eq!(partial.ignored, 1);
        assert!(!partial.succeeded());
        assert!(partial.message().contains("写入失败"));
    }

    #[test]
    fn project_plans_only_cover_their_own_repositories() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        conn.execute("INSERT INTO projects (name) VALUES ('另一个项目')", [])
            .unwrap();
        let other_project = conn.last_insert_rowid();

        assert_eq!(project_sync_plans(&conn, plan.project_id).unwrap().len(), 1);
        assert!(project_sync_plans(&conn, other_project).unwrap().is_empty());

        add_repo(&conn, 1, other_project, "acme/other", "").unwrap();
        assert_eq!(project_sync_plans(&conn, other_project).unwrap().len(), 1);
        assert_eq!(list_sync_plans(&conn).unwrap().len(), 2);
    }

    #[test]
    fn project_run_history_is_scoped_and_newest_first() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        conn.execute("INSERT INTO projects (name) VALUES ('别的项目')", [])
            .unwrap();
        let other_project = conn.last_insert_rowid();
        let other_repo = add_repo(&conn, 1, other_project, "acme/other", "").unwrap();

        record_run(
            &conn,
            plan.repo_id,
            "manual",
            &sql_now(),
            &SyncSummary::default(),
        )
        .unwrap();
        record_run(
            &conn,
            other_repo,
            "auto",
            &sql_now(),
            &SyncSummary::failed("令牌无效".to_string()),
        )
        .unwrap();
        record_run(
            &conn,
            plan.repo_id,
            "auto",
            &sql_now(),
            &SyncSummary::default(),
        )
        .unwrap();

        let runs = list_project_runs(&conn, plan.project_id, 2).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].trigger_kind, "auto", "newest round first");
        assert!(runs.iter().all(|run| run.full_name == "acme/widgets"));

        let other_runs = list_project_runs(&conn, other_project, 5).unwrap();
        assert_eq!(other_runs.len(), 1);
        assert_eq!(other_runs[0].status, "error");
        assert!(list_project_runs(&conn, 999, 5).unwrap().is_empty());
    }

    #[test]
    fn run_history_leads_with_the_latest_start_time_not_the_last_insert() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        // A short manual round can finish before a long auto round that started earlier,
        // so the auto row gets the higher id while being the older run.
        record_run(
            &conn,
            plan.repo_id,
            "manual",
            "2026-01-01 09:00:00",
            &SyncSummary::default(),
        )
        .unwrap();
        record_run(
            &conn,
            plan.repo_id,
            "auto",
            "2026-01-01 08:00:00",
            &SyncSummary::default(),
        )
        .unwrap();

        let runs = list_project_runs(&conn, plan.project_id, 5).unwrap();
        assert_eq!(runs[0].trigger_kind, "manual", "newest start time first");
        assert_eq!(runs[1].trigger_kind, "auto");

        let admin_view = list_runs(&conn, 5).unwrap();
        assert_eq!(admin_view[0].trigger_kind, "manual");
    }

    #[test]
    fn auto_schedule_honours_the_interval_and_bad_timestamps() {
        assert!(!auto_sync_due(0, None), "0 turns the scheduler off");
        assert!(auto_sync_due(30, None));
        assert!(!auto_sync_due(30, Some(&sql_now())));
        assert!(auto_sync_due(30, Some("2020-01-01 00:00:00")));
        assert!(auto_sync_due(30, Some("not a timestamp")));
        assert!(
            auto_sync_due(30, Some("2099-01-01 00:00:00")),
            "a future clock must not silence synchronization forever"
        );
    }

    #[test]
    fn connector_credentials_stay_server_side() {
        let conn = connection();
        let connector_id = add_connector(
            &conn,
            "private",
            DEFAULT_BASE_URL,
            "tok_abcdefghijklmnopqrstuvwxyz",
        )
        .unwrap();
        let credential = connector_credential(&conn, connector_id).unwrap().unwrap();
        assert_eq!(credential.api_base, DEFAULT_BASE_URL);
        assert_eq!(credential.token, "tok_abcdefghijklmnopqrstuvwxyz");
        assert!(connector_credential(&conn, 999).unwrap().is_none());

        let listed = list_connectors(&conn).unwrap().remove(0);
        assert!(!format!("{:?}", listed).contains("abcdefghijklmnopqrstuvwxyz"));

        set_connector_enabled(&conn, connector_id, false).unwrap();
        assert!(
            connector_credential(&conn, connector_id).unwrap().is_some(),
            "a disabled connector keeps its credential so the test button still works"
        );
    }

    #[test]
    fn comment_cache_tracks_issue_counts_and_replaces_rows() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        let mut payload = sample_issue(60, "2026-11-01T00:00:00Z");
        payload["comments"] = json!(2);
        let payload = issue(payload);
        upsert_issue(&conn, &plan, &payload).unwrap();
        let (task_id, _, _, _) = task_row(&conn, 60);

        let candidates = comment_sync_candidates(&conn, &plan, &[payload.clone()]).unwrap();
        assert_eq!(
            candidates.len(),
            1,
            "a new comment count must trigger a sync"
        );
        assert_eq!(candidates[0].task_id, task_id);
        assert_eq!(candidates[0].github_total, 2);

        let comments = vec![
            SyncedComment {
                id: 1,
                author: "reporter".to_string(),
                body: "still broken".to_string(),
                created_at: Some("2026-11-01 00:00:00".to_string()),
                updated_at: None,
            },
            SyncedComment {
                id: 2,
                author: "kevinzjpeng".to_string(),
                body: "fixed in v2".to_string(),
                created_at: Some("2026-11-02 00:00:00".to_string()),
                updated_at: None,
            },
        ];
        replace_issue_comments(&conn, task_id, 2, &comments).unwrap();
        assert!(comment_sync_candidates(&conn, &plan, &[payload.clone()])
            .unwrap()
            .is_empty());
        assert_eq!(comment_sync_meta(&conn, task_id).0, 2);
        assert_eq!(list_issue_comments(&conn, task_id).unwrap(), comments);

        let mut edited = payload.clone();
        edited.comments = 3;
        let candidates = comment_sync_candidates(&conn, &plan, &[edited]).unwrap();
        assert_eq!(candidates.len(), 1);
        replace_issue_comments(&conn, task_id, 3, &comments[..1]).unwrap();
        assert_eq!(
            list_issue_comments(&conn, task_id).unwrap().len(),
            1,
            "a refresh replaces the cached rows instead of appending"
        );

        conn.execute("DELETE FROM tasks WHERE id=?1", [task_id])
            .unwrap();
        assert!(list_issue_comments(&conn, task_id).unwrap().is_empty());
    }

    #[test]
    fn pull_requests_and_zero_comment_issues_are_not_comment_candidates() {
        let conn = connection();
        let plan = seeded_plan(&conn);

        let mut plain = sample_issue(70, "2026-11-01T00:00:00Z");
        plain["comments"] = json!(0);
        upsert_issue(&conn, &plan, &issue(plain.clone())).unwrap();
        assert!(comment_sync_candidates(&conn, &plan, &[issue(plain)])
            .unwrap()
            .is_empty());

        let mut pr = sample_issue(71, "2026-11-01T00:00:00Z");
        pr["comments"] = json!(4);
        pr["pull_request"] = json!({ "url": "https://api.github.com/pulls/71" });
        assert!(comment_sync_candidates(&conn, &plan, &[issue(pr)])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn issue_payloads_default_the_comment_count() {
        let conn = connection();
        let plan = seeded_plan(&conn);
        let payload = sample_issue(80, "2026-11-01T00:00:00Z");
        assert_eq!(issue(payload.clone()).comments, 0);
        upsert_issue(&conn, &plan, &issue(payload)).unwrap();
        let (task_id, _, _, _) = task_row(&conn, 80);
        assert_eq!(comment_sync_meta(&conn, task_id), (0, None));
    }
}
