use crate::ai::{self, AiConfig, TaskClassification};
use crate::get_setting;
use crate::tasks::{classification_fingerprint, get_task, TaskRecord};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

pub const DEFAULT_TRIAGE_TIME: &str = "09:00";
pub const DEFAULT_MAX_TASKS: usize = 200;
pub const DEFAULT_CONCURRENCY: usize = 3;

#[derive(Debug, Clone, Copy)]
pub struct TriageConfig {
    pub enabled: bool,
    pub schedule_time: NaiveTime,
    pub max_tasks: usize,
    pub concurrency: usize,
}

impl Default for TriageConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            schedule_time: parse_schedule_time(DEFAULT_TRIAGE_TIME).unwrap(),
            max_tasks: DEFAULT_MAX_TASKS,
            concurrency: DEFAULT_CONCURRENCY,
        }
    }
}

impl TriageConfig {
    pub fn load(conn: &Connection) -> Self {
        let enabled = get_setting(conn, "ai_triage_enabled")
            .as_deref()
            .and_then(|value| parse_enabled(value).ok())
            .unwrap_or(false);
        let schedule_time = get_setting(conn, "ai_triage_time")
            .as_deref()
            .and_then(|value| parse_schedule_time(value).ok())
            .unwrap_or_else(|| parse_schedule_time(DEFAULT_TRIAGE_TIME).unwrap());
        let max_tasks = get_setting(conn, "ai_triage_max_tasks")
            .as_deref()
            .and_then(|value| parse_max_tasks(value).ok())
            .unwrap_or(DEFAULT_MAX_TASKS);
        let concurrency = get_setting(conn, "ai_triage_concurrency")
            .as_deref()
            .and_then(|value| parse_concurrency(value).ok())
            .unwrap_or(DEFAULT_CONCURRENCY);

        Self {
            enabled,
            schedule_time,
            max_tasks,
            concurrency,
        }
    }
}

pub fn parse_enabled(value: &str) -> Result<bool, String> {
    match value.trim() {
        "1" | "true" | "on" => Ok(true),
        "0" | "false" | "off" | "" => Ok(false),
        _ => Err("AI 分诊开关值无效".to_string()),
    }
}

pub fn parse_schedule_time(value: &str) -> Result<NaiveTime, String> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M")
        .map_err(|_| "AI 分诊时间必须为 HH:MM".to_string())
}

pub fn parse_max_tasks(value: &str) -> Result<usize, String> {
    let value = value
        .trim()
        .parse::<usize>()
        .map_err(|_| "AI 分诊单次任务上限必须为 1 到 500 之间的整数".to_string())?;
    if !(1..=500).contains(&value) {
        return Err("AI 分诊单次任务上限必须为 1 到 500 之间的整数".to_string());
    }
    Ok(value)
}

pub fn parse_concurrency(value: &str) -> Result<usize, String> {
    let value = value
        .trim()
        .parse::<usize>()
        .map_err(|_| "AI 分诊并发数必须为 1 到 5 之间的整数".to_string())?;
    if !(1..=5).contains(&value) {
        return Err("AI 分诊并发数必须为 1 到 5 之间的整数".to_string());
    }
    Ok(value)
}

pub fn auto_due(config: &TriageConfig, now: NaiveDateTime, last_run: Option<&str>) -> bool {
    if !config.enabled || now.time() < config.schedule_time {
        return false;
    }
    match last_run {
        None => true,
        Some(raw) => NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
            .map(|last_run| last_run < now.date())
            .unwrap_or(true),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriageTrigger {
    Manual,
    Auto,
}

impl TriageTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TriageSummary {
    pub run_id: i64,
    pub report_date: String,
    pub scanned_count: usize,
    pub suggested_count: usize,
    pub unchanged_count: usize,
    pub skipped_count: usize,
    pub error_count: usize,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct TriageRun {
    pub id: i64,
    pub trigger_kind: String,
    pub status: String,
    pub scanned_count: i64,
    pub suggested_count: i64,
    pub unchanged_count: i64,
    pub skipped_count: i64,
    pub error_count: i64,
    pub duration_seconds: i64,
    pub message: String,
    pub started_at: String,
}

static RUN_LOCK: Mutex<()> = Mutex::const_new(());

pub async fn run(db: Arc<StdMutex<Connection>>, trigger: TriageTrigger) -> TriageSummary {
    run_inner(db, trigger, None).await
}

pub async fn run_for_date(
    db: Arc<StdMutex<Connection>>,
    trigger: TriageTrigger,
    report_date: &str,
) -> TriageSummary {
    run_inner(db, trigger, Some(report_date.to_string())).await
}

async fn run_inner(
    db: Arc<StdMutex<Connection>>,
    trigger: TriageTrigger,
    report_date: Option<String>,
) -> TriageSummary {
    let _run_guard = RUN_LOCK.lock().await;
    let started = Instant::now();
    let run_id = {
        let conn = db.lock().unwrap_or_else(|error| error.into_inner());
        match start_run(&conn, trigger, report_date.as_deref()) {
            Ok(run_id) => run_id,
            Err(error) => {
                return TriageSummary {
                    status: "error".to_string(),
                    message: error,
                    ..TriageSummary::default()
                }
            }
        }
    };

    let prepared = {
        let conn = db.lock().unwrap_or_else(|error| error.into_inner());
        prepare_run(&conn)
    };
    let (config, ai_config, tasks, reviewed, skipped_count) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let summary = TriageSummary {
                run_id,
                report_date: report_date.clone().unwrap_or_default(),
                status: "error".to_string(),
                message: error,
                ..TriageSummary::default()
            };
            finish_run(&db, &summary, started.elapsed().as_secs()).await;
            return summary;
        }
    };

    let scanned_count = tasks.len();
    let mut unchanged_count = 0;
    let candidates = tasks
        .into_iter()
        .filter(|task| {
            let fingerprint = classification_fingerprint(task);
            if reviewed.get(&task.id) == Some(&fingerprint) {
                unchanged_count += 1;
                false
            } else {
                true
            }
        })
        .collect::<Vec<_>>();

    let mut outcomes = Vec::new();
    let mut join_errors = 0;
    if !candidates.is_empty() {
        let semaphore = Arc::new(Semaphore::new(config.concurrency));
        let mut jobs = JoinSet::new();
        for task in candidates {
            let permit = match semaphore.clone().acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => break,
            };
            let config = ai_config.clone();
            jobs.spawn(async move {
                let _permit = permit;
                let result = ai::classify_task(&task, config).await;
                (task, result)
            });
        }

        while let Some(joined) = jobs.join_next().await {
            match joined {
                Ok(outcome) => outcomes.push(outcome),
                Err(_) => join_errors += 1,
            }
        }
    }

    let mut summary = TriageSummary {
        run_id,
        report_date: report_date.unwrap_or_default(),
        scanned_count,
        unchanged_count,
        skipped_count,
        error_count: join_errors,
        ..TriageSummary::default()
    };

    let persistence = {
        let mut conn = db.lock().unwrap_or_else(|error| error.into_inner());
        persist_outcomes(&mut conn, run_id, outcomes, &mut summary)
    };
    if let Err(error) = persistence {
        eprintln!("Failed to persist AI triage results: {}", error);
        summary.status = "error".to_string();
        summary.message = "保存 AI 分诊结果失败".to_string();
    }

    if summary.status.is_empty() {
        summary.status = if summary.error_count == 0 {
            "ok"
        } else {
            "error"
        }
        .to_string();
        summary.message = if summary.error_count == 0 {
            format!(
                "scanned={} suggested={} unchanged={} skipped={}",
                summary.scanned_count,
                summary.suggested_count,
                summary.unchanged_count,
                summary.skipped_count
            )
        } else {
            format!(
                "scanned={} suggested={} unchanged={} skipped={} errors={}",
                summary.scanned_count,
                summary.suggested_count,
                summary.unchanged_count,
                summary.skipped_count,
                summary.error_count
            )
        };
    }

    finish_run(&db, &summary, started.elapsed().as_secs()).await;
    summary
}

fn persist_outcomes(
    conn: &mut Connection,
    run_id: i64,
    outcomes: Vec<(TaskRecord, Result<TaskClassification, String>)>,
    summary: &mut TriageSummary,
) -> Result<(), String> {
    let transaction = conn
        .transaction()
        .map_err(|error| format!("Failed to start AI triage transaction: {}", error))?;

    for (original, result) in outcomes {
        let current = match get_task(&transaction, original.id) {
            Ok(Some(task)) => task,
            Ok(None) => {
                summary.skipped_count += 1;
                continue;
            }
            Err(_) => {
                summary.error_count += 1;
                continue;
            }
        };
        if classification_fingerprint(&current) != classification_fingerprint(&original) {
            summary.skipped_count += 1;
            continue;
        }

        match result {
            Ok(classification) => {
                supersede_pending(&transaction, current.id)?;
                let unchanged = classification.status == current.status
                    && classification.priority == current.priority;
                let state = if unchanged { "unchanged" } else { "pending" };
                insert_suggestion(&transaction, run_id, &current, &classification, state)?;
                if unchanged {
                    summary.unchanged_count += 1;
                } else {
                    summary.suggested_count += 1;
                }
            }
            Err(_) => summary.error_count += 1,
        }
    }

    transaction
        .commit()
        .map_err(|error| format!("Failed to commit AI triage results: {}", error))
}

fn prepare_run(
    conn: &Connection,
) -> Result<
    (
        TriageConfig,
        AiConfig,
        Vec<TaskRecord>,
        HashMap<i64, String>,
        usize,
    ),
    String,
> {
    let config = TriageConfig::load(conn);
    let ai_config = AiConfig::load(conn)?;
    let mut statement = conn
        .prepare(
            "SELECT id FROM tasks
             WHERE status NOT IN ('done', 'cancelled')
             ORDER BY CASE priority
                        WHEN 'urgent' THEN 1 WHEN 'high' THEN 2
                        WHEN 'medium' THEN 3 ELSE 4
                      END,
                      due_date IS NULL, due_date, id DESC",
        )
        .map_err(|_| "读取待分诊任务失败".to_string())?;
    let ids = statement
        .query_map([], |row| row.get::<_, i64>(0))
        .map_err(|_| "读取待分诊任务失败".to_string())?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "读取待分诊任务失败".to_string())?;
    drop(statement);

    let mut tasks = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(task) = get_task(conn, id)? {
            tasks.push(task);
        }
    }
    let skipped_count = tasks.len().saturating_sub(config.max_tasks);
    tasks.truncate(config.max_tasks);
    let reviewed = reviewed_fingerprints(conn)?;
    Ok((config, ai_config, tasks, reviewed, skipped_count))
}

fn reviewed_fingerprints(conn: &Connection) -> Result<HashMap<i64, String>, String> {
    let mut statement = conn
        .prepare(
            "SELECT s.task_id, s.fingerprint
             FROM ai_triage_suggestions s
             JOIN (
                 SELECT task_id, MAX(id) AS latest_id
                 FROM ai_triage_suggestions
                 WHERE state IN ('pending', 'applied', 'rejected', 'unchanged')
                 GROUP BY task_id
             ) latest ON latest.latest_id = s.id",
        )
        .map_err(|_| "读取 AI 分诊去重记录失败".to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|_| "读取 AI 分诊去重记录失败".to_string())?;
    rows.collect::<rusqlite::Result<HashMap<_, _>>>()
        .map_err(|_| "读取 AI 分诊去重记录失败".to_string())
}

fn supersede_pending(conn: &Connection, task_id: i64) -> Result<(), String> {
    conn.execute(
        "UPDATE ai_triage_suggestions SET state = 'superseded'
         WHERE task_id = ?1 AND state = 'pending'",
        [task_id],
    )
    .map(|_| ())
    .map_err(|error| format!("Failed to supersede AI triage suggestion: {}", error))
}

fn insert_suggestion(
    conn: &Connection,
    run_id: i64,
    task: &TaskRecord,
    classification: &TaskClassification,
    state: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO ai_triage_suggestions (
            run_id, task_id, suggested_status, suggested_priority, reason, fingerprint, state
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run_id,
            task.id,
            classification.status.as_str(),
            classification.priority.as_str(),
            classification.reason,
            classification_fingerprint(task),
            state
        ],
    )
    .map(|_| ())
    .map_err(|error| format!("Failed to save AI triage suggestion: {}", error))
}

fn start_run(
    conn: &Connection,
    trigger: TriageTrigger,
    report_date: Option<&str>,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO ai_triage_runs (trigger_kind, status, report_date) VALUES (?1, 'running', ?2)",
        params![trigger.as_str(), report_date],
    )
    .map_err(|error| format!("Failed to start AI triage run: {}", error))?;
    Ok(conn.last_insert_rowid())
}

async fn finish_run(db: &Arc<StdMutex<Connection>>, summary: &TriageSummary, duration: u64) {
    let conn = db.lock().unwrap_or_else(|error| error.into_inner());
    if let Err(error) = conn.execute(
        "UPDATE ai_triage_runs
         SET status = ?1, scanned_count = ?2, suggested_count = ?3,
             unchanged_count = ?4, skipped_count = ?5, error_count = ?6,
             duration_seconds = ?7, message = ?8
         WHERE id = ?9",
        params![
            summary.status,
            summary.scanned_count as i64,
            summary.suggested_count as i64,
            summary.unchanged_count as i64,
            summary.skipped_count as i64,
            summary.error_count as i64,
            duration as i64,
            summary.message.chars().take(500).collect::<String>(),
            summary.run_id
        ],
    ) {
        eprintln!("Failed to finish AI triage run: {}", error);
    }
}

pub fn running(conn: &Connection) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM ai_triage_runs WHERE status = 'running')",
        [],
        |row| row.get(0),
    )
    .map_err(|_| "读取 AI 分诊运行状态失败".to_string())
}

pub fn mark_interrupted_runs(conn: &Connection) -> Result<usize, String> {
    conn.execute(
        "UPDATE ai_triage_runs
         SET status = 'error', message = '服务重启，运行中断'
         WHERE status = 'running'",
        [],
    )
    .map_err(|error| format!("Failed to mark interrupted AI triage runs: {}", error))
}

pub fn list_runs(conn: &Connection, limit: usize) -> Result<Vec<TriageRun>, String> {
    let limit = limit.clamp(1, 100);
    let mut statement = conn
        .prepare(
            "SELECT id, trigger_kind, status, scanned_count, suggested_count,
                    unchanged_count, skipped_count, error_count, duration_seconds,
                    message, started_at
             FROM ai_triage_runs
             ORDER BY started_at DESC, id DESC
             LIMIT ?1",
        )
        .map_err(|_| "读取 AI 分诊运行历史失败".to_string())?;
    let rows = statement
        .query_map([limit as i64], |row| {
            Ok(TriageRun {
                id: row.get(0)?,
                trigger_kind: row.get(1)?,
                status: row.get(2)?,
                scanned_count: row.get(3)?,
                suggested_count: row.get(4)?,
                unchanged_count: row.get(5)?,
                skipped_count: row.get(6)?,
                error_count: row.get(7)?,
                duration_seconds: row.get(8)?,
                message: row.get(9)?,
                started_at: row.get(10)?,
            })
        })
        .map_err(|_| "读取 AI 分诊运行历史失败".to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "读取 AI 分诊运行历史失败".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, set_setting};
    use rusqlite::Connection;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    #[test]
    fn triage_settings_validate_boundaries() {
        assert!(parse_enabled("1").unwrap());
        assert!(!parse_enabled("").unwrap());
        assert!(parse_enabled("maybe").is_err());
        assert_eq!(
            parse_schedule_time("09:05").unwrap(),
            NaiveTime::from_hms_opt(9, 5, 0).unwrap()
        );
        assert!(parse_schedule_time("25:00").is_err());
        assert_eq!(parse_max_tasks("500").unwrap(), 500);
        assert!(parse_max_tasks("0").is_err());
        assert!(parse_max_tasks("501").is_err());
        assert_eq!(parse_concurrency("5").unwrap(), 5);
        assert!(parse_concurrency("0").is_err());
        assert!(parse_concurrency("6").is_err());
    }

    #[test]
    fn automatic_runs_are_opt_in_and_once_per_local_day() {
        let day = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        let before = day.and_hms_opt(8, 59, 0).unwrap();
        let after = day.and_hms_opt(9, 0, 0).unwrap();
        let next_day = day.and_hms_opt(9, 0, 0).unwrap();
        let mut config = TriageConfig::default();
        assert!(!auto_due(&config, after, None));
        config.enabled = true;
        assert!(!auto_due(&config, before, None));
        assert!(auto_due(&config, after, None));
        assert!(!auto_due(&config, after, Some("2026-11-29")));
        assert!(auto_due(&config, after, Some("2026-11-28")));
        assert!(!auto_due(&config, next_day, Some("2026-11-30")));
        assert!(auto_due(&config, after, Some("broken")));
    }

    fn seed_tasks(conn: &mut Connection) {
        db::initialize(conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('triage test')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority)
             VALUES (?1, 'new work', 'todo', 'low')",
            [project_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority)
             VALUES (?1, 'same', 'in_progress', 'medium')",
            [project_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority)
             VALUES (?1, 'closed', 'done', 'medium')",
            [project_id],
        )
        .unwrap();
    }

    #[tokio::test]
    async fn run_persists_changes_and_deduplicates_unchanged_reviews() {
        let api_url = spawn_classification_server(2).await;
        let mut conn = Connection::open_in_memory().unwrap();
        seed_tasks(&mut conn);
        for (key, value) in [
            ("ai_protocol", "openai"),
            ("ai_api_url", api_url.as_str()),
            ("ai_api_key", "test-key"),
            ("ai_model", "test-model"),
            ("ai_timeout_seconds", "5"),
            ("ai_triage_concurrency", "2"),
        ] {
            set_setting(&conn, key, value).unwrap();
        }
        let db = Arc::new(StdMutex::new(conn));

        let first = run(db.clone(), TriageTrigger::Manual).await;
        assert_eq!(first.status, "ok", "{}", first.message);
        assert_eq!(first.scanned_count, 2);
        assert_eq!(first.suggested_count, 1);
        assert_eq!(first.unchanged_count, 1);
        assert_eq!(first.error_count, 0);

        let second = run_for_date(db.clone(), TriageTrigger::Auto, "2026-11-30").await;
        assert_eq!(second.report_date, "2026-11-30");
        assert_eq!(second.status, "ok", "{}", second.message);
        assert_eq!(second.scanned_count, 2);
        assert_eq!(second.suggested_count, 0);
        assert_eq!(second.unchanged_count, 2);
        assert_eq!(second.error_count, 0);

        let conn = db.lock().unwrap_or_else(|error| error.into_inner());
        let stored_report_date: String = conn
            .query_row(
                "SELECT report_date FROM ai_triage_runs WHERE id = ?1",
                [second.run_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored_report_date, "2026-11-30");
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM ai_triage_suggestions WHERE state = 'pending'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let unchanged: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM ai_triage_suggestions WHERE state = 'unchanged'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1);
        assert_eq!(unchanged, 1);
        assert_eq!(list_runs(&conn, 20).unwrap().len(), 2);
        assert!(!running(&conn).unwrap());

        conn.execute(
            "INSERT INTO ai_triage_runs (trigger_kind, status) VALUES ('manual', 'running')",
            [],
        )
        .unwrap();
        assert!(running(&conn).unwrap());
        assert_eq!(mark_interrupted_runs(&conn).unwrap(), 1);
        assert!(!running(&conn).unwrap());
    }

    async fn spawn_classification_server(expected_requests: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..expected_requests {
                let (mut socket, _) = listener.accept().await.unwrap();
                let request = read_request(&mut socket).await;
                let request: serde_json::Value = serde_json::from_str(&request).unwrap();
                let content = request["messages"][1]["content"].as_str().unwrap();
                let classification = if content.contains("\"title\":\"same\"") {
                    r#"{"status":"in_progress","priority":"medium","reason":"保持现状"}"#
                } else {
                    r#"{"status":"in_progress","priority":"high","reason":"需要提高优先级"}"#
                };
                let body = serde_json::json!({
                    "choices": [{ "message": { "content": classification } }]
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        format!("http://{}/v1/chat/completions", address)
    }

    async fn read_request(socket: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0);
            bytes.extend_from_slice(&buffer[..read]);
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                line.split_once(':')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            })
            .unwrap_or(0);
        while bytes.len() < header_end + content_length {
            let read = socket.read(&mut buffer).await.unwrap();
            assert!(read > 0);
            bytes.extend_from_slice(&buffer[..read]);
        }
        String::from_utf8(bytes[header_end..header_end + content_length].to_vec()).unwrap()
    }
}
