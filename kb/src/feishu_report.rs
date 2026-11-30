use crate::triage::{self, TriageConfig};
use crate::{effective_feishu_config, get_setting, set_setting, FeishuConfig};
use chrono::{Local, Utc};
use reqwest::{redirect, Client};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration as StdDuration;
use uuid::Uuid;

pub const DEFAULT_REPORT_TITLE: &str = "AI 每日分诊日报";
pub const DEFAULT_REPORT_MAX_ITEMS: usize = 10;
pub const DEFAULT_REPORT_TIMEOUT_SECONDS: u64 = 15;
pub const MAX_DELIVERY_ATTEMPTS: i64 = 5;

#[derive(Debug, Clone)]
pub struct ReportConfig {
    pub enabled: bool,
    pub recipient_type: String,
    pub recipient_id: String,
    pub title: String,
    pub max_items: usize,
    pub timeout_seconds: u64,
}

impl Default for ReportConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            recipient_type: "open_id".to_string(),
            recipient_id: String::new(),
            title: DEFAULT_REPORT_TITLE.to_string(),
            max_items: DEFAULT_REPORT_MAX_ITEMS,
            timeout_seconds: DEFAULT_REPORT_TIMEOUT_SECONDS,
        }
    }
}

impl ReportConfig {
    pub fn load(conn: &Connection) -> Self {
        Self {
            enabled: get_setting(conn, "feishu_report_enabled")
                .as_deref()
                .and_then(|value| triage::parse_enabled(value).ok())
                .unwrap_or(false),
            recipient_type: get_setting(conn, "feishu_report_recipient_type")
                .as_deref()
                .and_then(|value| parse_recipient_type(value).ok())
                .unwrap_or_else(|| "open_id".to_string()),
            recipient_id: get_setting(conn, "feishu_report_recipient_id")
                .unwrap_or_default()
                .trim()
                .to_string(),
            title: get_setting(conn, "feishu_report_title")
                .as_deref()
                .map(|value| {
                    normalize_title(value).unwrap_or_else(|_| DEFAULT_REPORT_TITLE.to_string())
                })
                .unwrap_or_else(|| DEFAULT_REPORT_TITLE.to_string()),
            max_items: get_setting(conn, "feishu_report_max_items")
                .as_deref()
                .and_then(|value| parse_max_items(value).ok())
                .unwrap_or(DEFAULT_REPORT_MAX_ITEMS),
            timeout_seconds: get_setting(conn, "feishu_report_timeout_seconds")
                .as_deref()
                .and_then(|value| parse_timeout_seconds(value).ok())
                .unwrap_or(DEFAULT_REPORT_TIMEOUT_SECONDS),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        parse_recipient_type(&self.recipient_type)?;
        normalize_title(&self.title)?;
        if !(1..=20).contains(&self.max_items) {
            return Err("日报最多展示任务数必须为 1 到 20 之间的整数".to_string());
        }
        if !(5..=120).contains(&self.timeout_seconds) {
            return Err("日报请求超时必须为 5 到 120 之间的整数".to_string());
        }
        if !self.recipient_id.trim().is_empty() {
            parse_recipient_id(&self.recipient_type, &self.recipient_id)?;
        }
        Ok(())
    }
}

pub fn parse_recipient_type(value: &str) -> Result<String, String> {
    match value.trim() {
        "open_id" => Ok("open_id".to_string()),
        "chat_id" => Ok("chat_id".to_string()),
        _ => Err("飞书日报收件人类型只能为 open_id 或 chat_id".to_string()),
    }
}

pub fn parse_recipient_id(recipient_type: &str, value: &str) -> Result<String, String> {
    let recipient_type = parse_recipient_type(recipient_type)?;
    let value = value.trim();
    let prefix = if recipient_type == "open_id" {
        "ou_"
    } else {
        "oc_"
    };
    if value.len() < 8 || value.len() > 128 || !value.starts_with(prefix) {
        return Err(format!(
            "{} 格式不正确，应以 {} 开头",
            recipient_type, prefix
        ));
    }
    if !value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_' || character == '-')
    {
        return Err(format!("{} 含有非法字符", recipient_type));
    }
    Ok(value.to_string())
}

pub fn normalize_title(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(DEFAULT_REPORT_TITLE.to_string());
    }
    if value.chars().count() > 40 {
        return Err("日报标题不能超过 40 个字符".to_string());
    }
    Ok(value.to_string())
}

pub fn parse_max_items(value: &str) -> Result<usize, String> {
    let value = value
        .trim()
        .parse::<usize>()
        .map_err(|_| "日报最多展示任务数必须为 1 到 20 之间的整数".to_string())?;
    if !(1..=20).contains(&value) {
        return Err("日报最多展示任务数必须为 1 到 20 之间的整数".to_string());
    }
    Ok(value)
}

pub fn parse_timeout_seconds(value: &str) -> Result<u64, String> {
    let value = value
        .trim()
        .parse::<u64>()
        .map_err(|_| "日报请求超时必须为 5 到 120 之间的整数".to_string())?;
    if !(5..=120).contains(&value) {
        return Err("日报请求超时必须为 5 到 120 之间的整数".to_string());
    }
    Ok(value)
}

pub fn save_settings(
    conn: &mut Connection,
    triage_config: &TriageConfig,
    report_config: &ReportConfig,
) -> Result<(), String> {
    if !(1..=500).contains(&triage_config.max_tasks) {
        return Err("AI 分诊单次任务上限必须为 1 到 500 之间的整数".to_string());
    }
    if !(1..=5).contains(&triage_config.concurrency) {
        return Err("AI 分诊并发数必须为 1 到 5 之间的整数".to_string());
    }
    report_config.validate()?;
    let title = normalize_title(&report_config.title)?;
    let recipient_id = report_config.recipient_id.trim().to_string();
    let transaction = conn
        .transaction()
        .map_err(|error| format!("保存飞书日报设置失败：{}", error))?;
    let settings = [
        (
            "ai_triage_enabled",
            if triage_config.enabled { "1" } else { "0" }.to_string(),
        ),
        (
            "ai_triage_time",
            triage_config.schedule_time.format("%H:%M").to_string(),
        ),
        ("ai_triage_max_tasks", triage_config.max_tasks.to_string()),
        (
            "ai_triage_concurrency",
            triage_config.concurrency.to_string(),
        ),
        (
            "feishu_report_enabled",
            if report_config.enabled { "1" } else { "0" }.to_string(),
        ),
        (
            "feishu_report_recipient_type",
            report_config.recipient_type.clone(),
        ),
        ("feishu_report_recipient_id", recipient_id),
        ("feishu_report_title", title),
        (
            "feishu_report_max_items",
            report_config.max_items.to_string(),
        ),
        (
            "feishu_report_timeout_seconds",
            report_config.timeout_seconds.to_string(),
        ),
    ];
    for (key, value) in settings {
        set_setting(&transaction, key, &value)
            .map_err(|error| format!("保存飞书日报设置失败：{}", error))?;
    }
    transaction
        .commit()
        .map_err(|error| format!("提交飞书日报设置失败：{}", error))
}

#[derive(Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Queued,
    AlreadyQueued,
    Skipped(&'static str),
}

#[derive(Debug)]
struct ReportData {
    run_id: i64,
    status: String,
    scanned_count: i64,
    suggested_count: i64,
    unchanged_count: i64,
    skipped_count: i64,
    error_count: i64,
    pub duration_seconds: i64,
    report_date: String,
    items: Vec<ReportItem>,
    omitted_count: usize,
}

#[derive(Debug)]
struct ReportItem {
    task_id: i64,
    title: String,
    project_name: String,
    current_status: String,
    current_priority: String,
    suggested_status: String,
    suggested_priority: String,
    reason: String,
}

pub fn enqueue_daily(
    conn: &Connection,
    run_id: i64,
    report_date: &str,
) -> Result<EnqueueOutcome, String> {
    let config = ReportConfig::load(conn);
    if !config.enabled {
        return Ok(EnqueueOutcome::Skipped("日报未启用"));
    }
    if config.recipient_id.trim().is_empty() {
        return Ok(EnqueueOutcome::Skipped("日报已启用但未配置收件人"));
    }
    config.validate()?;
    let report = load_report_data(conn, run_id, config.max_items)?;
    let card = build_card(&report, &config);
    let recipient_id = config.recipient_id.trim().to_string();
    let inserted = conn
        .execute(
            "INSERT INTO feishu_report_deliveries (
                report_date, run_id, recipient_type, recipient_id,
                idempotency_key, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(report_date, run_id, recipient_type, recipient_id) DO NOTHING",
            params![
                report_date,
                run_id,
                config.recipient_type,
                recipient_id,
                Uuid::new_v4().to_string(),
                serde_json::to_string(&card).map_err(|_| "生成飞书日报卡片失败".to_string())?
            ],
        )
        .map_err(|error| format!("写入飞书日报队列失败：{}", error))?;
    if inserted == 0 {
        Ok(EnqueueOutcome::AlreadyQueued)
    } else {
        Ok(EnqueueOutcome::Queued)
    }
}

pub fn record_completed_auto_run(
    conn: &mut Connection,
    run_id: i64,
    report_date: &str,
    completed_date: &str,
) -> Result<EnqueueOutcome, String> {
    if run_id <= 0 {
        return Err("AI 分诊运行记录不存在".to_string());
    }
    let transaction = conn
        .transaction()
        .map_err(|error| format!("记录 AI 分诊完成状态失败：{}", error))?;
    set_setting(&transaction, "ai_triage_last_run", completed_date)
        .map_err(|error| format!("记录 AI 分诊完成状态失败：{}", error))?;
    let outcome = enqueue_daily(&transaction, run_id, report_date)?;
    transaction
        .commit()
        .map_err(|error| format!("提交 AI 分诊完成状态失败：{}", error))?;
    Ok(outcome)
}

pub fn reconcile_completed_auto_run(conn: &mut Connection) -> Result<(), String> {
    if get_setting(conn, "ai_triage_last_run").is_some() {
        return Ok(());
    }
    let latest = conn
        .query_row(
            "SELECT id, report_date FROM ai_triage_runs
             WHERE trigger_kind = 'auto' AND status IN ('ok', 'error')
               AND report_date IS NOT NULL AND report_date != ''
             ORDER BY started_at DESC, id DESC LIMIT 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|_| "读取未结算的 AI 分诊运行记录失败".to_string())?;
    if let Some((run_id, report_date)) = latest {
        record_completed_auto_run(conn, run_id, &report_date, &report_date)?;
    }
    Ok(())
}

fn load_report_data(
    conn: &Connection,
    run_id: i64,
    max_items: usize,
) -> Result<ReportData, String> {
    let mut data = conn
        .query_row(
            "SELECT id, status, scanned_count, suggested_count, unchanged_count,
                    skipped_count, error_count, duration_seconds,
                    COALESCE(NULLIF(report_date, ''), substr(started_at, 1, 10))
             FROM ai_triage_runs WHERE id = ?1",
            [run_id],
            |row| {
                Ok(ReportData {
                    run_id: row.get(0)?,
                    status: row.get(1)?,
                    scanned_count: row.get(2)?,
                    suggested_count: row.get(3)?,
                    unchanged_count: row.get(4)?,
                    skipped_count: row.get(5)?,
                    error_count: row.get(6)?,
                    duration_seconds: row.get(7)?,
                    report_date: row.get(8)?,
                    items: Vec::new(),
                    omitted_count: 0,
                })
            },
        )
        .optional()
        .map_err(|_| "读取 AI 分诊运行记录失败".to_string())?
        .ok_or_else(|| "AI 分诊运行记录不存在".to_string())?;

    let mut statement = conn
        .prepare(
            "SELECT t.id, t.title, p.name, t.status, t.priority,
                    s.suggested_status, s.suggested_priority, s.reason,
                    COUNT(*) OVER() AS total_count
             FROM ai_triage_suggestions s
             JOIN tasks t ON t.id = s.task_id
             JOIN projects p ON p.id = t.project_id
             WHERE s.run_id = ?1 AND s.state = 'pending'
             ORDER BY CASE s.suggested_priority
                        WHEN 'urgent' THEN 1 WHEN 'high' THEN 2
                        WHEN 'medium' THEN 3 ELSE 4
                      END,
                      t.due_date IS NULL, t.due_date, t.id DESC
             LIMIT ?2",
        )
        .map_err(|_| "读取 AI 分诊建议失败".to_string())?;
    let rows = statement
        .query_map(params![run_id, max_items as i64], |row| {
            Ok((
                ReportItem {
                    task_id: row.get(0)?,
                    title: row.get(1)?,
                    project_name: row.get(2)?,
                    current_status: row.get(3)?,
                    current_priority: row.get(4)?,
                    suggested_status: row.get(5)?,
                    suggested_priority: row.get(6)?,
                    reason: row.get(7)?,
                },
                row.get::<_, i64>(8)?,
            ))
        })
        .map_err(|_| "读取 AI 分诊建议失败".to_string())?;
    let rows = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "读取 AI 分诊建议失败".to_string())?;
    data.omitted_count = rows
        .first()
        .map(|(_, total)| (*total as usize).saturating_sub(rows.len()))
        .unwrap_or(0);
    data.items = rows.into_iter().map(|(item, _)| item).collect();
    Ok(data)
}

fn build_card(report: &ReportData, config: &ReportConfig) -> Value {
    let status_label = match report.status.as_str() {
        "ok" => "完成",
        "error" => "部分失败",
        _ => "运行中",
    };
    let mut elements = vec![
        text_element(
            "lark_md",
            format!(
                "**日期**：{}\n**运行**：#{} · **状态**：{} · **耗时**：{} 秒\n**步骤**：扫描 → AI 分类 → 写入建议",
                report.report_date,
                report.run_id,
                status_label,
                report.duration_seconds
            ),
        ),
        json!({
            "tag": "div",
            "fields": [
                field("扫描任务", report.scanned_count),
                field("去重/无需变更", report.unchanged_count),
                field("实际新增待审核", report.suggested_count),
                field("跳过", report.skipped_count),
                field("失败", report.error_count)
            ]
        }),
    ];

    if report.items.is_empty() {
        elements.push(text_element(
            "lark_md",
            "**本次实际写入**：没有新增待审核建议。",
        ));
    } else {
        elements.push(text_element(
            "lark_md",
            format!("**本次实际写入（{}）**", report.items.len()),
        ));
        for (index, item) in report.items.iter().enumerate() {
            elements.push(json!({
                "tag": "div",
                "fields": [
                    {"is_short": false, "text": {"tag": "plain_text", "content": format!("#{} 任务 #{} · {}", index + 1, item.task_id, plain(&item.title, 80))}},
                    {"is_short": true, "text": {"tag": "plain_text", "content": format!("项目：{}", plain(&item.project_name, 50))}},
                    {"is_short": true, "text": {"tag": "plain_text", "content": format!("状态：{} → {}", item.current_status, item.suggested_status)}},
                    {"is_short": true, "text": {"tag": "plain_text", "content": format!("优先级：{} → {}", item.current_priority, item.suggested_priority)}},
                    {"is_short": false, "text": {"tag": "plain_text", "content": format!("理由：{}", plain(&item.reason, 160))}}
                ]
            }));
        }
        if report.omitted_count > 0 {
            elements.push(text_element(
                "lark_md",
                format!(
                    "另有 {} 条新增建议，请在任务管理的智能分诊队列查看。",
                    report.omitted_count
                ),
            ));
        }
    }
    if report.error_count > 0 {
        elements.push(text_element(
            "lark_md",
            "部分任务处理失败；已成功生成的建议仍保留在审核队列。",
        ));
    }

    json!({
        "config": {"wide_screen_mode": true},
        "header": {
            "title": {"tag": "plain_text", "content": config.title},
            "template": if report.status == "error" { "red" } else { "blue" }
        },
        "elements": elements
    })
}

fn field(label: &str, value: i64) -> Value {
    json!({
        "is_short": true,
        "text": {"tag": "plain_text", "content": format!("{}：{}", label, value)}
    })
}

fn text_element(tag: &str, content: impl Into<String>) -> Value {
    json!({"tag": "div", "text": {"tag": tag, "content": content.into()}})
}

fn plain(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .chars()
        .take(limit)
        .collect()
}

#[derive(Debug)]
struct PendingDelivery {
    id: i64,
    run_id: i64,
    recipient_type: String,
    recipient_id: String,
    idempotency_key: String,
    payload_json: String,
    attempts: i64,
}

pub async fn deliver_pending(
    db: &Arc<StdMutex<Connection>>,
    from_env: &FeishuConfig,
) -> Result<usize, String> {
    let now = Utc::now().timestamp();
    let (pending, feishu, report) = {
        let conn = db.lock().unwrap_or_else(|error| error.into_inner());
        let pending = pending_deliveries(&conn, now)?;
        let feishu = effective_feishu_config(&conn, from_env);
        let report = ReportConfig::load(&conn);
        (pending, feishu, report)
    };
    if pending.is_empty() {
        return Ok(0);
    }
    report.validate()?;

    let attempted = pending.len();
    for delivery in pending {
        let result = if feishu.app_id.is_empty() || feishu.app_secret.is_empty() {
            Err("飞书 App ID 或密钥未配置".to_string())
        } else {
            let card = serde_json::from_str(&delivery.payload_json)
                .map_err(|_| "日报卡片数据损坏".to_string())?;
            send_card(
                &feishu,
                report.timeout_seconds,
                &delivery.recipient_type,
                &delivery.recipient_id,
                &card,
                &delivery.idempotency_key,
            )
            .await
        };
        match result {
            Ok(()) => mark_sent(db, delivery.id, delivery.attempts)?,
            Err(error) => {
                mark_failed(db, &delivery, &error)?;
                eprintln!(
                    "Feishu daily report delivery failed for run {}: {}",
                    delivery.run_id, error
                );
            }
        }
    }
    Ok(attempted)
}

fn pending_deliveries(conn: &Connection, now: i64) -> Result<Vec<PendingDelivery>, String> {
    let mut statement = conn
        .prepare(
            "SELECT id, run_id, recipient_type, recipient_id,
                    idempotency_key, payload_json, attempts
             FROM feishu_report_deliveries
             WHERE status IN ('pending', 'failed')
               AND attempts < ?1 AND next_attempt_at <= ?2
             ORDER BY next_attempt_at, id
             LIMIT 20",
        )
        .map_err(|_| "读取飞书日报队列失败".to_string())?;
    let rows = statement
        .query_map(params![MAX_DELIVERY_ATTEMPTS, now], |row| {
            Ok(PendingDelivery {
                id: row.get(0)?,
                run_id: row.get(1)?,
                recipient_type: row.get(2)?,
                recipient_id: row.get(3)?,
                idempotency_key: row.get(4)?,
                payload_json: row.get(5)?,
                attempts: row.get(6)?,
            })
        })
        .map_err(|_| "读取飞书日报队列失败".to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "读取飞书日报队列失败".to_string())
}

fn mark_sent(db: &Arc<StdMutex<Connection>>, id: i64, attempts: i64) -> Result<(), String> {
    let conn = db.lock().unwrap_or_else(|error| error.into_inner());
    conn.execute(
        "UPDATE feishu_report_deliveries
         SET status = 'sent', attempts = ?1, sent_at = CURRENT_TIMESTAMP, last_error = NULL
         WHERE id = ?2",
        params![attempts + 1, id],
    )
    .map(|_| ())
    .map_err(|error| format!("更新飞书日报发送状态失败：{}", error))
}

fn mark_failed(
    db: &Arc<StdMutex<Connection>>,
    delivery: &PendingDelivery,
    error: &str,
) -> Result<(), String> {
    let attempts = delivery.attempts + 1;
    let next_attempt_at = Utc::now().timestamp() + retry_delay_seconds(attempts);
    let conn = db.lock().unwrap_or_else(|error| error.into_inner());
    conn.execute(
        "UPDATE feishu_report_deliveries
         SET status = 'failed', attempts = ?1, next_attempt_at = ?2, last_error = ?3
         WHERE id = ?4",
        params![
            attempts,
            next_attempt_at,
            error.chars().take(300).collect::<String>(),
            delivery.id
        ],
    )
    .map(|_| ())
    .map_err(|error| format!("更新飞书日报失败状态失败：{}", error))
}

pub fn retry_delay_seconds(attempts: i64) -> i64 {
    match attempts {
        1 => 60,
        2 => 120,
        3 => 240,
        4 => 480,
        _ => 3600,
    }
}

pub async fn send_test(
    feishu: &FeishuConfig,
    report: &ReportConfig,
    triage_config: &TriageConfig,
) -> Result<(), String> {
    report.validate()?;
    if feishu.app_id.is_empty() || feishu.app_secret.is_empty() {
        return Err("飞书 App ID 或密钥未配置".to_string());
    }
    if report.recipient_id.trim().is_empty() {
        return Err("请先配置日报收件人".to_string());
    }
    let card = json!({
        "config": {"wide_screen_mode": true},
        "header": {
            "title": {"tag": "plain_text", "content": report.title},
            "template": "green"
        },
        "elements": [
            text_element("lark_md", "**飞书日报测试**\n发送链路正常。正式日报会在每日 AI 分诊完成后自动发送。".to_string()),
            json!({
                "tag": "div",
                "fields": [
                    field("收件人类型", if report.recipient_type == "chat_id" { 2 } else { 1 }),
                    field("卡片任务上限", report.max_items as i64),
                    field("请求超时（秒）", report.timeout_seconds as i64)
                ]
            }),
            text_element("lark_md", format!("**每日分诊时间**：{}（服务器本地时间）", triage_config.schedule_time.format("%H:%M"))),
            text_element("lark_md", "测试消息不会写入业务任务，也不会生成正式投递记录。".to_string())
        ]
    });
    send_card(
        feishu,
        report.timeout_seconds,
        &report.recipient_type,
        report.recipient_id.trim(),
        &card,
        &Uuid::new_v4().to_string(),
    )
    .await
}

async fn send_card(
    feishu: &FeishuConfig,
    timeout_seconds: u64,
    recipient_type: &str,
    recipient_id: &str,
    card: &Value,
    idempotency_key: &str,
) -> Result<(), String> {
    let client = Client::builder()
        .timeout(StdDuration::from_secs(timeout_seconds))
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|_| "无法创建飞书日报请求客户端".to_string())?;
    let token = tenant_token(&client, feishu).await?;
    let content = serde_json::to_string(&json!({"card": card}))
        .map_err(|_| "生成飞书日报消息失败".to_string())?;
    let response = client
        .post(api_url(&feishu.base_url, "/open-apis/im/v1/messages"))
        .bearer_auth(token)
        .query(&[("receive_id_type", recipient_type)])
        .json(&json!({
            "receive_id": recipient_id,
            "msg_type": "interactive",
            "content": content,
            "uuid": idempotency_key
        }))
        .send()
        .await
        .map_err(|_| "飞书日报请求失败，请检查网络或超时设置".to_string())?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(api_error("发送日报", status.as_u16(), &body));
    }
    let parsed: Value =
        serde_json::from_str(&body).map_err(|_| "飞书日报返回了无法解析的响应".to_string())?;
    if parsed["code"].as_i64() != Some(0) {
        return Err(api_error("发送日报", status.as_u16(), &body));
    }
    Ok(())
}

async fn tenant_token(client: &Client, feishu: &FeishuConfig) -> Result<String, String> {
    let response = client
        .post(api_url(
            &feishu.base_url,
            "/open-apis/auth/v3/tenant_access_token/internal",
        ))
        .json(&json!({
            "app_id": feishu.app_id,
            "app_secret": feishu.app_secret
        }))
        .send()
        .await
        .map_err(|_| "获取飞书 tenant_access_token 失败，请检查网络或超时设置".to_string())?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(api_error("获取飞书 token", status.as_u16(), &body));
    }
    let parsed: Value =
        serde_json::from_str(&body).map_err(|_| "飞书 token 返回了无法解析的响应".to_string())?;
    if parsed["code"].as_i64() != Some(0) {
        return Err(api_error("获取飞书 token", status.as_u16(), &body));
    }
    parsed["tenant_access_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .map(|token| token.to_string())
        .ok_or_else(|| "飞书 token 响应缺少 tenant_access_token".to_string())
}

fn api_url(base_url: &str, path: &str) -> String {
    format!("{}{}", base_url.trim_end_matches('/'), path)
}

fn api_error(action: &str, http_status: u16, body: &str) -> String {
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    let code = parsed["code"]
        .as_i64()
        .map(|code| code.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let message = parsed["msg"]
        .as_str()
        .map(|message| plain(message, 160))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| "未提供错误说明".to_string());
    format!(
        "{}失败：HTTP {}，code={}，msg={}",
        action, http_status, code, message
    )
}

#[derive(Debug)]
pub struct DeliveryView {
    pub status: String,
    pub attempts: i64,
    pub recipient_type: String,
    pub recipient_label: String,
    pub created_at: String,
    pub sent_at: Option<String>,
    pub last_error: Option<String>,
}

pub fn latest_delivery(conn: &Connection) -> Result<Option<DeliveryView>, String> {
    conn.query_row(
        "SELECT status, attempts, recipient_type, recipient_id,
                created_at, sent_at, last_error
         FROM feishu_report_deliveries
         ORDER BY created_at DESC, id DESC
         LIMIT 1",
        [],
        |row| {
            let recipient_id: String = row.get(3)?;
            Ok(DeliveryView {
                status: row.get(0)?,
                attempts: row.get(1)?,
                recipient_type: row.get(2)?,
                recipient_label: crate::github::mask_token(&recipient_id),
                created_at: row.get(4)?,
                sent_at: row.get(5)?,
                last_error: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(|_| "读取飞书日报投递记录失败".to_string())
}

pub fn today() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use chrono::NaiveTime;
    use rusqlite::Connection;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    fn fixture() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        db::initialize(&mut conn).unwrap();
        conn.execute("INSERT INTO projects (name) VALUES ('Feishu report')", [])
            .unwrap();
        let project_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority)
             VALUES (?1, 'Needs review', 'todo', 'low')",
            [project_id],
        )
        .unwrap();
        let task_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority)
             VALUES (?1, 'Second review', 'in_progress', 'medium')",
            [project_id],
        )
        .unwrap();
        let second_task_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO tasks (project_id, title, status, priority)
             VALUES (?1, 'Third review', 'todo', 'low')",
            [project_id],
        )
        .unwrap();
        let third_task_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO ai_triage_runs (
                trigger_kind, status, report_date, scanned_count, suggested_count,
                unchanged_count, skipped_count, error_count, duration_seconds
             ) VALUES ('auto', 'ok', '2026-11-30', 5, 3, 1, 1, 0, 7)",
            [],
        )
        .unwrap();
        let run_id = conn.last_insert_rowid();
        for (state, priority) in [
            ("pending", "high"),
            ("unchanged", "low"),
            ("rejected", "urgent"),
        ] {
            conn.execute(
                "INSERT INTO ai_triage_suggestions (
                    run_id, task_id, suggested_status, suggested_priority, reason, fingerprint, state
                 ) VALUES (?1, ?2, 'in_progress', ?3, ?4, ?5, ?6)",
                params![run_id, task_id, priority, format!("reason-{}", state), format!("{}-{}", state, priority), state],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO ai_triage_suggestions (
                run_id, task_id, suggested_status, suggested_priority, reason, fingerprint, state
             ) VALUES (?1, ?2, 'in_review', 'urgent', 'reason-second', 'second-pending', 'pending')",
            params![run_id, second_task_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_triage_suggestions (
                run_id, task_id, suggested_status, suggested_priority, reason, fingerprint, state
             ) VALUES (?1, ?2, 'in_progress', 'medium', 'reason-third', 'third-pending', 'pending')",
            params![run_id, third_task_id],
        )
        .unwrap();
        conn
    }

    fn enabled_config() -> ReportConfig {
        ReportConfig {
            enabled: true,
            recipient_type: "chat_id".to_string(),
            recipient_id: "oc_report_test".to_string(),
            ..ReportConfig::default()
        }
    }

    #[test]
    fn report_settings_validate_and_round_trip() {
        let mut conn = fixture();
        let triage_config = TriageConfig {
            enabled: true,
            schedule_time: NaiveTime::from_hms_opt(10, 30, 0).unwrap(),
            max_tasks: 25,
            concurrency: 2,
        };
        let report_config = enabled_config();
        save_settings(&mut conn, &triage_config, &report_config).unwrap();
        let loaded = ReportConfig::load(&conn);
        assert!(loaded.enabled);
        assert_eq!(loaded.recipient_type, "chat_id");
        assert_eq!(loaded.recipient_id, "oc_report_test");
        assert_eq!(loaded.max_items, DEFAULT_REPORT_MAX_ITEMS);
        assert_eq!(TriageConfig::load(&conn).max_tasks, 25);
        assert!(parse_recipient_id("open_id", "oc_wrong").is_err());
        assert!(parse_max_items("21").is_err());
        assert!(parse_timeout_seconds("4").is_err());
    }

    #[test]
    fn daily_report_skips_without_recipient_and_deduplicates_queue() {
        let mut conn = fixture();
        assert_eq!(
            enqueue_daily(&conn, 1, "2026-11-30").unwrap(),
            EnqueueOutcome::Skipped("日报未启用")
        );
        let mut config = enabled_config();
        config.recipient_id.clear();
        save_settings(&mut conn, &TriageConfig::default(), &config).unwrap();
        assert_eq!(
            enqueue_daily(&conn, 1, "2026-11-30").unwrap(),
            EnqueueOutcome::Skipped("日报已启用但未配置收件人")
        );

        config.recipient_id = "oc_report_test".to_string();
        save_settings(&mut conn, &TriageConfig::default(), &config).unwrap();
        assert_eq!(
            enqueue_daily(&conn, 1, "2026-11-30").unwrap(),
            EnqueueOutcome::Queued
        );
        assert_eq!(
            enqueue_daily(&conn, 1, "2026-11-30").unwrap(),
            EnqueueOutcome::AlreadyQueued
        );
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM feishu_report_deliveries", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn completed_run_marker_and_report_queue_commit_together() {
        let mut conn = fixture();
        save_settings(&mut conn, &TriageConfig::default(), &enabled_config()).unwrap();
        assert_eq!(
            record_completed_auto_run(&mut conn, 1, "2026-11-30", "2026-12-01").unwrap(),
            EnqueueOutcome::Queued
        );
        assert_eq!(
            get_setting(&conn, "ai_triage_last_run").as_deref(),
            Some("2026-12-01")
        );
        let payload: String = conn
            .query_row(
                "SELECT payload_json FROM feishu_report_deliveries",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(payload.contains("2026-11-30"));

        conn.execute("DELETE FROM settings WHERE key = 'ai_triage_last_run'", [])
            .unwrap();
        reconcile_completed_auto_run(&mut conn).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM feishu_report_deliveries", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 1);
        assert!(get_setting(&conn, "ai_triage_last_run").is_some());
    }

    #[test]
    fn failed_report_insert_rolls_back_completion_marker() {
        let mut conn = fixture();
        save_settings(&mut conn, &TriageConfig::default(), &enabled_config()).unwrap();
        conn.execute("DROP TABLE feishu_report_deliveries", [])
            .unwrap();
        assert!(record_completed_auto_run(&mut conn, 1, "2026-11-30", "2026-12-01").is_err());
        assert!(get_setting(&conn, "ai_triage_last_run").is_none());
    }

    #[test]
    fn card_lists_only_actual_pending_writes_and_bounds_items() {
        let conn = fixture();
        let report = load_report_data(&conn, 1, 1).unwrap();
        let card = build_card(&report, &enabled_config());
        let text = card.to_string();
        assert!(text.contains("Second review"));
        assert!(text.contains("2026-11-30"));
        assert!(text.contains("实际新增待审核"));
        assert!(text.contains("去重/无需变更"));
        assert!(text.contains("另有 2 条新增建议"));
        assert!(!text.contains("Third review"));
        assert!(!text.contains("reason-unchanged"));
        assert!(!text.contains("reason-rejected"));
        assert_eq!(report.omitted_count, 2);
    }

    #[test]
    fn retry_backoff_is_bounded() {
        assert_eq!(retry_delay_seconds(1), 60);
        assert_eq!(retry_delay_seconds(2), 120);
        assert_eq!(retry_delay_seconds(3), 240);
        assert_eq!(retry_delay_seconds(4), 480);
        assert_eq!(retry_delay_seconds(MAX_DELIVERY_ATTEMPTS), 3600);
    }

    #[test]
    fn failed_delivery_is_retried_and_then_marked_sent() {
        let mut conn = fixture();
        save_settings(&mut conn, &TriageConfig::default(), &enabled_config()).unwrap();
        enqueue_daily(&conn, 1, "2026-11-30").unwrap();
        let db = Arc::new(StdMutex::new(conn));
        let pending = pending_deliveries(&db.lock().unwrap(), Utc::now().timestamp()).unwrap();
        assert_eq!(pending.len(), 1);
        mark_failed(&db, &pending[0], "飞书日报请求失败").unwrap();
        let (status, attempts, next_attempt_at): (String, i64, i64) = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT status, attempts, next_attempt_at FROM feishu_report_deliveries WHERE id=?1",
                [pending[0].id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "failed");
        assert_eq!(attempts, 1);
        assert!(next_attempt_at > Utc::now().timestamp());
        assert!(
            pending_deliveries(&db.lock().unwrap(), Utc::now().timestamp())
                .unwrap()
                .is_empty()
        );
        db.lock()
            .unwrap()
            .execute(
                "UPDATE feishu_report_deliveries SET next_attempt_at=0 WHERE id=?1",
                [pending[0].id],
            )
            .unwrap();
        let retried = pending_deliveries(&db.lock().unwrap(), Utc::now().timestamp()).unwrap();
        assert_eq!(retried.len(), 1);
        mark_sent(&db, retried[0].id, retried[0].attempts).unwrap();
        let (status, attempts): (String, i64) = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT status, attempts FROM feishu_report_deliveries WHERE id=?1",
                [pending[0].id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(status, "sent");
        assert_eq!(attempts, 2);
    }

    #[test]
    fn api_errors_never_include_response_tokens() {
        let body = r#"{"code":9999,"msg":"invalid request","tenant_access_token":"secret-token"}"#;
        let error = api_error("发送日报", 400, body);
        assert!(error.contains("code=9999"));
        assert!(!error.contains("secret-token"));
    }

    #[tokio::test]
    async fn sends_interactive_card_with_idempotency_key() {
        let (base_url, requests) = spawn_success_server().await;
        let feishu = FeishuConfig {
            app_id: "cli_test".to_string(),
            app_secret: "secret_test".to_string(),
            redirect_uri: String::new(),
            base_url,
        };
        let card = json!({"header": {"title": {"tag": "plain_text", "content": "test"}}});
        send_card(
            &feishu,
            5,
            "chat_id",
            "oc_report_test",
            &card,
            "00000000-0000-4000-8000-000000000001",
        )
        .await
        .unwrap();

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].0.contains("/tenant_access_token/internal"));
        assert!(requests[1]
            .0
            .contains("/open-apis/im/v1/messages?receive_id_type=chat_id"));
        let message: Value = serde_json::from_str(&requests[1].1).unwrap();
        assert_eq!(message["msg_type"], "interactive");
        assert_eq!(message["receive_id"], "oc_report_test");
        assert_eq!(message["uuid"], "00000000-0000-4000-8000-000000000001");
        let content: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["card"]["header"]["title"]["content"], "test");
    }

    async fn spawn_success_server() -> (String, Arc<StdMutex<Vec<(String, String)>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let captured = requests.clone();
        tokio::spawn(async move {
            for response in [
                r#"{"code":0,"msg":"ok","tenant_access_token":"token-secret","expire":7200}"#,
                r#"{"code":0,"msg":"ok","data":{"message_id":"om-test"}}"#,
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (target, body) = read_request(&mut socket).await;
                captured.lock().unwrap().push((target, body));
                write_response(&mut socket, "200 OK", response).await;
            }
        });
        (format!("http://{}", address), requests)
    }

    async fn read_request(socket: &mut TcpStream) -> (String, String) {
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
        let target = headers
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or_default()
            .to_string();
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
        (
            target,
            String::from_utf8(bytes[header_end..header_end + content_length].to_vec()).unwrap(),
        )
    }

    async fn write_response(socket: &mut TcpStream, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            status,
            body.len(),
            body
        );
        socket.write_all(response.as_bytes()).await.unwrap();
    }
}
