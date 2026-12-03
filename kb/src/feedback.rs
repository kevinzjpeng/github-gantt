use crate::developer_matching::SuggestionView;
use crate::issue_intelligence::AnalysisView;
use crate::tasks::{
    build_project_access, classification_fingerprint, get_task, log_activity,
    validate_assignee_is_project_member, validate_github_assignee_binding,
    validate_github_assignee_team, ProjectAction, TaskPriority, TaskStatus,
};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;

const VISIBLE_EVENT: &str = "(?1 = 1 OR EXISTS(
    SELECT 1 FROM project_members pm WHERE pm.project_id=(SELECT project_id FROM tasks WHERE id=f.task_id) AND pm.user_id=?2))";

#[derive(Debug, Clone)]
pub struct TriageReview {
    pub id: i64,
    pub task_id: i64,
    pub project_name: String,
    pub title: String,
    pub current_status: String,
    pub current_priority: String,
    pub suggested_status: String,
    pub suggested_priority: String,
    pub reason: String,
    pub fingerprint: String,
    pub stale: bool,
    pub can_edit: bool,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct FeedbackEvent {
    pub id: i64,
    pub source_type: String,
    pub task_id: i64,
    pub task_title: String,
    pub suggested_priority: Option<String>,
    pub suggested_assignee: String,
    pub decision: String,
    pub decided_by_name: String,
    pub final_priority: Option<String>,
    pub final_assignee: String,
    pub outcome: String,
    pub decided_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Metrics {
    pub reviewed: i64,
    pub accepted: i64,
    pub rejected: i64,
    pub modified: i64,
    pub done: i64,
    pub cancelled: i64,
    pub open: i64,
    pub adoption_percent: String,
    pub accuracy_percent: String,
    pub success_percent: String,
}

#[derive(Debug, Clone)]
pub struct WeekMetrics {
    pub week_start: String,
    pub metrics: Metrics,
}

#[derive(Debug, Clone)]
pub struct WorkloadRow {
    pub user_id: i64,
    pub display_name: String,
    pub open_tasks: i64,
    pub weighted_load: i64,
}

#[derive(Debug, Clone)]
pub struct WorkloadBalance {
    pub rows: Vec<WorkloadRow>,
    pub spread: i64,
    pub coefficient_percent: String,
}

#[derive(Debug, Clone)]
pub struct CalibrationView {
    pub current: Metrics,
    pub weeks: Vec<WeekMetrics>,
    pub events: Vec<FeedbackEvent>,
    pub pending: Vec<TriageReview>,
    pub workload: WorkloadBalance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Accepted,
    Rejected,
    Modified,
}

impl Decision {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "accepted" => Ok(Self::Accepted),
            "rejected" => Ok(Self::Rejected),
            "modified" => Ok(Self::Modified),
            _ => Err("无效的反馈决定".to_string()),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Modified => "modified",
        }
    }
}

fn visible_task(
    conn: &Connection,
    task_id: i64,
    user_id: i64,
    is_admin: bool,
) -> Result<bool, String> {
    let visible: i64 = conn
        .query_row(
            "SELECT ?1 OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.project_id=t.project_id AND pm.user_id=?2)
             FROM tasks t WHERE t.id=?3",
            params![is_admin, user_id, task_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "读取任务权限失败".to_string())?
        .unwrap_or(0);
    Ok(visible != 0)
}

fn editable_task(
    conn: &Connection,
    task_id: i64,
    user_id: i64,
    is_admin: bool,
) -> Result<bool, String> {
    let Some(task) = get_task(conn, task_id)? else {
        return Ok(false);
    };
    let access = build_project_access(conn, user_id, task.project_id, is_admin)?;
    Ok(access.can(ProjectAction::EditTask))
}

fn actor_name(conn: &Connection, user_id: i64) -> Result<String, String> {
    conn.query_row(
        "SELECT display_name FROM users WHERE id=?1",
        [user_id],
        |row| row.get(0),
    )
    .map_err(|_| "读取用户失败".to_string())
}

fn transaction<T>(
    conn: &Connection,
    operation: impl FnOnce(&Connection) -> Result<T, String>,
) -> Result<T, String> {
    conn.execute_batch("SAVEPOINT feedback_service")
        .map_err(|_| "开始反馈事务失败".to_string())?;
    match operation(conn) {
        Ok(value) => conn
            .execute_batch("RELEASE SAVEPOINT feedback_service")
            .map(|_| value)
            .map_err(|_| "提交反馈事务失败".to_string()),
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK TO SAVEPOINT feedback_service");
            let _ = conn.execute_batch("RELEASE SAVEPOINT feedback_service");
            Err(error)
        }
    }
}

pub fn sync_task_outcome(conn: &Connection, task_id: i64) -> Result<(), String> {
    let Some(task) = get_task(conn, task_id)? else {
        return Ok(());
    };
    let outcome = match task.status {
        TaskStatus::Done => "done",
        TaskStatus::Cancelled => "cancelled",
        TaskStatus::Todo | TaskStatus::InProgress | TaskStatus::InReview => "open",
    };
    conn.execute(
        "UPDATE ai_feedback_events
         SET outcome=?1,completed_at=?2,outcome_updated_at=CURRENT_TIMESTAMP
         WHERE task_id=?3 AND (outcome<>?1 OR completed_at IS NOT ?2)",
        params![outcome, task.completed_at, task_id],
    )
    .map_err(|_| "回写 AI 反馈结果失败".to_string())?;
    Ok(())
}

pub fn pending_triage(
    conn: &Connection,
    user_id: i64,
    is_admin: bool,
    limit: usize,
) -> Result<Vec<TriageReview>, String> {
    let sql = format!(
        "SELECT s.id,s.task_id,p.name,t.title,t.status,t.priority,s.suggested_status,
                s.suggested_priority,s.reason,s.fingerprint,s.created_at
         FROM ai_triage_suggestions s
         JOIN tasks t ON t.id=s.task_id
         JOIN projects p ON p.id=t.project_id
         WHERE s.state='pending'
           AND (?1=1 OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.project_id=t.project_id AND pm.user_id=?2))
           AND NOT EXISTS(SELECT 1 FROM ai_feedback_events f WHERE f.source_type='triage' AND f.source_id=s.id)
         ORDER BY CASE s.suggested_priority WHEN 'urgent' THEN 1 WHEN 'high' THEN 2 WHEN 'medium' THEN 3 ELSE 4 END,s.id DESC
         LIMIT ?3"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|_| "读取分类审核队列失败".to_string())?;
    let rows = statement
        .query_map(params![is_admin, user_id, limit as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
            ))
        })
        .map_err(|_| "读取分类审核队列失败".to_string())?;
    let mut reviews = Vec::new();
    for row in rows {
        let (
            id,
            task_id,
            project_name,
            title,
            current_status,
            current_priority,
            suggested_status,
            suggested_priority,
            reason,
            fingerprint,
            created_at,
        ) = row.map_err(|_| "读取分类审核队列失败".to_string())?;
        let current = get_task(conn, task_id)?.ok_or("任务不存在")?;
        let stale = classification_fingerprint(&current) != fingerprint;
        reviews.push(TriageReview {
            id,
            task_id,
            project_name,
            title,
            current_status,
            current_priority,
            suggested_status,
            suggested_priority,
            reason,
            fingerprint,
            stale,
            can_edit: editable_task(conn, task_id, user_id, is_admin)?,
            created_at,
        });
    }
    Ok(reviews)
}

pub fn decide_triage(
    conn: &Connection,
    suggestion_id: i64,
    decision: Decision,
    final_status: Option<&str>,
    final_priority: Option<&str>,
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    transaction(conn, |conn| {
        let suggestion = conn
            .query_row(
                "SELECT s.task_id,s.suggested_status,s.suggested_priority,s.reason,s.fingerprint
             FROM ai_triage_suggestions s WHERE s.id=?1 AND s.state='pending'",
                [suggestion_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| "读取分类建议失败".to_string())?
            .ok_or("分类建议不存在或已处理")?;
        let (task_id, suggested_status, suggested_priority, reason, fingerprint) = suggestion;
        if !visible_task(conn, task_id, user_id, is_admin)?
            || !editable_task(conn, task_id, user_id, is_admin)?
        {
            return Err("无权限审核此分类建议".to_string());
        }
        let task = get_task(conn, task_id)?.ok_or("任务不存在")?;
        if classification_fingerprint(&task) != fingerprint && decision != Decision::Rejected {
            return Err("任务内容已在生成建议后发生变化，请重新生成".to_string());
        }
        let status = match decision {
            Decision::Accepted => suggested_status.as_str(),
            Decision::Modified => final_status.ok_or("修改分类必须选择状态")?,
            Decision::Rejected => task.status.as_str(),
        };
        let priority = match decision {
            Decision::Accepted => suggested_priority.as_str(),
            Decision::Modified => final_priority.ok_or("修改分类必须选择优先级")?,
            Decision::Rejected => task.priority.as_str(),
        };
        let status = TaskStatus::parse(status)?;
        let priority = TaskPriority::parse(priority)?;
        let completed_at = if status == TaskStatus::Done {
            task.completed_at
                .or_else(|| Some(Utc::now().format("%Y-%m-%d").to_string()))
        } else {
            None
        };
        let name = actor_name(conn, user_id)?;
        if decision != Decision::Rejected {
            conn.execute(
                "UPDATE tasks SET status=?1,priority=?2,completed_at=?3,updated_at=CURRENT_TIMESTAMP WHERE id=?4",
                params![status.as_str(),priority.as_str(),completed_at,task_id],
            ).map_err(|_| "应用分类建议失败".to_string())?;
        }
        let state = if decision == Decision::Rejected {
            "rejected"
        } else {
            "applied"
        };
        conn.execute("UPDATE ai_triage_suggestions SET state=?1,decided_by_id=?2,decided_by_name=?3,decided_at=CURRENT_TIMESTAMP WHERE id=?4",params![state,user_id,actor_name(conn,user_id)?,suggestion_id])
            .map_err(|_| "更新分类建议失败".to_string())?;
        insert_event(
            conn,
            "triage",
            suggestion_id,
            task_id,
            Some(&suggested_priority),
            None,
            decision,
            user_id,
            &name,
            Some(priority.as_str()),
            task.assignee_id,
        )?;
        sync_task_outcome(conn, task_id)?;
        log_activity(
            conn,
            task_id,
            user_id,
            &name,
            "ai_feedback",
            json!({"source":"triage","source_id":suggestion_id,"decision":decision.as_str(),"reason":reason}),
        )?;
        Ok(())
    })
}

pub fn decide_issue(
    conn: &Connection,
    analysis_id: i64,
    decision: Decision,
    final_priority: Option<&str>,
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    transaction(conn, |conn| {
        let suggestion = conn
            .query_row(
                "SELECT a.task_id,a.suggested_priority,a.state,t.priority
             FROM ai_issue_analyses a JOIN tasks t ON t.id=a.task_id WHERE a.id=?1",
                [analysis_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| "读取 Issue 建议失败".to_string())?
            .ok_or("Issue 建议不存在")?;
        let (task_id, suggested_priority, state, current_priority) = suggestion;
        if !visible_task(conn, task_id, user_id, is_admin)? {
            return Err("无权限审核此 Issue 建议".to_string());
        }
        if decision != Decision::Rejected && !editable_task(conn, task_id, user_id, is_admin)? {
            return Err("无权限修改此任务".to_string());
        }
        if state != "pending" {
            return Err("Issue 建议已处理".to_string());
        }
        let task = get_task(conn, task_id)?.ok_or("任务不存在")?;
        if decision != Decision::Rejected
            && !crate::issue_intelligence::analysis_is_current(
                conn,
                analysis_id,
                user_id,
                is_admin,
            )?
        {
            return Err("Issue 证据已变化，只能忽略旧建议".to_string());
        }
        let priority = match decision {
            Decision::Accepted => suggested_priority.as_str(),
            Decision::Modified => final_priority.ok_or("修改建议必须选择优先级")?,
            Decision::Rejected => current_priority.as_str(),
        };
        let priority = TaskPriority::parse(priority)?;
        if decision != Decision::Rejected {
            conn.execute(
                "UPDATE tasks SET priority=?1,updated_at=CURRENT_TIMESTAMP WHERE id=?2",
                params![priority.as_str(), task_id],
            )
            .map_err(|_| "应用 Issue 优先级失败".to_string())?;
        }
        conn.execute(
            "UPDATE ai_issue_analyses SET state=?1 WHERE id=?2",
            params![
                if decision == Decision::Rejected {
                    "dismissed"
                } else {
                    "reviewed"
                },
                analysis_id
            ],
        )
        .map_err(|_| "更新 Issue 建议失败".to_string())?;
        let name = actor_name(conn, user_id)?;
        insert_event(
            conn,
            "issue",
            analysis_id,
            task_id,
            Some(&suggested_priority),
            None,
            decision,
            user_id,
            &name,
            Some(priority.as_str()),
            task.assignee_id,
        )?;
        sync_task_outcome(conn, task_id)?;
        log_activity(
            conn,
            task_id,
            user_id,
            &name,
            "ai_feedback",
            json!({"source":"issue","source_id":analysis_id,"decision":decision.as_str()}),
        )?;
        Ok(())
    })
}

/// Edit an existing issue analysis (action / suggested priority / reason). If
/// the analysis was already adopted, the task priority and feedback event are
/// kept in sync with the new suggestion.
pub fn update_issue_analysis(
    conn: &Connection,
    analysis_id: i64,
    action: &str,
    suggested_priority: &str,
    reason: &str,
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    transaction(conn, |conn| {
        let row = conn
            .query_row(
                "SELECT a.task_id, a.state, a.action, a.suggested_priority, a.reason, t.priority
                 FROM ai_issue_analyses a JOIN tasks t ON t.id = a.task_id
                 WHERE a.id = ?1",
                [analysis_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| "读取 Issue 建议失败".to_string())?
            .ok_or("Issue 建议不存在".to_string())?;
        let (task_id, state, old_action, old_priority, old_reason, _current_priority) = row;
        if !visible_task(conn, task_id, user_id, is_admin)? {
            return Err("无权限修改此 Issue 建议".to_string());
        }
        if !editable_task(conn, task_id, user_id, is_admin)? {
            return Err("无权限修改此任务".to_string());
        }
        let action = action.trim();
        let reason = reason.trim();
        if action.is_empty() {
            return Err("动作不能为空".to_string());
        }
        let priority = TaskPriority::parse(suggested_priority)?;
        conn.execute(
            "UPDATE ai_issue_analyses SET action=?1, suggested_priority=?2, reason=?3 WHERE id=?4",
            params![action, priority.as_str(), reason, analysis_id],
        )
        .map_err(|_| "更新 Issue 建议失败".to_string())?;
        if state == "reviewed" {
            conn.execute(
                "UPDATE tasks SET priority=?1, updated_at=CURRENT_TIMESTAMP WHERE id=?2",
                params![priority.as_str(), task_id],
            )
            .map_err(|_| "更新任务优先级失败".to_string())?;
            conn.execute(
                "UPDATE ai_feedback_events SET final_priority=?1 WHERE source_type='issue' AND source_id=?2",
                params![priority.as_str(), analysis_id],
            )
            .map_err(|_| "更新反馈记录失败".to_string())?;
        }
        let name = actor_name(conn, user_id)?;
        log_activity(
            conn,
            task_id,
            user_id,
            &name,
            "analysis_update",
            json!({
                "analysis_id": analysis_id,
                "old_action": old_action,
                "old_priority": old_priority,
                "new_action": action,
                "new_priority": priority.as_str(),
                "old_reason": old_reason,
                "new_reason": reason,
            }),
        )?;
        Ok(())
    })
}

/// Remove an issue analysis and its feedback event. The task priority is left
/// untouched so the user can adjust it manually if needed.
pub fn delete_issue_analysis(
    conn: &Connection,
    analysis_id: i64,
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    transaction(conn, |conn| {
        let row = conn
            .query_row(
                "SELECT a.task_id, a.action, a.suggested_priority
                 FROM ai_issue_analyses a WHERE a.id = ?1",
                [analysis_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|_| "读取 Issue 建议失败".to_string())?
            .ok_or("Issue 建议不存在".to_string())?;
        let (task_id, action, priority) = row;
        if !visible_task(conn, task_id, user_id, is_admin)? {
            return Err("无权限删除此 Issue 建议".to_string());
        }
        if !editable_task(conn, task_id, user_id, is_admin)? {
            return Err("无权限修改此任务".to_string());
        }
        conn.execute(
            "DELETE FROM ai_feedback_events WHERE source_type='issue' AND source_id=?1",
            [analysis_id],
        )
        .map_err(|_| "删除反馈记录失败".to_string())?;
        conn.execute(
            "DELETE FROM ai_issue_analyses WHERE id=?1",
            [analysis_id],
        )
        .map_err(|_| "删除 Issue 建议失败".to_string())?;
        let name = actor_name(conn, user_id)?;
        log_activity(
            conn,
            task_id,
            user_id,
            &name,
            "analysis_delete",
            json!({
                "analysis_id": analysis_id,
                "action": action,
                "priority": priority,
            }),
        )?;
        Ok(())
    })
}

pub fn decide_assignment(
    conn: &Connection,
    analysis_id: i64,
    candidate_id: Option<i64>,
    decision: Decision,
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    transaction(conn, |conn| {
        let suggestion = conn.query_row(
            "SELECT a.task_id,t.project_id,t.assignee_id,t.github_issue_url
             FROM ai_issue_analyses a JOIN tasks t ON t.id=a.task_id WHERE a.id=?1",
            [analysis_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        ).optional().map_err(|_| "读取派单建议失败".to_string())?.ok_or("派单建议不存在")?;
        let (task_id, project_id, current_assignee, github_url) = suggestion;
        let access = build_project_access(conn, user_id, project_id, is_admin)?;
        if !access.can(ProjectAction::AssignTask) || !access.is_member() && !is_admin {
            return Err("无权限采纳派单建议".to_string());
        }
        let selected = match decision {
            Decision::Accepted | Decision::Modified => Some(candidate_id.ok_or("请选择开发人员")?),
            Decision::Rejected => current_assignee,
        };
        let suggested_assignee = if decision == Decision::Rejected {
            None
        } else {
            conn.query_row(
                "SELECT user_id FROM assignment_suggestions WHERE analysis_id=?1 AND user_id=?2",
                params![analysis_id, candidate_id.ok_or("请选择开发人员")?],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| "读取候选开发人员失败".to_string())?
        };
        if decision != Decision::Rejected {
            validate_assignee_is_project_member(conn, project_id, selected)?;
            validate_github_assignee_binding(
                conn,
                github_url.as_deref(),
                current_assignee,
                selected,
            )?;
            validate_github_assignee_team(
                conn,
                project_id,
                github_url.as_deref(),
                current_assignee,
                selected,
            )?;
            conn.execute(
                "UPDATE tasks SET assignee_id=?1,updated_at=CURRENT_TIMESTAMP WHERE id=?2",
                params![selected, task_id],
            )
            .map_err(|_| "应用派单建议失败".to_string())?;
        }
        let name = actor_name(conn, user_id)?;
        insert_event(
            conn,
            "assignment",
            analysis_id,
            task_id,
            None,
            suggested_assignee,
            decision,
            user_id,
            &name,
            None,
            selected,
        )?;
        sync_task_outcome(conn, task_id)?;
        log_activity(
            conn,
            task_id,
            user_id,
            &name,
            "ai_feedback",
            json!({"source":"assignment","source_id":analysis_id,"decision":decision.as_str(),"assignee_id":selected}),
        )?;
        Ok(())
    })
}

fn insert_event(
    conn: &Connection,
    source_type: &str,
    source_id: i64,
    task_id: i64,
    suggested_priority: Option<&str>,
    suggested_assignee: Option<i64>,
    decision: Decision,
    user_id: i64,
    actor: &str,
    final_priority: Option<&str>,
    final_assignee: Option<i64>,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO ai_feedback_events
         (source_type,source_id,task_id,suggested_priority,suggested_assignee_id,decision,
          decided_by_id,decided_by_name,final_priority,final_assignee_id)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            source_type,
            source_id,
            task_id,
            suggested_priority,
            suggested_assignee,
            decision.as_str(),
            user_id,
            actor,
            final_priority,
            final_assignee
        ],
    )
    .map_err(|error| {
        if error.to_string().contains("UNIQUE") {
            "此建议已记录人工决定".to_string()
        } else {
            format!("保存反馈事件失败: {}", error)
        }
    })?;
    Ok(())
}

pub fn decorate_issues(
    conn: &Connection,
    views: &mut [AnalysisView],
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    for view in views {
        view.can_apply = editable_task(conn, view.task_id, user_id, is_admin)?;
        view.stale =
            !crate::issue_intelligence::analysis_is_current(conn, view.id, user_id, is_admin)
                .unwrap_or(false);
        view.can_apply &= !view.stale;
        view.current_priority = get_task(conn, view.task_id)?
            .map(|task| task.priority.as_str().to_string())
            .unwrap_or_default();
        view.decision = conn.query_row("SELECT decision FROM ai_feedback_events WHERE source_type='issue' AND source_id=?1",[view.id],|row| row.get(0)).optional().map_err(|_| "读取 Issue 反馈失败".to_string())?;
    }
    Ok(())
}

pub fn decorate_assignments(
    conn: &Connection,
    views: &mut [SuggestionView],
    user_id: i64,
    is_admin: bool,
) -> Result<(), String> {
    for view in views {
        let access = build_project_access(
            conn,
            user_id,
            project_for_task(conn, view.task_id)?,
            is_admin,
        )?;
        view.can_decide = access.can(ProjectAction::AssignTask);
        view.decision = conn.query_row("SELECT decision FROM ai_feedback_events WHERE source_type='assignment' AND source_id=?1",[view.analysis_id],|row| row.get(0)).optional().map_err(|_| "读取派单反馈失败".to_string())?;
    }
    Ok(())
}

fn project_for_task(conn: &Connection, task_id: i64) -> Result<i64, String> {
    conn.query_row(
        "SELECT project_id FROM tasks WHERE id=?1",
        [task_id],
        |row| row.get(0),
    )
    .map_err(|_| "读取任务失败".to_string())
}

fn metrics_from_counts(
    reviewed: i64,
    accepted: i64,
    rejected: i64,
    modified: i64,
    done: i64,
    cancelled: i64,
    open: i64,
) -> Metrics {
    let percent = |numerator: i64, denominator: i64| {
        if denominator == 0 {
            "—".to_string()
        } else {
            format!("{:.1}%", numerator as f64 * 100.0 / denominator as f64)
        }
    };
    Metrics {
        reviewed,
        accepted,
        rejected,
        modified,
        done,
        cancelled,
        open,
        adoption_percent: percent(accepted, reviewed),
        accuracy_percent: percent(accepted, accepted + modified),
        success_percent: percent(done, done + cancelled),
    }
}

fn calibration_cutoffs(today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let week_start = today - Duration::days(today.weekday().num_days_from_monday() as i64);
    (
        week_start - Duration::days(7),
        week_start - Duration::days(49),
    )
}

pub fn calibration(
    conn: &Connection,
    user_id: i64,
    is_admin: bool,
) -> Result<CalibrationView, String> {
    let (current_cutoff, history_cutoff) = calibration_cutoffs(Utc::now().date_naive());
    let mut statement = conn.prepare(&format!(
        "SELECT COUNT(*),COALESCE(SUM(decision='accepted'),0),COALESCE(SUM(decision='rejected'),0),COALESCE(SUM(decision='modified'),0),
                COALESCE(SUM(outcome='done' AND decision='accepted'),0),COALESCE(SUM(outcome='cancelled' AND decision='accepted'),0),COALESCE(SUM(outcome='open' AND decision='accepted'),0)
         FROM ai_feedback_events f
         WHERE date(decided_at)>=?3 AND {}",VISIBLE_EVENT))
        .map_err(|_| "读取校准指标失败".to_string())?;
    let values: (i64, i64, i64, i64, i64, i64, i64) = statement
        .query_row(
            params![is_admin, user_id, current_cutoff.to_string()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .map_err(|_| "读取校准指标失败".to_string())?;
    let current = metrics_from_counts(
        values.0, values.1, values.2, values.3, values.4, values.5, values.6,
    );
    let mut statement = conn
        .prepare(&format!(
            "SELECT date(decided_at,'weekday 1',CASE strftime('%w',decided_at) WHEN '0' THEN '-7 days' ELSE '+0 days' END) AS week_start,COUNT(*),
                SUM(decision='accepted'),SUM(decision='rejected'),SUM(decision='modified'),
                SUM(outcome='done' AND decision='accepted'),SUM(outcome='cancelled' AND decision='accepted'),SUM(outcome='open' AND decision='accepted')
         FROM ai_feedback_events f
         WHERE date(decided_at)>=?3 AND {}
         GROUP BY week_start ORDER BY week_start DESC",
            VISIBLE_EVENT
        ))
        .map_err(|_| "读取校准历史失败".to_string())?;
    let rows = statement
        .query_map(
            params![is_admin, user_id, history_cutoff.to_string()],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            },
        )
        .map_err(|_| "读取校准历史失败".to_string())?;
    let mut weeks = Vec::new();
    for row in rows {
        let (week_start, reviewed, accepted, rejected, modified, done, cancelled, open) =
            row.map_err(|_| "读取校准历史失败".to_string())?;
        weeks.push(WeekMetrics {
            week_start: week_start.unwrap_or_default(),
            metrics: metrics_from_counts(
                reviewed, accepted, rejected, modified, done, cancelled, open,
            ),
        });
    }
    Ok(CalibrationView {
        current,
        weeks,
        events: recent_events(conn, user_id, is_admin, 30)?,
        pending: pending_triage(conn, user_id, is_admin, 50)?,
        workload: workload_balance(conn, user_id, is_admin)?,
    })
}

fn recent_events(
    conn: &Connection,
    user_id: i64,
    is_admin: bool,
    limit: usize,
) -> Result<Vec<FeedbackEvent>, String> {
    let sql = format!(
        "SELECT f.id,f.source_type,f.task_id,t.title,f.suggested_priority,
        COALESCE(su.display_name,'—'),f.decision,f.decided_by_name,f.final_priority,
        COALESCE(fu.display_name,'—'),f.outcome,f.decided_at,f.completed_at
        FROM ai_feedback_events f JOIN tasks t ON t.id=f.task_id
        LEFT JOIN users su ON su.id=f.suggested_assignee_id
        LEFT JOIN users fu ON fu.id=f.final_assignee_id
        WHERE {} ORDER BY f.decided_at DESC,f.id DESC LIMIT ?3",
        VISIBLE_EVENT
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|_| "读取反馈流水失败".to_string())?;
    let rows = statement
        .query_map(params![is_admin, user_id, limit as i64], |row| {
            Ok(FeedbackEvent {
                id: row.get(0)?,
                source_type: row.get(1)?,
                task_id: row.get(2)?,
                task_title: row.get(3)?,
                suggested_priority: row.get(4)?,
                suggested_assignee: row.get(5)?,
                decision: row.get(6)?,
                decided_by_name: row.get(7)?,
                final_priority: row.get(8)?,
                final_assignee: row.get(9)?,
                outcome: row.get(10)?,
                decided_at: row.get(11)?,
                completed_at: row.get(12)?,
            })
        })
        .map_err(|_| "读取反馈流水失败".to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|_| "读取反馈流水失败".to_string())
}

fn workload_balance(
    conn: &Connection,
    user_id: i64,
    is_admin: bool,
) -> Result<WorkloadBalance, String> {
    let sql="SELECT u.id,u.display_name,
        COUNT(CASE WHEN t.status NOT IN ('done','cancelled') THEN 1 END) AS open_tasks,
        COALESCE(SUM(CASE WHEN t.status NOT IN ('done','cancelled') THEN
          CASE t.priority WHEN 'urgent' THEN 5 WHEN 'high' THEN 3 WHEN 'medium' THEN 2 ELSE 1 END ELSE 0 END),0) AS weighted_load
        FROM users u
        LEFT JOIN tasks t ON t.assignee_id=u.id AND (?1=1 OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.project_id=t.project_id AND pm.user_id=?2))
        WHERE ?1=1 OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.user_id=u.id AND pm.project_id IN
          (SELECT p.id FROM projects p WHERE ?1=1 OR EXISTS(SELECT 1 FROM project_members m WHERE m.project_id=p.id AND m.user_id=?2)))
        GROUP BY u.id,u.display_name ORDER BY weighted_load DESC,u.display_name";
    let mut statement = conn
        .prepare(sql)
        .map_err(|_| "读取负载均衡失败".to_string())?;
    let rows = statement
        .query_map(params![is_admin, user_id], |row| {
            Ok(WorkloadRow {
                user_id: row.get(0)?,
                display_name: row.get(1)?,
                open_tasks: row.get(2)?,
                weighted_load: row.get(3)?,
            })
        })
        .map_err(|_| "读取负载均衡失败".to_string())?;
    let rows: Vec<WorkloadRow> = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "读取负载均衡失败".to_string())?;
    let spread = rows.iter().map(|row| row.weighted_load).max().unwrap_or(0)
        - rows.iter().map(|row| row.weighted_load).min().unwrap_or(0);
    let mean = if rows.is_empty() {
        0.0
    } else {
        rows.iter().map(|row| row.weighted_load as f64).sum::<f64>() / rows.len() as f64
    };
    let variance = if rows.is_empty() || mean == 0.0 {
        0.0
    } else {
        rows.iter()
            .map(|row| (row.weighted_load as f64 - mean).powi(2))
            .sum::<f64>()
            / rows.len() as f64
    };
    Ok(WorkloadBalance {
        rows,
        spread,
        coefficient_percent: if mean == 0.0 {
            "—".to_string()
        } else {
            format!("{:.1}%", variance.sqrt() / mean * 100.0)
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn fixture() -> (Connection, i64, i64, i64) {
        let mut conn = Connection::open_in_memory().unwrap();
        db::initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO users (username,password_hash,display_name,role) VALUES ('owner','x','Owner','user')",[]).unwrap();
        let owner = conn.last_insert_rowid();
        conn.execute("INSERT INTO projects (name) VALUES ('feedback')", [])
            .unwrap();
        let project = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO project_members (project_id,user_id,role) VALUES (?1,?2,'owner')",
            params![project, owner],
        )
        .unwrap();
        conn.execute("INSERT INTO tasks (project_id,title,status,priority) VALUES (?1,'task','todo','medium')",[project]).unwrap();
        let task = conn.last_insert_rowid();
        (conn, owner, project, task)
    }

    fn triage(conn: &Connection, task: i64) -> i64 {
        conn.execute(
            "INSERT INTO ai_triage_runs (trigger_kind,status) VALUES ('manual','ok')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO ai_triage_suggestions (run_id,task_id,suggested_status,suggested_priority,reason,fingerprint,state) VALUES (?1,?2,'in_progress','high','evidence',?3,'pending')",params![conn.last_insert_rowid(),task,classification_fingerprint(&get_task(conn,task).unwrap().unwrap())]).unwrap();
        conn.last_insert_rowid()
    }

    fn issue_analysis(conn: &Connection, project: i64, task: i64) -> i64 {
        conn.execute(
            "INSERT INTO github_connectors (name,base_url,token) VALUES ('test','https://api.github.com','')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO github_repos (connector_id,project_id,full_name) VALUES (?1,?2,'org/repo')",
            params![conn.last_insert_rowid(), project],
        )
        .unwrap();
        conn.execute(
            "UPDATE tasks SET source='github',github_repo_id=?1,github_issue_number=1,github_issue_url='https://github.com/org/repo/issues/1' WHERE id=?2",
            params![conn.last_insert_rowid(), task],
        )
        .unwrap();
        let owner = conn
            .query_row(
                "SELECT user_id FROM project_members WHERE project_id=?1 AND role='owner'",
                [project],
                |row| row.get(0),
            )
            .unwrap();
        let issue = crate::issue_intelligence::visible_issues(conn, owner, false, 10)
            .unwrap()
            .remove(0);
        let fingerprint = crate::issue_intelligence::analysis_fingerprint(&issue, 90, "heuristic");
        conn.execute("INSERT INTO ai_analysis_reports (status) VALUES ('ok')", [])
            .unwrap();
        conn.execute("INSERT INTO ai_issue_analyses (report_id,task_id,action,suggested_priority,fingerprint) VALUES (?1,?2,'fix_now','urgent',?3)",params![conn.last_insert_rowid(),task,fingerprint]).unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn triage_decision_records_outcome_and_is_idempotent() {
        let (conn, owner, _, task) = fixture();
        let id = triage(&conn, task);
        decide_triage(&conn, id, Decision::Accepted, None, None, owner, false).unwrap();
        let updated = get_task(&conn, task).unwrap().unwrap();
        assert_eq!(updated.status, TaskStatus::InProgress);
        assert_eq!(updated.priority, TaskPriority::High);
        let event=conn.query_row("SELECT decision,outcome,suggested_priority,final_priority FROM ai_feedback_events WHERE source_type='triage'",[],|row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?))).unwrap();
        assert_eq!(
            event,
            (
                "accepted".into(),
                "open".into(),
                "high".into(),
                "high".into()
            )
        );
        assert!(decide_triage(&conn, id, Decision::Accepted, None, None, owner, false).is_err());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM ai_feedback_events", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn outcome_follows_reopen_and_completion() {
        let (conn, owner, _, task) = fixture();
        let id = triage(&conn, task);
        decide_triage(&conn, id, Decision::Accepted, None, None, owner, false).unwrap();
        conn.execute(
            "UPDATE tasks SET status='done',completed_at=date('now') WHERE id=?1",
            [task],
        )
        .unwrap();
        sync_task_outcome(&conn, task).unwrap();
        let outcome: (String, Option<String>) = conn
            .query_row(
                "SELECT outcome,completed_at FROM ai_feedback_events",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(outcome.0, "done");
        assert!(outcome.1.is_some());
        conn.execute(
            "UPDATE tasks SET status='todo',completed_at=NULL WHERE id=?1",
            [task],
        )
        .unwrap();
        sync_task_outcome(&conn, task).unwrap();
        let outcome: (String, Option<String>) = conn
            .query_row(
                "SELECT outcome,completed_at FROM ai_feedback_events",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(outcome, ("open".into(), None));
    }

    #[test]
    fn assignment_requires_owner_and_valid_candidate() {
        let (conn, owner, project, task) = fixture();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name) VALUES ('dev','x','Dev')",
            [],
        )
        .unwrap();
        let dev = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO project_members (project_id,user_id,role) VALUES (?1,?2,'member')",
            params![project, dev],
        )
        .unwrap();
        conn.execute("INSERT INTO ai_analysis_reports (status) VALUES ('ok')", [])
            .unwrap();
        let report = conn.last_insert_rowid();
        conn.execute("INSERT INTO ai_issue_analyses (report_id,task_id,action,suggested_priority,fingerprint) VALUES (?1,?2,'fix_now','high','x')",params![report,task]).unwrap();
        let analysis = conn.last_insert_rowid();
        conn.execute("INSERT INTO assignment_suggestions (analysis_id,task_id,user_id,rank) VALUES (?1,?2,?3,1)",params![analysis,task,dev]).unwrap();
        decide_assignment(&conn, analysis, Some(dev), Decision::Accepted, owner, false).unwrap();
        assert_eq!(
            get_task(&conn, task).unwrap().unwrap().assignee_id,
            Some(dev)
        );
        assert!(
            decide_assignment(&conn, analysis, Some(dev), Decision::Accepted, dev, false).is_err()
        );
        let metrics = calibration(&conn, owner, false).unwrap();
        assert_eq!(metrics.current.accepted, 1);
        assert_eq!(metrics.current.adoption_percent, "100.0%");
    }

    #[test]
    fn calibration_is_scoped_to_project_members() {
        let (conn, owner, _, task) = fixture();
        let id = triage(&conn, task);
        decide_triage(&conn, id, Decision::Accepted, None, None, owner, false).unwrap();
        conn.execute("INSERT INTO users (username,password_hash,display_name) VALUES ('outsider','x','Outsider')",[]).unwrap();
        let outsider = conn.last_insert_rowid();
        assert_eq!(
            calibration(&conn, outsider, false)
                .unwrap()
                .current
                .reviewed,
            0
        );
        assert!(pending_triage(&conn, outsider, false, 10)
            .unwrap()
            .is_empty());
        assert_eq!(
            calibration(&conn, owner, false).unwrap().current.reviewed,
            1
        );
    }

    #[test]
    fn issue_feedback_applies_priority_and_feeds_completion_metrics() {
        let (conn, owner, project, task) = fixture();
        let analysis = issue_analysis(&conn, project, task);
        decide_issue(&conn, analysis, Decision::Accepted, None, owner, false).unwrap();
        assert_eq!(
            get_task(&conn, task).unwrap().unwrap().priority,
            TaskPriority::Urgent
        );
        conn.execute(
            "UPDATE tasks SET status='done',completed_at=date('now') WHERE id=?1",
            [task],
        )
        .unwrap();
        sync_task_outcome(&conn, task).unwrap();
        let metrics = calibration(&conn, owner, false).unwrap().current;
        assert_eq!(metrics.accepted, 1);
        assert_eq!(metrics.done, 1);
        assert_eq!(metrics.success_percent, "100.0%");
        assert_eq!(metrics.accuracy_percent, "100.0%");
    }

    #[test]
    fn assignment_feedback_captures_an_already_completed_task() {
        let (conn, owner, project, task) = fixture();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name) VALUES ('dev','x','Dev')",
            [],
        )
        .unwrap();
        let dev = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO project_members (project_id,user_id,role) VALUES (?1,?2,'member')",
            params![project, dev],
        )
        .unwrap();
        conn.execute("INSERT INTO ai_analysis_reports (status) VALUES ('ok')", [])
            .unwrap();
        conn.execute("INSERT INTO ai_issue_analyses (report_id,task_id,action,suggested_priority,fingerprint) VALUES (?1,?2,'fix_now','high','x')",params![conn.last_insert_rowid(),task]).unwrap();
        let analysis = conn.last_insert_rowid();
        conn.execute("INSERT INTO assignment_suggestions (analysis_id,task_id,user_id,rank) VALUES (?1,?2,?3,1)",params![analysis,task,dev]).unwrap();
        conn.execute(
            "UPDATE tasks SET status='done',completed_at=date('now') WHERE id=?1",
            [task],
        )
        .unwrap();
        decide_assignment(&conn, analysis, Some(dev), Decision::Accepted, owner, false).unwrap();
        let outcome: String = conn
            .query_row(
                "SELECT outcome FROM ai_feedback_events WHERE source_type='assignment'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(outcome, "done");
    }

    #[test]
    fn stale_issue_can_only_be_rejected_without_overwriting_new_priority() {
        let (conn, owner, project, task) = fixture();
        let analysis = issue_analysis(&conn, project, task);
        conn.execute("UPDATE tasks SET priority='low' WHERE id=?1", [task])
            .unwrap();
        assert!(decide_issue(&conn, analysis, Decision::Accepted, None, owner, false).is_err());
        assert_eq!(
            get_task(&conn, task).unwrap().unwrap().priority,
            TaskPriority::Low
        );
        decide_issue(&conn, analysis, Decision::Rejected, None, owner, false).unwrap();
        assert_eq!(
            get_task(&conn, task).unwrap().unwrap().priority,
            TaskPriority::Low
        );
    }

    #[test]
    fn completed_issue_does_not_hide_stale_warnings_for_other_candidates() {
        let (conn, owner, project, task) = fixture();
        let pending = issue_analysis(&conn, project, task);
        conn.execute("UPDATE tasks SET priority='low' WHERE id=?1", [task])
            .unwrap();
        let report: i64 = conn
            .query_row(
                "SELECT report_id FROM ai_issue_analyses WHERE id=?1",
                [pending],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id,title,status,source,github_repo_id,github_issue_number)
             VALUES (?1,'completed','done','github',1,2)",
            [project],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_issue_analyses (report_id,task_id,action,suggested_priority,fingerprint)
             VALUES (?1,?2,'fix_now','high','old')",
            params![report, conn.last_insert_rowid()],
        )
        .unwrap();
        let mut views = crate::issue_intelligence::analyses(&conn, report, owner, false).unwrap();
        decorate_issues(&conn, &mut views, owner, false).unwrap();
        let view = views.iter().find(|view| view.id == pending).unwrap();
        assert!(view.stale);
        assert!(!view.can_apply);
    }

    #[test]
    fn monday_calibration_cutoff_starts_at_the_current_week() {
        let monday = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let sunday = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        assert_eq!(
            calibration_cutoffs(monday),
            (
                NaiveDate::from_ymd_opt(2026, 11, 23).unwrap(),
                NaiveDate::from_ymd_opt(2026, 10, 12).unwrap(),
            )
        );
        assert_eq!(calibration_cutoffs(sunday), calibration_cutoffs(monday));
    }

    #[test]
    fn sunday_feedback_stays_in_the_previous_natural_week() {
        let (conn, owner, _, task) = fixture();
        let id = triage(&conn, task);
        decide_triage(&conn, id, Decision::Accepted, None, None, owner, false).unwrap();
        let today = Utc::now().date_naive();
        let week_start = today - Duration::days(today.weekday().num_days_from_monday() as i64);
        let sunday = week_start - Duration::days(1);
        conn.execute(
            "UPDATE ai_feedback_events SET decided_at=?1 WHERE source_type='triage' AND source_id=?2",
            params![format!("{} 12:00:00", sunday), id],
        )
        .unwrap();
        let weeks = calibration(&conn, owner, false).unwrap().weeks;
        let current = weeks
            .iter()
            .find(|week| week.metrics.reviewed == 1)
            .unwrap();
        assert_eq!(
            current.week_start,
            (week_start - Duration::days(7)).to_string()
        );
    }

    #[test]
    fn stale_triage_can_only_be_rejected_without_changing_task() {
        let (conn, owner, _, task) = fixture();
        let id = triage(&conn, task);
        conn.execute("UPDATE tasks SET title='changed' WHERE id=?1", [task])
            .unwrap();
        assert!(decide_triage(&conn, id, Decision::Accepted, None, None, owner, false).is_err());
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM ai_feedback_events", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        decide_triage(&conn, id, Decision::Rejected, None, None, owner, false).unwrap();
        let current = get_task(&conn, task).unwrap().unwrap();
        assert_eq!(current.title, "changed");
        assert_eq!(current.status, TaskStatus::Todo);
        assert_eq!(current.priority, TaskPriority::Medium);
        let state: String = conn
            .query_row(
                "SELECT state FROM ai_triage_suggestions WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "rejected");
    }

    #[test]
    fn outcome_success_excludes_rejected_suggestions() {
        let (conn, owner, _, task) = fixture();
        let id = triage(&conn, task);
        decide_triage(&conn, id, Decision::Rejected, None, None, owner, false).unwrap();
        conn.execute(
            "UPDATE tasks SET status='done',completed_at=date('now') WHERE id=?1",
            [task],
        )
        .unwrap();
        sync_task_outcome(&conn, task).unwrap();
        let metrics = calibration(&conn, owner, false).unwrap().current;
        assert_eq!(metrics.reviewed, 1);
        assert_eq!(metrics.done, 0);
        assert_eq!(metrics.success_percent, "—");
    }

    #[test]
    fn workload_uses_priority_weights_and_population_deviation() {
        let (conn, owner, project, task) = fixture();
        conn.execute(
            "UPDATE tasks SET assignee_id=?1,priority='urgent' WHERE id=?2",
            params![owner, task],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO users (username,password_hash,display_name) VALUES ('idle','x','Idle')",
            [],
        )
        .unwrap();
        let idle = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO project_members (project_id,user_id,role) VALUES (?1,?2,'member')",
            params![project, idle],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id,title,assignee_id,priority) VALUES (?1,'idle',?2,'low')",
            params![project, idle],
        )
        .unwrap();
        let balance = workload_balance(&conn, owner, false).unwrap();
        assert_eq!(balance.spread, 4);
        assert_eq!(balance.coefficient_percent, "66.7%");
    }
}
